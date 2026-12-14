//! Local SQLite cache and outbox for offline edits (AGENTS.md §3).
//!
//! The UI reads only from here. Sync writes server data in, and drains the
//! outbox of local edits (pomodoro counts, focus-log sessions, blocks and
//! tasks edited in the app) back out.
//!
//! Events and tasks carry a `dirty` marker: `0` in sync with the server,
//! `> 0` an edit generation waiting to be pushed, `-1` deleted locally and
//! waiting for the server delete. Pulls never overwrite or remove a dirty
//! row; the push applies the edit on top of the server's latest copy.

use std::path::Path;

use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use tomo_core::{EventRecord, FocusSession, PomoCount, TaskRecord, TimerDefaults};

pub use rusqlite::Error;
pub type Result<T> = std::result::Result<T, Error>;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS accounts (
    id         TEXT PRIMARY KEY,
    kind       TEXT NOT NULL,
    name       TEXT NOT NULL,
    url        TEXT NOT NULL,
    username   TEXT NOT NULL,
    last_sync  INTEGER,
    last_error TEXT
);
CREATE TABLE IF NOT EXISTS collections (
    id         TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_id  TEXT NOT NULL,
    name       TEXT NOT NULL,
    kind       TEXT NOT NULL,
    color      INTEGER,
    enabled    INTEGER NOT NULL DEFAULT 1,
    writable   INTEGER NOT NULL DEFAULT 1,
    sync_token TEXT,
    ctag       TEXT
);
CREATE TABLE IF NOT EXISTS events (
    id            TEXT PRIMARY KEY,
    collection_id TEXT NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
    remote_id     TEXT NOT NULL,
    etag          TEXT,
    title         TEXT NOT NULL,
    description   TEXT NOT NULL,
    start         INTEGER NOT NULL,
    end           INTEGER NOT NULL,
    all_day       INTEGER NOT NULL,
    raw           TEXT NOT NULL,
    dirty         INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS events_time ON events(start, end);
CREATE TABLE IF NOT EXISTS tasks (
    id            TEXT PRIMARY KEY,
    collection_id TEXT NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
    remote_id     TEXT NOT NULL,
    etag          TEXT,
    title         TEXT NOT NULL,
    notes         TEXT NOT NULL,
    due           TEXT,
    project       TEXT NOT NULL,
    completed     INTEGER NOT NULL,
    pomo          TEXT NOT NULL,
    raw           TEXT NOT NULL,
    dirty         INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS tasks_due ON tasks(due);
CREATE TABLE IF NOT EXISTS outbox (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id TEXT NOT NULL,
    op         TEXT NOT NULL,
    item_id    TEXT NOT NULL,
    attempts   INTEGER NOT NULL DEFAULT 0,
    not_before INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);
CREATE TABLE IF NOT EXISTS sessions (
    id          TEXT PRIMARY KEY,
    start       INTEGER NOT NULL,
    end         INTEGER NOT NULL,
    task_id     TEXT,
    task_title  TEXT,
    block_title TEXT
);
-- Local ids replaced once the server assigned the real one.
CREATE TABLE IF NOT EXISTS renames (
    old TEXT PRIMARY KEY,
    new TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS notices (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    text    TEXT NOT NULL,
    created INTEGER NOT NULL
);
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    CalDav,
    Google,
    Microsoft,
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::CalDav => "caldav",
            ProviderKind::Google => "google",
            ProviderKind::Microsoft => "microsoft",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "caldav" => Some(Self::CalDav),
            "google" => Some(Self::Google),
            "microsoft" => Some(Self::Microsoft),
            _ => None,
        }
    }

    /// Short badge used in the collection list (`N`, `G`, `M`).
    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::CalDav => "CalDAV",
            ProviderKind::Google => "Calendar + Tasks API",
            ProviderKind::Microsoft => "Microsoft Graph",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub kind: ProviderKind,
    pub name: String,
    /// Server URL for CalDAV; empty for Google and Microsoft.
    pub url: String,
    pub username: String,
    pub last_sync: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionKind {
    Events,
    Tasks,
}

impl CollectionKind {
    fn as_str(self) -> &'static str {
        match self {
            CollectionKind::Events => "events",
            CollectionKind::Tasks => "tasks",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub id: String,
    pub account_id: String,
    /// Href (CalDAV), calendar id or task list id (Google, Microsoft).
    pub remote_id: String,
    pub name: String,
    pub kind: CollectionKind,
    pub color: Option<u32>,
    pub enabled: bool,
    pub writable: bool,
    /// RFC 6578 sync token, Google `syncToken` or Graph delta link.
    pub sync_token: Option<String>,
    /// CalDAV `getctag`, used when `sync-collection` is not supported.
    pub ctag: Option<String>,
}

impl Collection {
    pub fn local_id(account_id: &str, remote_id: &str) -> String {
        format!("{account_id}|{remote_id}")
    }
}

/// An event with what sync needs to write it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvent {
    pub record: EventRecord,
    pub collection_id: String,
    /// Href (CalDAV) or provider id.
    pub remote_id: String,
    pub etag: Option<String>,
    /// Full server payload (iCalendar or JSON), kept so unknown properties
    /// survive a write-back.
    pub raw: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTask {
    pub record: TaskRecord,
    pub collection_id: String,
    pub remote_id: String,
    pub etag: Option<String>,
    pub raw: String,
}

pub fn item_id(collection_id: &str, remote_id: &str) -> String {
    format!("{collection_id}|{remote_id}")
}

/// Remote id of an item created in the app and not yet on the server.
pub const LOCAL_PREFIX: &str = "local-";

/// A fresh remote id for an item created in the app.
pub fn new_local_remote_id() -> String {
    format!("{LOCAL_PREFIX}{:016x}", rand_u64())
}

/// Sync state of an event or task row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemState {
    Clean,
    /// Edited in the app; the value is the edit generation.
    Edited(i64),
    /// Deleted in the app, waiting for the server delete.
    Deleted,
}

impl ItemState {
    fn from_sql(v: i64) -> Self {
        match v {
            0 => Self::Clean,
            v if v < 0 => Self::Deleted,
            v => Self::Edited(v),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    /// Push the task's pomodoro count.
    TaskPomodoro,
    /// Write a focus session to the "Focus log" calendar.
    LogSession,
    /// Create, update or delete an event edited in the app.
    PushEvent,
    /// Create, update or delete a task edited in the app.
    PushTask,
}

impl OpKind {
    fn as_str(self) -> &'static str {
        match self {
            OpKind::TaskPomodoro => "task_pomodoro",
            OpKind::LogSession => "log_session",
            OpKind::PushEvent => "push_event",
            OpKind::PushTask => "push_task",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "task_pomodoro" => Some(Self::TaskPomodoro),
            "log_session" => Some(Self::LogSession),
            "push_event" => Some(Self::PushEvent),
            "push_task" => Some(Self::PushTask),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxOp {
    pub seq: i64,
    pub account_id: String,
    pub kind: OpKind,
    /// Task id or session id.
    pub item_id: String,
    pub attempts: u32,
}

/// Result of storing a task fetched from the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskMerge {
    /// The local counter had counts the server did not: push them.
    pub local_ahead: bool,
    /// Both sides had counts the other lacked (show a notice).
    pub conflict: bool,
}

/// User settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub timer: TimerDefaults,
    pub flag_off_format: bool,
    pub count_pomodoros: bool,
    pub log_sessions: bool,
    /// Collection id of the "Focus log" calendar.
    pub focus_log: Option<String>,
    pub theme: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            timer: TimerDefaults::default(),
            flag_off_format: true,
            count_pomodoros: true,
            log_sessions: true,
            focus_log: None,
            theme: "tanuki".into(),
        }
    }
}

pub struct Store {
    conn: Connection,
}

fn ts(t: DateTime<Utc>) -> i64 {
    t.timestamp()
}

fn from_ts(s: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(s, 0).unwrap_or_default()
}

fn color_to_sql(c: Option<u32>) -> Option<i64> {
    c.map(i64::from)
}

fn color_from_sql(c: Option<i64>) -> Option<u32> {
    c.and_then(|c| u32::try_from(c).ok())
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        // Databases created before in-app editing lack the dirty column.
        for table in ["events", "tasks"] {
            let has: bool = conn.query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name = 'dirty')"
                ),
                [],
                |r| r.get(0),
            )?;
            if !has {
                conn.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN dirty INTEGER NOT NULL DEFAULT 0"
                ))?;
            }
        }
        Ok(Self { conn })
    }

    // ---- settings -------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// This device's id for pomodoro counters, created on first use.
    pub fn device_id(&self) -> Result<String> {
        if let Some(id) = self.get_setting("device_id")? {
            return Ok(id);
        }
        let id = format!("{:016x}", rand_u64());
        self.set_setting("device_id", &id)?;
        Ok(id)
    }

    pub fn settings(&self) -> Result<Settings> {
        let d = Settings::default();
        let num = |k: &str, def: u32| -> Result<u32> {
            Ok(self
                .get_setting(k)?
                .and_then(|v| v.parse().ok())
                .unwrap_or(def))
        };
        let flag = |k: &str, def: bool| -> Result<bool> {
            Ok(self.get_setting(k)?.map_or(def, |v| v == "1"))
        };
        Ok(Settings {
            timer: TimerDefaults {
                work: num("timer.work", d.timer.work)?.max(1),
                short: num("timer.short", d.timer.short)?,
                long: num("timer.long", d.timer.long)?,
                rounds: num("timer.rounds", d.timer.rounds)?.max(1),
            },
            flag_off_format: flag("flag_off_format", d.flag_off_format)?,
            count_pomodoros: flag("count_pomodoros", d.count_pomodoros)?,
            log_sessions: flag("log_sessions", d.log_sessions)?,
            focus_log: self.get_setting("focus_log")?.filter(|s| !s.is_empty()),
            theme: self.get_setting("theme")?.unwrap_or(d.theme),
        })
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        let b = |v: bool| if v { "1" } else { "0" };
        self.set_setting("timer.work", &s.timer.work.to_string())?;
        self.set_setting("timer.short", &s.timer.short.to_string())?;
        self.set_setting("timer.long", &s.timer.long.to_string())?;
        self.set_setting("timer.rounds", &s.timer.rounds.to_string())?;
        self.set_setting("flag_off_format", b(s.flag_off_format))?;
        self.set_setting("count_pomodoros", b(s.count_pomodoros))?;
        self.set_setting("log_sessions", b(s.log_sessions))?;
        self.set_setting("focus_log", s.focus_log.as_deref().unwrap_or(""))?;
        self.set_setting("theme", &s.theme)?;
        Ok(())
    }

    // ---- accounts -------------------------------------------------------

    pub fn upsert_account(&self, a: &Account) -> Result<()> {
        self.conn.execute(
            "INSERT INTO accounts(id, kind, name, url, username, last_sync, last_error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET kind = excluded.kind, name = excluded.name,
               url = excluded.url, username = excluded.username,
               last_sync = excluded.last_sync, last_error = excluded.last_error",
            params![
                a.id,
                a.kind.as_str(),
                a.name,
                a.url,
                a.username,
                a.last_sync.map(ts),
                a.last_error
            ],
        )?;
        Ok(())
    }

    pub fn accounts(&self) -> Result<Vec<Account>> {
        let mut st = self.conn.prepare(
            "SELECT id, kind, name, url, username, last_sync, last_error FROM accounts ORDER BY rowid",
        )?;
        st.query_map([], |r| {
            Ok(Account {
                id: r.get(0)?,
                kind: ProviderKind::parse(&r.get::<_, String>(1)?).unwrap_or(ProviderKind::CalDav),
                name: r.get(2)?,
                url: r.get(3)?,
                username: r.get(4)?,
                last_sync: r.get::<_, Option<i64>>(5)?.map(from_ts),
                last_error: r.get(6)?,
            })
        })?
        .collect()
    }

    pub fn account(&self, id: &str) -> Result<Option<Account>> {
        Ok(self.accounts()?.into_iter().find(|a| a.id == id))
    }

    pub fn set_sync_status(
        &self,
        account_id: &str,
        at: DateTime<Utc>,
        error: Option<&str>,
    ) -> Result<()> {
        match error {
            None => self.conn.execute(
                "UPDATE accounts SET last_sync = ?2, last_error = NULL WHERE id = ?1",
                params![account_id, ts(at)],
            )?,
            Some(e) => self.conn.execute(
                "UPDATE accounts SET last_error = ?2 WHERE id = ?1",
                params![account_id, e],
            )?,
        };
        Ok(())
    }

    /// Deletes the account with its collections, items and pending ops.
    pub fn delete_account(&self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM outbox WHERE account_id = ?1", [id])?;
        self.conn
            .execute("DELETE FROM accounts WHERE id = ?1", [id])?;
        Ok(())
    }

    // ---- collections ----------------------------------------------------

    /// Inserts or updates a collection discovered on the server. The
    /// `enabled` flag and sync state of an existing collection are kept.
    pub fn upsert_collection(&self, c: &Collection) -> Result<()> {
        self.conn.execute(
            "INSERT INTO collections(id, account_id, remote_id, name, kind, color, enabled, writable, sync_token, ctag)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, kind = excluded.kind,
               color = excluded.color, writable = excluded.writable",
            params![
                c.id,
                c.account_id,
                c.remote_id,
                c.name,
                c.kind.as_str(),
                color_to_sql(c.color),
                c.enabled,
                c.writable,
                c.sync_token,
                c.ctag
            ],
        )?;
        Ok(())
    }

    fn row_collection(r: &Row<'_>) -> rusqlite::Result<Collection> {
        Ok(Collection {
            id: r.get(0)?,
            account_id: r.get(1)?,
            remote_id: r.get(2)?,
            name: r.get(3)?,
            kind: if r.get::<_, String>(4)? == "tasks" {
                CollectionKind::Tasks
            } else {
                CollectionKind::Events
            },
            color: color_from_sql(r.get(5)?),
            enabled: r.get(6)?,
            writable: r.get(7)?,
            sync_token: r.get(8)?,
            ctag: r.get(9)?,
        })
    }

    pub fn collections(&self, account_id: Option<&str>) -> Result<Vec<Collection>> {
        let mut st = self.conn.prepare(
            "SELECT id, account_id, remote_id, name, kind, color, enabled, writable, sync_token, ctag
             FROM collections WHERE ?1 IS NULL OR account_id = ?1 ORDER BY kind, name",
        )?;
        st.query_map([account_id], Self::row_collection)?.collect()
    }

    pub fn collection(&self, id: &str) -> Result<Option<Collection>> {
        self.conn
            .query_row(
                "SELECT id, account_id, remote_id, name, kind, color, enabled, writable, sync_token, ctag
                 FROM collections WHERE id = ?1",
                [id],
                Self::row_collection,
            )
            .optional()
    }

    pub fn set_collection_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE collections SET enabled = ?2 WHERE id = ?1",
            params![id, enabled],
        )?;
        Ok(())
    }

    pub fn set_collection_sync(
        &self,
        id: &str,
        sync_token: Option<&str>,
        ctag: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE collections SET sync_token = ?2, ctag = ?3 WHERE id = ?1",
            params![id, sync_token, ctag],
        )?;
        Ok(())
    }

    /// Removes collections of an account that the server no longer lists.
    pub fn retain_collections(&self, account_id: &str, keep: &[String]) -> Result<()> {
        for c in self.collections(Some(account_id))? {
            if !keep.contains(&c.id) {
                self.conn
                    .execute("DELETE FROM collections WHERE id = ?1", [&c.id])?;
            }
        }
        Ok(())
    }

    // ---- events ---------------------------------------------------------

    pub fn upsert_event(&self, e: &StoredEvent) -> Result<()> {
        let r = &e.record;
        self.conn.execute(
            "INSERT INTO events(id, collection_id, remote_id, etag, title, description, start, end, all_day, raw)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET etag = excluded.etag, title = excluded.title,
               description = excluded.description, start = excluded.start, end = excluded.end,
               all_day = excluded.all_day, raw = excluded.raw
             WHERE events.dirty = 0",
            params![
                r.id,
                e.collection_id,
                e.remote_id,
                e.etag,
                r.title,
                r.description,
                ts(r.start),
                ts(r.end),
                r.all_day,
                e.raw
            ],
        )?;
        Ok(())
    }

    pub fn delete_item(&self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM events WHERE id = ?1", [id])?;
        self.conn.execute("DELETE FROM tasks WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Remote ids of all items stored for a collection.
    pub fn remote_ids(&self, collection_id: &str) -> Result<Vec<(String, Option<String>)>> {
        let mut st = self.conn.prepare(
            "SELECT remote_id, etag FROM events WHERE collection_id = ?1 AND dirty = 0
             UNION ALL SELECT remote_id, etag FROM tasks WHERE collection_id = ?1 AND dirty = 0",
        )?;
        st.query_map([collection_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    /// Deletes every item (all event occurrences, or the task) stored for one
    /// server resource.
    pub fn delete_remote(&self, collection_id: &str, remote_id: &str) -> Result<()> {
        for table in ["events", "tasks"] {
            self.conn.execute(
                &format!(
                    "DELETE FROM {table} WHERE collection_id = ?1 AND remote_id = ?2 AND dirty = 0"
                ),
                params![collection_id, remote_id],
            )?;
        }
        Ok(())
    }

    /// Distinct server resources of a collection with their ETag.
    pub fn resources(&self, collection_id: &str) -> Result<Vec<(String, Option<String>)>> {
        let mut st = self.conn.prepare(
            "SELECT remote_id, MAX(etag) FROM (
                SELECT remote_id, etag FROM events WHERE collection_id = ?1 AND dirty = 0
                UNION ALL SELECT remote_id, etag FROM tasks WHERE collection_id = ?1 AND dirty = 0)
             GROUP BY remote_id",
        )?;
        st.query_map([collection_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    /// Recurring event resources `(remote_id, etag, raw)`, re-expanded on
    /// every sync as the agenda window moves.
    pub fn recurring_resources(
        &self,
        collection_id: &str,
    ) -> Result<Vec<(String, Option<String>, String)>> {
        let mut st = self.conn.prepare(
            "SELECT remote_id, MAX(etag), MAX(raw) FROM events
             WHERE collection_id = ?1 AND dirty = 0 AND raw LIKE '%RRULE%' GROUP BY remote_id",
        )?;
        st.query_map([collection_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
    }

    pub fn clear_collection_items(&self, collection_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM events WHERE collection_id = ?1 AND dirty = 0",
            [collection_id],
        )?;
        self.conn.execute(
            "DELETE FROM tasks WHERE collection_id = ?1 AND dirty = 0",
            [collection_id],
        )?;
        Ok(())
    }

    const EVENT_COLS: &str =
        "e.id, e.title, e.description, e.start, e.end, e.all_day, c.name, c.color,
        e.collection_id, e.remote_id, e.etag, e.raw";

    fn row_event(r: &Row<'_>) -> rusqlite::Result<StoredEvent> {
        Ok(StoredEvent {
            record: EventRecord {
                id: r.get(0)?,
                title: r.get(1)?,
                description: r.get(2)?,
                start: from_ts(r.get(3)?),
                end: from_ts(r.get(4)?),
                all_day: r.get(5)?,
                collection: r.get(6)?,
                color: color_from_sql(r.get(7)?),
            },
            collection_id: r.get(8)?,
            remote_id: r.get(9)?,
            etag: r.get(10)?,
            raw: r.get(11)?,
        })
    }

    /// Events of enabled collections overlapping `[from, to)`. The Focus log
    /// calendar is excluded: its entries are history, not agenda.
    pub fn events_between(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<EventRecord>> {
        let focus_log = self.get_setting("focus_log")?.unwrap_or_default();
        let sql = format!(
            "SELECT {} FROM events e JOIN collections c ON c.id = e.collection_id
             WHERE c.enabled = 1 AND c.id != ?3 AND e.dirty >= 0 AND e.start < ?2 AND e.end > ?1
             ORDER BY e.start",
            Self::EVENT_COLS
        );
        let mut st = self.conn.prepare(&sql)?;
        st.query_map(params![ts(from), ts(to), focus_log], Self::row_event)?
            .map(|r| r.map(|e| e.record))
            .collect()
    }

    pub fn event(&self, id: &str) -> Result<Option<StoredEvent>> {
        let sql = format!(
            "SELECT {} FROM events e JOIN collections c ON c.id = e.collection_id WHERE e.id = ?1",
            Self::EVENT_COLS
        );
        self.conn.query_row(&sql, [id], Self::row_event).optional()
    }

    // ---- tasks ----------------------------------------------------------

    /// Stores a task from the server. Text fields come from the server; the
    /// pomodoro counter is merged with the local one (§8, conflicts).
    pub fn upsert_task(&self, t: &StoredTask) -> Result<TaskMerge> {
        let r = &t.record;
        if self
            .item_state(&r.id)?
            .is_some_and(|s| s != ItemState::Clean)
        {
            // A local edit is waiting: the push merges it with this copy.
            return Ok(TaskMerge {
                local_ahead: true,
                conflict: false,
            });
        }
        let local = self.task(&r.id)?;
        let mut pomo = r.pomodoros.clone();
        let mut merge = TaskMerge {
            local_ahead: false,
            conflict: false,
        };
        if let Some(local) = local {
            let mut server_ahead = local.record.pomodoros.clone();
            let server_had_more = server_ahead.merge(&r.pomodoros);
            merge.local_ahead = pomo.merge(&local.record.pomodoros);
            merge.conflict = merge.local_ahead && server_had_more;
        }
        self.conn.execute(
            "INSERT INTO tasks(id, collection_id, remote_id, etag, title, notes, due, project, completed, pomo, raw)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET etag = excluded.etag, title = excluded.title,
               notes = excluded.notes, due = excluded.due, project = excluded.project,
               completed = excluded.completed, pomo = excluded.pomo, raw = excluded.raw",
            params![
                r.id,
                t.collection_id,
                t.remote_id,
                t.etag,
                r.title,
                r.notes,
                r.due.map(|d| d.to_string()),
                r.project,
                r.completed,
                pomo.encode(),
                t.raw
            ],
        )?;
        Ok(merge)
    }

    const TASK_COLS: &str =
        "t.id, t.title, t.notes, t.due, t.project, c.color, t.completed, t.pomo,
        t.collection_id, t.remote_id, t.etag, t.raw";

    fn row_task(r: &Row<'_>) -> rusqlite::Result<StoredTask> {
        Ok(StoredTask {
            record: TaskRecord {
                id: r.get(0)?,
                title: r.get(1)?,
                notes: r.get(2)?,
                due: r
                    .get::<_, Option<String>>(3)?
                    .and_then(|d| d.parse::<NaiveDate>().ok()),
                project: r.get(4)?,
                color: color_from_sql(r.get(5)?),
                completed: r.get(6)?,
                pomodoros: PomoCount::decode(Some(&r.get::<_, String>(7)?), None),
            },
            collection_id: r.get(8)?,
            remote_id: r.get(9)?,
            etag: r.get(10)?,
            raw: r.get(11)?,
        })
    }

    /// Tasks of enabled collections due in `[from, to]`, or all when `None`.
    pub fn tasks(&self, range: Option<(NaiveDate, NaiveDate)>) -> Result<Vec<TaskRecord>> {
        let (from, to) = match range {
            Some((a, b)) => (Some(a.to_string()), Some(b.to_string())),
            None => (None, None),
        };
        let sql = format!(
            "SELECT {} FROM tasks t JOIN collections c ON c.id = t.collection_id
             WHERE c.enabled = 1 AND t.dirty >= 0 AND (?1 IS NULL OR (t.due >= ?1 AND t.due <= ?2))
             ORDER BY t.due, t.title",
            Self::TASK_COLS
        );
        let mut st = self.conn.prepare(&sql)?;
        st.query_map(params![from, to], Self::row_task)?
            .map(|r| r.map(|t| t.record))
            .collect()
    }

    pub fn task(&self, id: &str) -> Result<Option<StoredTask>> {
        let sql = format!(
            "SELECT {} FROM tasks t JOIN collections c ON c.id = t.collection_id WHERE t.id = ?1",
            Self::TASK_COLS
        );
        self.conn.query_row(&sql, [id], Self::row_task).optional()
    }

    /// Counts one pomodoro on a task for this device and queues the push.
    pub fn add_pomodoro(&self, task_id: &str, queue: bool) -> Result<()> {
        let Some(t) = self.task(task_id)? else {
            return Ok(());
        };
        let mut pomo = t.record.pomodoros;
        pomo.increment(&self.device_id()?);
        self.conn.execute(
            "UPDATE tasks SET pomo = ?2 WHERE id = ?1",
            params![task_id, pomo.encode()],
        )?;
        if queue && let Some(c) = self.collection(&t.collection_id)? {
            self.push_op(&c.account_id, OpKind::TaskPomodoro, task_id)?;
        }
        Ok(())
    }

    // ---- edits made in the app -------------------------------------------

    /// Sync state of an event or task.
    pub fn item_state(&self, id: &str) -> Result<Option<ItemState>> {
        for table in ["events", "tasks"] {
            let v: Option<i64> = self
                .conn
                .query_row(
                    &format!("SELECT dirty FROM {table} WHERE id = ?1 LIMIT 1"),
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(v) = v {
                return Ok(Some(ItemState::from_sql(v)));
            }
        }
        Ok(None)
    }

    fn account_of(&self, collection_id: &str) -> Result<String> {
        self.collection(collection_id)?
            .map(|c| c.account_id)
            .ok_or(Error::QueryReturnedNoRows)
    }

    /// Saves an event created or edited in the app and queues its push.
    /// For an existing event only the editable fields change; `raw` and the
    /// ETag stay as the server sent them.
    pub fn save_event_local(&self, e: &StoredEvent) -> Result<()> {
        let r = &e.record;
        self.conn.execute(
            "INSERT INTO events(id, collection_id, remote_id, etag, title, description, start, end, all_day, raw, dirty)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1)
             ON CONFLICT(id) DO UPDATE SET title = excluded.title,
               description = excluded.description, start = excluded.start, end = excluded.end,
               dirty = CASE WHEN events.dirty > 0 THEN events.dirty + 1 ELSE 1 END",
            params![
                r.id,
                e.collection_id,
                e.remote_id,
                e.etag,
                r.title,
                r.description,
                ts(r.start),
                ts(r.end),
                r.all_day,
                e.raw
            ],
        )?;
        self.push_op(
            &self.account_of(&e.collection_id)?,
            OpKind::PushEvent,
            &r.id,
        )
    }

    /// Saves a task created or edited in the app and queues its push. The
    /// pomodoro counter is not touched.
    pub fn save_task_local(&self, t: &StoredTask) -> Result<()> {
        let r = &t.record;
        self.conn.execute(
            "INSERT INTO tasks(id, collection_id, remote_id, etag, title, notes, due, project, completed, pomo, raw, dirty)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1)
             ON CONFLICT(id) DO UPDATE SET title = excluded.title, notes = excluded.notes,
               due = excluded.due, completed = excluded.completed,
               dirty = CASE WHEN tasks.dirty > 0 THEN tasks.dirty + 1 ELSE 1 END",
            params![
                r.id,
                t.collection_id,
                t.remote_id,
                t.etag,
                r.title,
                r.notes,
                r.due.map(|d| d.to_string()),
                r.project,
                r.completed,
                r.pomodoros.encode(),
                t.raw
            ],
        )?;
        self.push_op(&self.account_of(&t.collection_id)?, OpKind::PushTask, &r.id)
    }

    /// Deletes an event or task in the app. One never pushed is simply
    /// dropped; otherwise it is hidden until the server delete succeeds.
    pub fn delete_local(&self, id: &str) -> Result<()> {
        for (table, op) in [("events", OpKind::PushEvent), ("tasks", OpKind::PushTask)] {
            let row: Option<(String, String)> = self
                .conn
                .query_row(
                    &format!("SELECT collection_id, remote_id FROM {table} WHERE id = ?1"),
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((coll, remote)) = row else { continue };
            if remote.starts_with(LOCAL_PREFIX) {
                return self.purge(id);
            }
            self.conn.execute(
                &format!("UPDATE {table} SET dirty = -1 WHERE id = ?1"),
                [id],
            )?;
            return self.push_op(&self.account_of(&coll)?, op, id);
        }
        Ok(())
    }

    /// Records a successful push. A new item takes the id the server gave
    /// it (the old id is kept in `renames`). The row is clean again unless
    /// it was edited while the push ran. Returns the current id.
    pub fn mark_pushed(
        &self,
        id: &str,
        generation: i64,
        remote_id: &str,
        etag: Option<&str>,
        raw: &str,
    ) -> Result<String> {
        for table in ["events", "tasks"] {
            let coll: Option<String> = self
                .conn
                .query_row(
                    &format!("SELECT collection_id FROM {table} WHERE id = ?1"),
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(coll) = coll else { continue };
            let new_id = item_id(&coll, remote_id);
            self.conn.execute(
                &format!(
                    "UPDATE {table} SET id = ?2, remote_id = ?3, etag = ?4, raw = ?5,
                       dirty = CASE WHEN dirty = ?6 THEN 0 ELSE dirty END
                     WHERE id = ?1"
                ),
                params![id, new_id, remote_id, etag, raw, generation],
            )?;
            if new_id != id {
                self.conn.execute(
                    "UPDATE outbox SET item_id = ?2 WHERE item_id = ?1",
                    params![id, new_id],
                )?;
                self.conn.execute(
                    "UPDATE sessions SET task_id = ?2 WHERE task_id = ?1",
                    params![id, new_id],
                )?;
                self.conn.execute(
                    "INSERT INTO renames(old, new) VALUES (?1, ?2)
                     ON CONFLICT(old) DO UPDATE SET new = excluded.new",
                    params![id, new_id],
                )?;
            }
            return Ok(new_id);
        }
        Ok(id.to_owned())
    }

    /// The id an item created in the app got from the server, if renamed.
    pub fn renamed(&self, old: &str) -> Result<Option<String>> {
        self.conn
            .query_row("SELECT new FROM renames WHERE old = ?1", [old], |r| {
                r.get(0)
            })
            .optional()
    }

    /// Removes an item and its pending ops: deleted on the server, or never
    /// sent to it.
    pub fn purge(&self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM events WHERE id = ?1", [id])?;
        self.conn.execute("DELETE FROM tasks WHERE id = ?1", [id])?;
        self.conn
            .execute("DELETE FROM outbox WHERE item_id = ?1", [id])?;
        Ok(())
    }

    // ---- sessions -------------------------------------------------------

    pub fn add_session(&self, s: &FocusSession) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO sessions(id, start, end, task_id, task_title, block_title)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                s.id,
                ts(s.start),
                ts(s.end),
                s.task_id,
                s.task_title,
                s.block_title
            ],
        )?;
        Ok(())
    }

    pub fn session(&self, id: &str) -> Result<Option<FocusSession>> {
        self.conn
            .query_row(
                "SELECT id, start, end, task_id, task_title, block_title FROM sessions WHERE id = ?1",
                [id],
                |r| {
                    Ok(FocusSession {
                        id: r.get(0)?,
                        start: from_ts(r.get(1)?),
                        end: from_ts(r.get(2)?),
                        task_id: r.get(3)?,
                        task_title: r.get(4)?,
                        block_title: r.get(5)?,
                    })
                },
            )
            .optional()
    }

    pub fn sessions_between(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<FocusSession>> {
        let mut st = self
            .conn
            .prepare("SELECT id FROM sessions WHERE start >= ?1 AND start < ?2 ORDER BY start")?;
        let ids: Vec<String> = st
            .query_map(params![ts(from), ts(to)], |r| r.get(0))?
            .collect::<Result<_>>()?;
        ids.iter()
            .filter_map(|id| self.session(id).transpose())
            .collect()
    }

    // ---- outbox ---------------------------------------------------------

    /// Queues an operation. A pending op for the same item is not duplicated.
    pub fn push_op(&self, account_id: &str, kind: OpKind, item_id: &str) -> Result<()> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM outbox WHERE op = ?1 AND item_id = ?2)",
            params![kind.as_str(), item_id],
            |r| r.get(0),
        )?;
        if !exists {
            self.conn.execute(
                "INSERT INTO outbox(account_id, op, item_id) VALUES (?1, ?2, ?3)",
                params![account_id, kind.as_str(), item_id],
            )?;
        }
        Ok(())
    }

    /// Ops ready to run at `now`, oldest first.
    pub fn pending_ops(&self, account_id: &str, now: DateTime<Utc>) -> Result<Vec<OutboxOp>> {
        let mut st = self.conn.prepare(
            "SELECT seq, account_id, op, item_id, attempts FROM outbox
             WHERE account_id = ?1 AND not_before <= ?2 ORDER BY seq",
        )?;
        st.query_map(params![account_id, ts(now)], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, u32>(4)?,
            ))
        })?
        .filter_map(|row| match row {
            Ok((seq, account_id, op, item_id, attempts)) => OpKind::parse(&op).map(|kind| {
                Ok(OutboxOp {
                    seq,
                    account_id,
                    kind,
                    item_id,
                    attempts,
                })
            }),
            Err(e) => Some(Err(e)),
        })
        .collect()
    }

    pub fn pending_count(&self) -> Result<u32> {
        self.conn
            .query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0))
    }

    pub fn complete_op(&self, seq: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM outbox WHERE seq = ?1", [seq])?;
        Ok(())
    }

    /// Records a failure; the op is retried after `retry_at`.
    pub fn fail_op(&self, seq: i64, retry_at: DateTime<Utc>, error: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET attempts = attempts + 1, not_before = ?2, last_error = ?3 WHERE seq = ?1",
            params![seq, ts(retry_at), error],
        )?;
        Ok(())
    }

    // ---- notices --------------------------------------------------------

    pub fn add_notice(&self, text: &str, at: DateTime<Utc>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO notices(text, created) VALUES (?1, ?2)",
            params![text, ts(at)],
        )?;
        Ok(())
    }

    /// The most recent notice, if any.
    pub fn latest_notice(&self) -> Result<Option<(String, DateTime<Utc>)>> {
        self.conn
            .query_row(
                "SELECT text, created FROM notices ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, from_ts(r.get(1)?))),
            )
            .optional()
    }

    pub fn clear_notices(&self) -> Result<()> {
        self.conn.execute("DELETE FROM notices", [])?;
        Ok(())
    }
}

/// Non-cryptographic random id from the OS-seeded std hasher.
fn rand_u64() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut h = RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};

    fn store_with_collections() -> Store {
        let s = Store::open_in_memory().unwrap();
        s.upsert_account(&Account {
            id: "acc".into(),
            kind: ProviderKind::CalDav,
            name: "Nextcloud".into(),
            url: "https://cloud.example".into(),
            username: "me".into(),
            last_sync: None,
            last_error: None,
        })
        .unwrap();
        for (rid, name, kind) in [
            ("/cal/work/", "Work", CollectionKind::Events),
            ("/cal/tasks/", "Work tasks", CollectionKind::Tasks),
            ("/cal/log/", "Focus log", CollectionKind::Events),
        ] {
            s.upsert_collection(&Collection {
                id: Collection::local_id("acc", rid),
                account_id: "acc".into(),
                remote_id: rid.into(),
                name: name.into(),
                kind,
                color: Some(0xFFC83D),
                enabled: true,
                writable: true,
                sync_token: None,
                ctag: None,
            })
            .unwrap();
        }
        s
    }

    fn t(h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 13, h, 0, 0).unwrap()
    }

    fn event(coll: &str, rid: &str, h: u32) -> StoredEvent {
        let cid = Collection::local_id("acc", coll);
        StoredEvent {
            record: EventRecord {
                id: item_id(&cid, rid),
                title: "Work · Deep work".into(),
                description: "tomo: work=50".into(),
                start: t(h),
                end: t(h + 1),
                all_day: false,
                collection: String::new(),
                color: None,
            },
            collection_id: cid,
            remote_id: rid.into(),
            etag: Some("\"1\"".into()),
            raw: "BEGIN:VCALENDAR".into(),
        }
    }

    fn task(pomo: &str) -> StoredTask {
        let cid = Collection::local_id("acc", "/cal/tasks/");
        StoredTask {
            record: TaskRecord {
                id: item_id(&cid, "t1.ics"),
                title: "Write the sync engine".into(),
                notes: "tomo: est=4".into(),
                due: NaiveDate::from_ymd_opt(2026, 12, 13),
                project: "Work".into(),
                color: None,
                completed: false,
                pomodoros: PomoCount::decode(Some(pomo), None),
            },
            collection_id: cid,
            remote_id: "t1.ics".into(),
            etag: None,
            raw: String::new(),
        }
    }

    #[test]
    fn settings_round_trip() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(s.settings().unwrap(), Settings::default());
        let mut set = Settings::default();
        set.timer.work = 50;
        set.log_sessions = false;
        set.focus_log = Some("x".into());
        s.save_settings(&set).unwrap();
        assert_eq!(s.settings().unwrap(), set);
        let id = s.device_id().unwrap();
        assert_eq!(s.device_id().unwrap(), id);
    }

    #[test]
    fn events_query_respects_enabled_and_focus_log() {
        let s = store_with_collections();
        s.upsert_event(&event("/cal/work/", "a.ics", 9)).unwrap();
        s.upsert_event(&event("/cal/log/", "l.ics", 10)).unwrap();
        let set = Settings {
            focus_log: Some(Collection::local_id("acc", "/cal/log/")),
            ..Settings::default()
        };
        s.save_settings(&set).unwrap();

        let got = s.events_between(t(0), t(23)).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].collection, "Work");
        assert_eq!(got[0].color, Some(0xFFC83D));

        s.set_collection_enabled(&Collection::local_id("acc", "/cal/work/"), false)
            .unwrap();
        assert!(s.events_between(t(0), t(23)).unwrap().is_empty());
    }

    #[test]
    fn upsert_keeps_enabled_flag() {
        let s = store_with_collections();
        let id = Collection::local_id("acc", "/cal/work/");
        s.set_collection_enabled(&id, false).unwrap();
        let mut c = s.collection(&id).unwrap().unwrap();
        c.enabled = true;
        c.name = "Renamed".into();
        s.upsert_collection(&c).unwrap();
        let c = s.collection(&id).unwrap().unwrap();
        assert!(!c.enabled);
        assert_eq!(c.name, "Renamed");
    }

    #[test]
    fn task_merge_and_outbox() {
        let s = store_with_collections();
        let t0 = task("");
        let id = t0.record.id.clone();
        assert!(!s.upsert_task(&t0).unwrap().local_ahead);

        s.add_pomodoro(&id, true).unwrap();
        s.add_pomodoro(&id, true).unwrap();
        let ops = s.pending_ops("acc", t(12)).unwrap();
        assert_eq!(ops.len(), 1, "deduplicated");
        assert_eq!(ops[0].kind, OpKind::TaskPomodoro);

        // The server has a count from another device; ours is not there yet.
        let m = s.upsert_task(&task("phone:1")).unwrap();
        assert!(m.local_ahead && m.conflict);
        let got = s.task(&id).unwrap().unwrap();
        assert_eq!(got.record.pomodoros.total(), 3);

        s.fail_op(ops[0].seq, t(13), "offline").unwrap();
        assert!(s.pending_ops("acc", t(12)).unwrap().is_empty());
        assert_eq!(s.pending_ops("acc", t(13)).unwrap()[0].attempts, 1);
        s.complete_op(ops[0].seq).unwrap();
        assert_eq!(s.pending_count().unwrap(), 0);
    }

    #[test]
    fn tasks_by_range() {
        let s = store_with_collections();
        s.upsert_task(&task("")).unwrap();
        let d = NaiveDate::from_ymd_opt(2026, 12, 13).unwrap();
        assert_eq!(s.tasks(Some((d, d))).unwrap().len(), 1);
        let next = d + Duration::days(1);
        assert!(s.tasks(Some((next, next))).unwrap().is_empty());
        assert_eq!(s.tasks(None).unwrap().len(), 1);
    }

    #[test]
    fn sessions_and_notices() {
        let s = store_with_collections();
        let fs = FocusSession {
            id: "s1".into(),
            start: t(9),
            end: t(9) + Duration::minutes(25),
            task_id: None,
            task_title: Some("X".into()),
            block_title: None,
        };
        s.add_session(&fs).unwrap();
        assert_eq!(s.session("s1").unwrap().unwrap(), fs);
        assert_eq!(s.sessions_between(t(0), t(23)).unwrap().len(), 1);
        s.add_notice("1 conflict merged", t(9)).unwrap();
        assert_eq!(s.latest_notice().unwrap().unwrap().0, "1 conflict merged");
    }

    #[test]
    fn delete_account_cascades() {
        let s = store_with_collections();
        s.upsert_event(&event("/cal/work/", "a.ics", 9)).unwrap();
        s.delete_account("acc").unwrap();
        assert!(s.collections(None).unwrap().is_empty());
        assert!(s.events_between(t(0), t(23)).unwrap().is_empty());
    }

    #[test]
    fn local_edit_survives_pulls_until_pushed() {
        let s = store_with_collections();
        let mut e = event("/cal/work/", "a.ics", 9);
        s.upsert_event(&e).unwrap();
        e.record.title = "Work · Writing".into();
        s.save_event_local(&e).unwrap();
        assert_eq!(
            s.item_state(&e.record.id).unwrap(),
            Some(ItemState::Edited(1))
        );
        let ops = s.pending_ops("acc", t(23)).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].kind, OpKind::PushEvent);

        // A pull neither overwrites nor removes the edited row.
        let server = event("/cal/work/", "a.ics", 9);
        s.upsert_event(&server).unwrap();
        s.delete_remote(&server.collection_id, "a.ics").unwrap();
        s.clear_collection_items(&server.collection_id).unwrap();
        assert!(s.resources(&server.collection_id).unwrap().is_empty());
        let got = s.event(&e.record.id).unwrap().unwrap();
        assert_eq!(got.record.title, "Work · Writing");

        // Pushed: clean again, with the server's ETag.
        s.mark_pushed(&e.record.id, 1, "a.ics", Some("\"2\""), "RAW")
            .unwrap();
        assert_eq!(s.item_state(&e.record.id).unwrap(), Some(ItemState::Clean));
        assert_eq!(
            s.event(&e.record.id).unwrap().unwrap().etag.as_deref(),
            Some("\"2\"")
        );
    }

    #[test]
    fn edit_during_push_stays_dirty() {
        let s = store_with_collections();
        let e = event("/cal/work/", "a.ics", 9);
        s.save_event_local(&e).unwrap();
        s.save_event_local(&e).unwrap();
        assert_eq!(
            s.item_state(&e.record.id).unwrap(),
            Some(ItemState::Edited(2))
        );
        s.mark_pushed(&e.record.id, 1, "a.ics", None, "").unwrap();
        assert_eq!(
            s.item_state(&e.record.id).unwrap(),
            Some(ItemState::Edited(2))
        );
    }

    #[test]
    fn new_item_is_renamed_after_push() {
        let s = store_with_collections();
        let mut tk = task("");
        let cid = tk.collection_id.clone();
        let local = new_local_remote_id();
        tk.remote_id = local.clone();
        tk.record.id = item_id(&cid, &local);
        tk.etag = None;
        s.save_task_local(&tk).unwrap();
        s.add_pomodoro(&tk.record.id, true).unwrap();
        let new_id = s
            .mark_pushed(&tk.record.id, 1, "/cal/tasks/new.ics", Some("e"), "RAW")
            .unwrap();
        assert_eq!(new_id, item_id(&cid, "/cal/tasks/new.ics"));
        assert!(s.task(&tk.record.id).unwrap().is_none());
        assert_eq!(
            s.task(&new_id).unwrap().unwrap().record.pomodoros.total(),
            1
        );
        assert_eq!(s.renamed(&tk.record.id).unwrap(), Some(new_id.clone()));
        // The queued pomodoro push follows the new id.
        assert!(
            s.pending_ops("acc", t(23))
                .unwrap()
                .iter()
                .all(|o| o.item_id == new_id)
        );
    }

    #[test]
    fn delete_local() {
        let s = store_with_collections();
        // Never pushed: gone at once, with its ops.
        let mut e = event("/cal/work/", "x", 9);
        e.remote_id = new_local_remote_id();
        e.record.id = item_id(&e.collection_id, &e.remote_id);
        s.save_event_local(&e).unwrap();
        s.delete_local(&e.record.id).unwrap();
        assert!(s.event(&e.record.id).unwrap().is_none());
        assert!(s.pending_ops("acc", t(23)).unwrap().is_empty());

        // On the server: hidden, then purged after the server delete.
        let e = event("/cal/work/", "a.ics", 9);
        s.upsert_event(&e).unwrap();
        s.delete_local(&e.record.id).unwrap();
        assert_eq!(
            s.item_state(&e.record.id).unwrap(),
            Some(ItemState::Deleted)
        );
        assert!(s.events_between(t(0), t(23)).unwrap().is_empty());
        s.purge(&e.record.id).unwrap();
        assert_eq!(s.item_state(&e.record.id).unwrap(), None);
        assert!(s.pending_ops("acc", t(23)).unwrap().is_empty());
    }

    #[test]
    fn migrates_old_database() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE events (id TEXT PRIMARY KEY, collection_id TEXT NOT NULL, remote_id TEXT NOT NULL,
               etag TEXT, title TEXT NOT NULL, description TEXT NOT NULL, start INTEGER NOT NULL,
               end INTEGER NOT NULL, all_day INTEGER NOT NULL, raw TEXT NOT NULL);",
        )
        .unwrap();
        let s = Store::init(conn).unwrap();
        assert_eq!(s.item_state("none").unwrap(), None);
    }
}
