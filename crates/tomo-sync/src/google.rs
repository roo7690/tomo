//! Google Calendar API v3 and Tasks API provider (AGENTS.md §8).
//!
//! Events are refetched for the agenda window with `singleEvents=true`, so
//! recurring events arrive expanded. Google Tasks has no categories: the
//! list is the project, and the `tomo:` line is the first line of `notes`.

use chrono::{DateTime, NaiveDate, Utc};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use tomo_core::{EventRecord, FocusSession, TaskRecord};
use tomo_store::{
    Collection, CollectionKind, LOCAL_PREFIX, Store, StoredEvent, StoredTask, item_id,
};

use crate::Error;
use crate::http::{Auth, Http};
use crate::notes;
use crate::provider::{
    FOCUS_LOG, PullStats, Pushed, RemoteCollection, Window, notes_with_counts, parse_color,
};

pub const CAL_API: &str = "https://www.googleapis.com/calendar/v3";
pub const TASKS_API: &str = "https://tasks.googleapis.com/tasks/v1";

const CAL_PREFIX: &str = "cal:";
const TASKS_PREFIX: &str = "tasks:";

pub struct Google {
    http: Http,
    auth: Auth,
    cal_api: String,
    tasks_api: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page<T> {
    #[serde(default = "Vec::new")]
    items: Vec<T>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CalendarEntry {
    id: String,
    summary: Option<String>,
    summary_override: Option<String>,
    background_color: Option<String>,
    access_role: Option<String>,
}

#[derive(Deserialize)]
struct TaskList {
    id: String,
    title: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct When {
    date_time: Option<String>,
    date: Option<String>,
}

#[derive(Deserialize)]
struct GEvent {
    id: String,
    status: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    #[serde(default)]
    start: When,
    #[serde(default)]
    end: When,
}

#[derive(Deserialize)]
struct GTask {
    id: String,
    etag: Option<String>,
    title: Option<String>,
    notes: Option<String>,
    due: Option<String>,
    status: Option<String>,
    #[serde(default)]
    deleted: bool,
}

fn parse_when(w: &When) -> Option<(DateTime<Utc>, bool)> {
    if let Some(dt) = &w.date_time {
        return DateTime::parse_from_rfc3339(dt)
            .ok()
            .map(|d| (d.with_timezone(&Utc), false));
    }
    let d = NaiveDate::parse_from_str(w.date.as_deref()?, "%Y-%m-%d").ok()?;
    let local = d
        .and_hms_opt(0, 0, 0)?
        .and_local_timezone(chrono::Local)
        .earliest()?;
    Some((local.with_timezone(&Utc), true))
}

/// Google stores a task's due date as midnight UTC of that date.
fn parse_due(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()
}

fn enc(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

impl Google {
    pub fn new(http: Http, access_token: &str) -> Self {
        Self::with_endpoints(http, access_token, CAL_API, TASKS_API)
    }

    /// For tests against recorded fixtures.
    pub fn with_endpoints(http: Http, access_token: &str, cal: &str, tasks: &str) -> Self {
        Self {
            http,
            auth: Auth::Bearer(access_token.to_owned()),
            cal_api: cal.trim_end_matches('/').to_owned(),
            tasks_api: tasks.trim_end_matches('/').to_owned(),
        }
    }

    async fn call(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> Result<crate::http::Response, Error> {
        let resp = self
            .http
            .send(|| {
                let rb = self.http.request(method.clone(), url, &self.auth);
                match body {
                    Some(b) => rb.json(b),
                    None => rb,
                }
            })
            .await?;
        if resp.status == StatusCode::UNAUTHORIZED {
            return Err(Error::Auth("Google token rejected".into()));
        }
        Ok(resp)
    }

    async fn pages<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<Vec<T>, Error> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let u = match &token {
                Some(t) => format!(
                    "{url}{}pageToken={}",
                    if url.contains('?') { "&" } else { "?" },
                    enc(t)
                ),
                None => url.to_owned(),
            };
            let page: Page<T> = self.call(Method::GET, &u, None).await?.ok()?.json()?;
            out.extend(page.items);
            match page.next_page_token {
                Some(t) => token = Some(t),
                None => return Ok(out),
            }
        }
    }

    pub async fn discover(&self) -> Result<Vec<RemoteCollection>, Error> {
        let cals: Vec<CalendarEntry> = self
            .pages(&format!(
                "{}/users/me/calendarList?maxResults=250",
                self.cal_api
            ))
            .await?;
        let lists: Vec<TaskList> = self
            .pages(&format!(
                "{}/users/@me/lists?maxResults=100",
                self.tasks_api
            ))
            .await?;
        let mut out: Vec<RemoteCollection> = cals
            .into_iter()
            .map(|c| RemoteCollection {
                remote_id: format!("{CAL_PREFIX}{}", c.id),
                name: c.summary_override.or(c.summary).unwrap_or(c.id),
                kind: CollectionKind::Events,
                color: c.background_color.as_deref().and_then(parse_color),
                writable: matches!(c.access_role.as_deref(), Some("owner" | "writer")),
            })
            .collect();
        out.extend(lists.into_iter().map(|l| RemoteCollection {
            remote_id: format!("{TASKS_PREFIX}{}", l.id),
            name: l.title,
            kind: CollectionKind::Tasks,
            color: None,
            writable: true,
        }));
        Ok(out)
    }

    pub async fn pull(
        &self,
        store: &Store,
        coll: &Collection,
        window: Window,
    ) -> Result<PullStats, Error> {
        if let Some(id) = coll.remote_id.strip_prefix(CAL_PREFIX) {
            self.pull_events(store, coll, id, window).await
        } else if let Some(id) = coll.remote_id.strip_prefix(TASKS_PREFIX) {
            self.pull_tasks(store, coll, id).await
        } else {
            Ok(PullStats::default())
        }
    }

    async fn pull_events(
        &self,
        store: &Store,
        coll: &Collection,
        cal: &str,
        w: Window,
    ) -> Result<PullStats, Error> {
        let url = format!(
            "{}/calendars/{}/events?singleEvents=true&maxResults=2500&timeMin={}&timeMax={}",
            self.cal_api,
            enc(cal),
            enc(&w.from.to_rfc3339()),
            enc(&w.to.to_rfc3339())
        );
        let events: Vec<Value> = self.pages(&url).await?;
        store.clear_collection_items(&coll.id)?;
        let mut stats = PullStats::default();
        for raw in events {
            let Ok(e) = serde_json::from_value::<GEvent>(raw.clone()) else {
                continue;
            };
            if e.status.as_deref() == Some("cancelled") {
                continue;
            }
            let (Some((start, all_day)), Some((end, _))) =
                (parse_when(&e.start), parse_when(&e.end))
            else {
                continue;
            };
            store.upsert_event(&StoredEvent {
                record: EventRecord {
                    id: item_id(&coll.id, &e.id),
                    title: e.summary.unwrap_or_default(),
                    description: e.description.unwrap_or_default(),
                    start,
                    end: end.max(start),
                    all_day,
                    collection: coll.name.clone(),
                    color: coll.color,
                },
                collection_id: coll.id.clone(),
                remote_id: e.id,
                etag: raw.get("etag").and_then(Value::as_str).map(str::to_owned),
                raw: raw.to_string(),
            })?;
            stats.changed += 1;
        }
        Ok(stats)
    }

    async fn pull_tasks(
        &self,
        store: &Store,
        coll: &Collection,
        list: &str,
    ) -> Result<PullStats, Error> {
        let url = format!(
            "{}/lists/{}/tasks?showCompleted=true&showHidden=true&maxResults=100",
            self.tasks_api,
            enc(list)
        );
        let tasks: Vec<Value> = self.pages(&url).await?;
        let mut stats = PullStats::default();
        let mut seen = Vec::new();
        for raw in tasks {
            let Ok(t) = serde_json::from_value::<GTask>(raw.clone()) else {
                continue;
            };
            if t.deleted {
                continue;
            }
            seen.push(t.id.clone());
            stats += store_task(store, coll, &t, &raw)?;
        }
        for (rid, _) in store.resources(&coll.id)? {
            if !seen.contains(&rid) {
                store.delete_remote(&coll.id, &rid)?;
                stats.deleted += 1;
            }
        }
        Ok(stats)
    }

    fn task_url(&self, coll: &Collection, task_remote: &str) -> Option<String> {
        let list = coll.remote_id.strip_prefix(TASKS_PREFIX)?;
        Some(format!(
            "{}/lists/{}/tasks/{}",
            self.tasks_api,
            enc(list),
            enc(task_remote)
        ))
    }

    /// Merges the local counter with the server's notes and writes them back.
    pub async fn push_pomodoro(&self, store: &Store, task_id: &str) -> Result<bool, Error> {
        let Some(task) = store.task(task_id)? else {
            return Ok(false);
        };
        let Some(coll) = store.collection(&task.collection_id)? else {
            return Ok(false);
        };
        let Some(url) = self.task_url(&coll, &task.remote_id) else {
            return Ok(false);
        };

        let resp = self.call(Method::GET, &url, None).await?;
        if resp.status == StatusCode::NOT_FOUND {
            store.delete_remote(&coll.id, &task.remote_id)?;
            return Ok(false);
        }
        let raw: Value = resp.ok()?.json()?;
        let server: GTask =
            serde_json::from_value(raw.clone()).map_err(|e| Error::Parse(e.to_string()))?;
        let merge = store_task(store, &coll, &server, &raw)?;
        let Some(local) = store.task(task_id)? else {
            return Ok(false);
        };
        let server_notes = server.notes.unwrap_or_default();
        let notes = notes::write_counts(&server_notes, &local.record.pomodoros);
        if notes != server_notes {
            let resp = self
                .call(Method::PATCH, &url, Some(&json!({ "notes": notes })))
                .await?;
            let raw: Value = resp.ok()?.json()?;
            if let Ok(t) = serde_json::from_value::<GTask>(raw.clone()) {
                store_task(store, &coll, &t, &raw)?;
            }
        }
        Ok(merge.conflicts > 0)
    }

    /// Writes an event edited in the app. Updates patch only the fields
    /// Tomo edits; the rest of the event stays as it is on the server.
    pub async fn push_event(
        &self,
        e: &StoredEvent,
        coll: &Collection,
        delete: bool,
    ) -> Result<Pushed, Error> {
        let Some(cal) = coll.remote_id.strip_prefix(CAL_PREFIX) else {
            return Err(Error::Other("Not a Google calendar".into()));
        };
        let base = format!("{}/calendars/{}/events", self.cal_api, enc(cal));
        let body = json!({
            "summary": e.record.title,
            "description": e.record.description,
            "start": { "dateTime": e.record.start.to_rfc3339() },
            "end": { "dateTime": e.record.end.to_rfc3339() },
        });
        if let Some(key) = e.remote_id.strip_prefix(LOCAL_PREFIX) {
            if delete {
                return Ok(Pushed::Gone);
            }
            // A client-chosen id (base32hex) turns a retried insert into a
            // 409 instead of a duplicate.
            let id = format!("tomo{key}");
            let mut body = body;
            body["id"] = json!(id);
            let resp = self.call(Method::POST, &base, Some(&body)).await?;
            let resp = if resp.status == StatusCode::CONFLICT {
                self.call(Method::GET, &format!("{base}/{id}"), None)
                    .await?
            } else {
                resp
            };
            return saved(&resp.ok()?, "etag");
        }
        let url = format!("{base}/{}", enc(&e.remote_id));
        let resp = if delete {
            self.call(Method::DELETE, &url, None).await?
        } else {
            self.call(Method::PATCH, &url, Some(&body)).await?
        };
        match resp.status {
            StatusCode::NOT_FOUND | StatusCode::GONE => Ok(Pushed::Gone),
            _ if delete => resp.ok().map(|_| Pushed::Gone),
            _ => saved(&resp.ok()?, "etag"),
        }
    }

    /// Writes a task edited in the app, with its pomodoro count in notes.
    pub async fn push_task(
        &self,
        t: &StoredTask,
        coll: &Collection,
        delete: bool,
    ) -> Result<Pushed, Error> {
        let Some(list) = coll.remote_id.strip_prefix(TASKS_PREFIX) else {
            return Err(Error::Other("Not a Google task list".into()));
        };
        let r = &t.record;
        let body = json!({
            "title": r.title,
            "notes": notes_with_counts(&r.notes, &r.pomodoros),
            "due": r.due.map(|d| format!("{d}T00:00:00.000Z")),
            "status": if r.completed { "completed" } else { "needsAction" },
            "completed": if r.completed { json!(Utc::now().to_rfc3339()) } else { Value::Null },
        });
        if t.remote_id.starts_with(LOCAL_PREFIX) {
            if delete {
                return Ok(Pushed::Gone);
            }
            let url = format!("{}/lists/{}/tasks", self.tasks_api, enc(list));
            let resp = self.call(Method::POST, &url, Some(&body)).await?;
            return saved(&resp.ok()?, "etag");
        }
        let Some(url) = self.task_url(coll, &t.remote_id) else {
            return Ok(Pushed::Gone);
        };
        let resp = if delete {
            self.call(Method::DELETE, &url, None).await?
        } else {
            self.call(Method::PATCH, &url, Some(&body)).await?
        };
        match resp.status {
            StatusCode::NOT_FOUND | StatusCode::GONE => Ok(Pushed::Gone),
            _ if delete => resp.ok().map(|_| Pushed::Gone),
            _ => saved(&resp.ok()?, "etag"),
        }
    }

    pub async fn create_focus_log(&self) -> Result<RemoteCollection, Error> {
        let resp = self
            .call(
                Method::POST,
                &format!("{}/calendars", self.cal_api),
                Some(&json!({ "summary": FOCUS_LOG })),
            )
            .await?;
        let v: Value = resp.ok()?.json()?;
        let id = v
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Parse("calendar without id".into()))?;
        Ok(RemoteCollection {
            remote_id: format!("{CAL_PREFIX}{id}"),
            name: FOCUS_LOG.into(),
            kind: CollectionKind::Events,
            color: None,
            writable: true,
        })
    }

    /// Inserts a free event. The event id derives from the session id, so a
    /// retry after a lost response gets `409 Conflict` instead of a duplicate.
    pub async fn log_session(&self, coll: &Collection, s: &FocusSession) -> Result<(), Error> {
        let Some(cal) = coll.remote_id.strip_prefix(CAL_PREFIX) else {
            return Err(Error::Other("Focus log is not a Google calendar".into()));
        };
        let body = json!({
            "id": format!("tomo{}", s.id.to_ascii_lowercase()),
            "summary": s.title(),
            "start": { "dateTime": s.start.to_rfc3339() },
            "end": { "dateTime": s.end.to_rfc3339() },
            "transparency": "transparent",
        });
        let resp = self
            .call(
                Method::POST,
                &format!("{}/calendars/{}/events", self.cal_api, enc(cal)),
                Some(&body),
            )
            .await?;
        if resp.status == StatusCode::CONFLICT {
            return Ok(());
        }
        resp.ok().map(|_| ())
    }
}

/// The server's copy after a write: its id, ETag (under `etag_key`) and
/// the raw JSON.
pub(crate) fn saved(resp: &crate::http::Response, etag_key: &str) -> Result<Pushed, Error> {
    let v: Value = resp.json()?;
    let id = v
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Parse("response without id".into()))?;
    Ok(Pushed::Saved {
        remote_id: id.to_owned(),
        etag: v.get(etag_key).and_then(Value::as_str).map(str::to_owned),
        raw: v.to_string(),
    })
}

fn store_task(
    store: &Store,
    coll: &Collection,
    t: &GTask,
    raw: &Value,
) -> Result<PullStats, Error> {
    let notes = t.notes.clone().unwrap_or_default();
    let m = store.upsert_task(&StoredTask {
        record: TaskRecord {
            id: item_id(&coll.id, &t.id),
            title: t.title.clone().unwrap_or_default(),
            pomodoros: notes::read_counts(&notes),
            notes,
            due: t.due.as_deref().and_then(parse_due),
            project: coll.name.clone(),
            color: coll.color,
            completed: t.status.as_deref() == Some("completed"),
        },
        collection_id: coll.id.clone(),
        remote_id: t.id.clone(),
        etag: t.etag.clone(),
        raw: raw.to_string(),
    })?;
    Ok(PullStats {
        changed: 1,
        deleted: 0,
        conflicts: usize::from(m.conflict),
        local_ahead: usize::from(m.local_ahead),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_and_due() {
        let (t, all_day) = parse_when(&When {
            date_time: Some("2026-12-13T09:00:00+01:00".into()),
            date: None,
        })
        .unwrap();
        assert_eq!(t.to_rfc3339(), "2026-12-13T08:00:00+00:00");
        assert!(!all_day);
        assert!(
            parse_when(&When {
                date_time: None,
                date: Some("2026-12-13".into())
            })
            .unwrap()
            .1
        );
        assert_eq!(
            parse_due("2026-12-13T00:00:00.000Z"),
            NaiveDate::from_ymd_opt(2026, 12, 13)
        );
    }
}
