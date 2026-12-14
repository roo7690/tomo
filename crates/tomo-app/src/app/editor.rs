//! In-app planning: create and edit focus blocks and tasks without an
//! agent. Edits are written in the Tomo format (AGENTS.md §6), saved in the
//! store, queued in the outbox and synced like any other change, so the
//! same agenda can also be planned by an agent.

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Timelike, Utc};
use tomo_core::agenda::day_bounds;
use tomo_core::{EventRecord, PomoCount, TaskRecord};
use tomo_format::item::keys;
use tomo_format::{BlockTitle, Event, Task, TomoLine, block_names_match, description};
use tomo_store::{
    Collection, CollectionKind, ProviderKind, StoredEvent, StoredTask, item_id, new_local_remote_id,
};

use super::{App, s};
use crate::worker::Cmd;
use crate::{Choice, EditorState, WeekDay};
use slint::{Color, ModelRc, VecModel};

const STEP: u32 = 15;
/// Block lengths offered as one-tap chips, in minutes.
const LENGTHS: [u32; 6] = [30, 60, 90, 120, 180, 240];
const DAY: u32 = 24 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    NewBlock,
    Block(String),
    NewTask,
    Task(String),
}

impl Target {
    fn is_task(&self) -> bool {
        matches!(self, Target::NewTask | Target::Task(_))
    }

    fn is_new(&self) -> bool {
        matches!(self, Target::NewBlock | Target::NewTask)
    }
}

/// The editor's working copy; the UI only shows it.
#[derive(Debug, Clone)]
pub(super) struct Editor {
    target: Target,
    collections: Vec<Collection>,
    coll: usize,
    date: NaiveDate,
    /// Minutes from local midnight; `end` may be 1440 (midnight).
    start: u32,
    end: u32,
    custom: bool,
    work: u32,
    short: u32,
    long: u32,
    rounds: u32,
    /// Block names of the task's day; index 0 is "Anytime".
    blocks: Vec<String>,
    block: usize,
    est: u32,
    done: bool,
    read_only: Option<String>,
    confirm_delete: bool,
    error: String,
}

/// Local wall time `min` minutes after midnight of `date`.
fn at(date: NaiveDate, min: u32) -> DateTime<Utc> {
    let naive = date.and_hms_opt(0, 0, 0).expect("midnight") + Duration::minutes(i64::from(min));
    let local = Local.from_local_datetime(&naive);
    local
        .earliest()
        .or_else(|| local.latest())
        // In a DST gap: an hour later exists.
        .unwrap_or_else(|| {
            Local
                .from_local_datetime(&(naive + Duration::hours(1)))
                .earliest()
                .expect("valid local time")
        })
        .with_timezone(&Utc)
}

/// Minutes after local midnight of `date`, clamped to the day.
fn minutes(t: DateTime<Utc>, date: NaiveDate) -> u32 {
    let l = t.with_timezone(&Local);
    if l.date_naive() > date {
        return DAY;
    }
    if l.date_naive() < date {
        return 0;
    }
    l.hour() * 60 + l.minute()
}

fn clock(min: u32) -> String {
    if min >= DAY {
        return "Midnight".into();
    }
    format!("{:02}:{:02}", min / 60, min % 60)
}

fn length(min: u32) -> String {
    match (min / 60, min % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// Moves to the next or previous quarter hour.
fn snap(v: u32, dir: i32) -> u32 {
    if dir > 0 {
        (v / STEP + 1) * STEP
    } else {
        v.div_ceil(STEP).saturating_sub(1) * STEP
    }
}

fn rotate(i: usize, len: usize, d: i32) -> usize {
    if len == 0 {
        return 0;
    }
    (i as i64 + i64::from(d)).rem_euclid(len as i64) as usize
}

/// The Sunday on or before `date` (the agenda's weeks start on Sunday).
fn week_start(date: NaiveDate) -> NaiveDate {
    date - Duration::days(i64::from(date.weekday().num_days_from_sunday()))
}

fn day_label(date: NaiveDate, today: NaiveDate) -> String {
    let rel = match (date - today).num_days() {
        0 => "Today · ",
        1 => "Tomorrow · ",
        -1 => "Yesterday · ",
        _ => "",
    };
    format!("{rel}{}", date.format("%a, %b %-d"))
}

impl App {
    /// Collections a new item can go to: writable, shown, not the Focus log.
    fn writable(&self, kind: CollectionKind) -> Vec<Collection> {
        self.store
            .collections(None)
            .unwrap_or_default()
            .into_iter()
            .filter(|c| {
                c.kind == kind
                    && c.writable
                    && c.enabled
                    && self.settings.focus_log.as_deref() != Some(c.id.as_str())
            })
            .collect()
    }

    /// Names of the focus blocks on `date`, in time order.
    fn block_names(&self, date: NaiveDate) -> Vec<String> {
        let (from, to) = day_bounds(date, &Local);
        let mut names: Vec<String> = Vec::new();
        for e in self.store.events_between(from, to).unwrap_or_default() {
            if let Event::Block(b) = Event::read(&e.title, &e.description)
                && !names.iter().any(|n| block_names_match(n, &b.title.name))
            {
                names.push(b.title.name);
            }
        }
        names
    }

    /// Events the edited block overlaps, as "Standup 11:30–11:45". Blocks
    /// may overlap anything; the notice keeps the other events in view.
    fn overlaps(&self, ed: &Editor) -> Vec<String> {
        let (start, end) = (at(ed.date, ed.start), at(ed.date, ed.end));
        let own = match &ed.target {
            Target::Block(id) => Some(id.as_str()),
            _ => None,
        };
        self.store
            .events_between(start, end)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| Some(e.id.as_str()) != own && !e.all_day)
            .map(|e| format!("{} {}–{}", e.title, super::hm(e.start), super::hm(e.end)))
            .collect()
    }

    fn account_name(&self, account_id: &str) -> String {
        self.store
            .account(account_id)
            .ok()
            .flatten()
            .map(|a| a.name)
            .unwrap_or_default()
    }

    fn blank_editor(&self, target: Target, date: NaiveDate) -> Editor {
        let t = self.settings.timer;
        let kind = if target.is_task() {
            CollectionKind::Tasks
        } else {
            CollectionKind::Events
        };
        let collections = self.writable(kind);
        let read_only = collections.is_empty().then(|| {
            if target.is_task() {
                "Connect an account with a task list Tomo can write to (Settings › Accounts)."
            } else {
                "Connect an account with a calendar Tomo can write to (Settings › Accounts)."
            }
            .to_owned()
        });
        // Next quarter hour today, 9:00 on other days.
        let start = if date == self.today {
            let now = Local::now();
            snap(now.hour() * 60 + now.minute(), 1).min(DAY - STEP)
        } else {
            9 * 60
        };
        Editor {
            target,
            collections,
            coll: 0,
            date,
            start,
            end: (start + 2 * 60).min(DAY),
            custom: false,
            work: t.work,
            short: t.short,
            long: t.long,
            rounds: t.rounds,
            blocks: vec![String::new()],
            block: 0,
            est: 0,
            done: false,
            read_only,
            confirm_delete: false,
            error: String::new(),
        }
    }

    /// "+" in the agenda: a new block (`kind` 0) or task (1) on today, or on
    /// the day picked in Overview (`day` = "selected").
    pub fn new_item(&mut self, kind: i32, day: &str) {
        let date = if day == "selected" {
            self.selected
        } else {
            self.today
        };
        let Some(ui) = self.ui() else { return };
        ui.set_edit_title(s(""));
        let ed = if kind == 0 {
            let ed = self.blank_editor(Target::NewBlock, date);
            ui.set_edit_project(s(ed
                .collections
                .first()
                .map(|c| c.name.as_str())
                .unwrap_or("")));
            ed
        } else {
            let mut ed = self.blank_editor(Target::NewTask, date);
            ed.blocks.extend(self.block_names(date));
            ui.set_edit_project(s(""));
            ed
        };
        self.editor = Some(ed);
        self.render_editor();
    }

    pub fn edit_block(&mut self, id: &str) {
        let Ok(Some(ev)) = self.store.event(id) else {
            return;
        };
        let Some(ui) = self.ui() else { return };
        let coll = self.store.collection(&ev.collection_id).ok().flatten();
        let date = ev.record.start.with_timezone(&Local).date_naive();
        let mut ed = self.blank_editor(Target::Block(id.to_owned()), date);
        ed.collections = coll.clone().into_iter().collect();
        ed.start = minutes(ev.record.start, date);
        ed.end = minutes(ev.record.end, date).max(ed.start + 1);
        let block = match Event::read(&ev.record.title, &ev.record.description) {
            Event::Block(b) => Some(b),
            Event::Meeting => None,
        };
        let title = block
            .as_ref()
            .map(|b| b.title.clone())
            .unwrap_or_else(|| BlockTitle::parse(&ev.record.title));
        ui.set_edit_title(s(&title.name));
        ui.set_edit_project(s(title.project.as_deref().unwrap_or("")));
        if let Some(b) = &block {
            let st = &b.settings;
            ed.custom =
                st.work.is_some() || st.short.is_some() || st.long.is_some() || st.rounds.is_some();
            let d = self.settings.timer.resolve(st);
            ed.work = d.work.num_minutes() as u32;
            ed.short = d.short.num_minutes() as u32;
            ed.long = d.long.num_minutes() as u32;
            ed.rounds = d.rounds;
        }
        let recurring_caldav = coll
            .as_ref()
            .and_then(|c| self.store.account(&c.account_id).ok().flatten())
            .is_some_and(|a| a.kind == ProviderKind::CalDav)
            && ev.raw.contains("RRULE");
        ed.read_only = match &coll {
            None => Some("This calendar is no longer synced.".into()),
            Some(c) if !c.writable => Some("This calendar is read-only.".into()),
            _ if ev.record.all_day => Some("All-day events are not focus blocks.".into()),
            _ if recurring_caldav => Some(
                "This block repeats. Change it in your calendar app: Tomo edits single events."
                    .into(),
            ),
            _ => None,
        };
        self.editor = Some(ed);
        self.render_editor();
    }

    pub fn edit_task(&mut self, id: &str) {
        let Ok(Some(t)) = self.store.task(id) else {
            return;
        };
        let Some(ui) = self.ui() else { return };
        let coll = self.store.collection(&t.collection_id).ok().flatten();
        let date = t.record.due.unwrap_or(self.today);
        let mut ed = self.blank_editor(Target::Task(id.to_owned()), date);
        ed.collections = coll.clone().into_iter().collect();
        ui.set_edit_title(s(&t.record.title));
        ui.set_edit_project(s(""));
        let parsed = Task::read(&t.record.notes);
        ed.est = parsed.settings.est.unwrap_or(0);
        ed.done = t.record.completed;
        ed.blocks.extend(self.block_names(date));
        if let Some(name) = parsed.settings.block {
            match ed.blocks.iter().position(|b| block_names_match(b, &name)) {
                Some(i) => ed.block = i,
                None => {
                    // Keep a block that is not on that day, so saving
                    // does not drop it.
                    ed.blocks.push(name);
                    ed.block = ed.blocks.len() - 1;
                }
            }
        }
        ed.read_only = match &coll {
            None => Some("This list is no longer synced.".into()),
            Some(c) if !c.writable => Some("This list is read-only.".into()),
            _ => None,
        };
        self.editor = Some(ed);
        self.render_editor();
    }

    /// Timer screen: edit the task being worked on.
    pub fn edit_current_task(&mut self) {
        if let Some(id) = self.current_task.clone() {
            self.edit_task(&id);
        }
    }

    /// Timer screen: edit the block running now.
    pub fn edit_current_block(&mut self) {
        let id = self
            .agenda
            .current_block(Utc::now())
            .map(|b| b.event.id.clone());
        if let Some(id) = id {
            self.edit_block(&id);
        }
    }

    /// Moves the editor to `date`; a task re-lists that day's blocks.
    fn editor_date(&mut self, date: NaiveDate) {
        let names = match &self.editor {
            Some(ed) if ed.target.is_task() => Some(self.block_names(date)),
            _ => None,
        };
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        ed.date = date;
        if let Some(names) = names {
            let current = ed.blocks.get(ed.block).cloned().unwrap_or_default();
            ed.blocks = std::iter::once(String::new()).chain(names).collect();
            ed.block = ed
                .blocks
                .iter()
                .position(|b| !current.is_empty() && block_names_match(b, &current))
                .unwrap_or(0);
        }
    }

    fn editor_touched(&mut self) -> Option<&mut Editor> {
        let ed = self.editor.as_mut()?;
        ed.confirm_delete = false;
        ed.error.clear();
        Some(ed)
    }

    /// Sets the collection; the project follows the calendar until the
    /// user types one.
    fn editor_collection(&mut self, i: usize) {
        let project = self.ui().map(|u| u.get_edit_project().to_string());
        let ui = self.ui.upgrade();
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        if !ed.target.is_new() || i >= ed.collections.len() {
            return;
        }
        let old = ed.collections.get(ed.coll).map(|c| c.name.clone());
        ed.coll = i;
        if !ed.target.is_task()
            && project.is_some()
            && project == old
            && let Some(ui) = ui
        {
            ui.set_edit_project(s(&ed.collections[i].name));
        }
    }

    pub fn editor_step(&mut self, field: &str, d: i32) {
        let Some(ed) = self.editor_touched() else {
            return;
        };
        match field {
            "collection" => {
                let i = rotate(ed.coll, ed.collections.len(), d);
                self.editor_collection(i);
            }
            "day" => {
                let date = ed.date + Duration::days(i64::from(d));
                self.editor_date(date);
            }
            "start" => {
                let len = ed.end - ed.start;
                ed.start = snap(ed.start, d).min(DAY - STEP);
                ed.end = (ed.start + len).min(DAY);
            }
            "end" => {
                ed.end = snap(ed.end, d).clamp(ed.start + STEP, DAY);
            }
            "block" => ed.block = rotate(ed.block, ed.blocks.len(), d),
            _ => {}
        }
        self.render_editor();
    }

    /// Picks option `i` of a list: a collection, a day of the week strip,
    /// a block length or a block.
    pub fn editor_pick(&mut self, field: &str, i: i32) {
        let Some(ed) = self.editor_touched() else {
            return;
        };
        let i = usize::try_from(i).unwrap_or(0);
        match field {
            "collection" => self.editor_collection(i),
            "day" => {
                let date = week_start(ed.date) + Duration::days(i as i64 % 7);
                self.editor_date(date);
            }
            "length" => {
                if let Some(len) = LENGTHS.get(i) {
                    ed.end = (ed.start + len).min(DAY);
                }
            }
            "block" if i < ed.blocks.len() => ed.block = i,
            _ => {}
        }
        self.render_editor();
    }

    pub fn editor_set(&mut self, field: &str, v: i32) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        let v = u32::try_from(v).unwrap_or(0);
        match field {
            "work" => ed.work = v.max(1),
            "short" => ed.short = v,
            "long" => ed.long = v,
            "rounds" => ed.rounds = v.max(1),
            "est" => ed.est = v,
            _ => {}
        }
        self.render_editor();
    }

    pub fn editor_toggle(&mut self, field: &str, v: bool) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        match field {
            "custom" => ed.custom = v,
            "done" => ed.done = v,
            _ => {}
        }
        self.render_editor();
    }

    pub fn editor_close(&mut self) {
        self.editor = None;
        if let Some(ui) = self.ui() {
            ui.set_editor(EditorState::default());
        }
    }

    pub fn editor_delete(&mut self) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        if !ed.confirm_delete {
            ed.confirm_delete = true;
            self.render_editor();
            return;
        }
        let id = match &ed.target {
            Target::Block(id) | Target::Task(id) => id.clone(),
            _ => return,
        };
        let what = if ed.target.is_task() {
            "Task deleted"
        } else {
            "Block deleted"
        };
        if let Err(e) = self.store.delete_local(&id) {
            self.fail(&format!("Could not delete: {e}"));
            return;
        }
        if self.current_task.as_deref() == Some(id.as_str()) {
            self.current_task = None;
        }
        self.after_save(what);
    }

    pub fn editor_save(&mut self) {
        let Some(ed) = self.editor.clone() else {
            return;
        };
        if ed.read_only.is_some() {
            return;
        }
        let Some(ui) = self.ui() else { return };
        let title = ui.get_edit_title().trim().to_owned();
        let project = ui.get_edit_project().trim().to_owned();
        let result = if ed.target.is_task() {
            self.save_task(&ed, &title)
        } else {
            self.save_block(&ed, &title, &project)
        };
        match result {
            Ok(msg) => self.after_save(msg),
            Err(e) => self.fail(&e),
        }
    }

    fn fail(&mut self, msg: &str) {
        if let Some(ed) = self.editor.as_mut() {
            ed.error = msg.to_owned();
        }
        self.render_editor();
    }

    fn after_save(&mut self, msg: &str) {
        self.editor_close();
        let _ = self.worker.send(Cmd::SyncAll);
        self.reload();
        // A block edited while it runs: its new timer values apply to the
        // phases that have not started yet.
        let now = Utc::now();
        if let Some(b) = self.agenda.current_block(now) {
            let d = b.durations;
            self.timer.set_durations(d);
            self.refresh_timer(now);
        }
        self.show_toast(msg);
    }

    fn save_block(
        &mut self,
        ed: &Editor,
        name: &str,
        project: &str,
    ) -> Result<&'static str, String> {
        if name.is_empty() {
            return Err("Give the block a name.".into());
        }
        if ed.end <= ed.start {
            return Err("The block must end after it starts.".into());
        }
        let title = if project.is_empty() {
            name.to_owned()
        } else {
            format!("{project} · {name}")
        };
        let (start, end) = (at(ed.date, ed.start), at(ed.date, ed.end));
        let own_id = match &ed.target {
            Target::Block(id) => Some(id.as_str()),
            _ => None,
        };
        let existing = own_id.and_then(|id| self.store.event(id).ok().flatten());
        let old_desc = existing
            .as_ref()
            .map(|e| e.record.description.clone())
            .unwrap_or_default();
        let mut line: TomoLine = description::find(&old_desc)
            .map(|f| f.parsed.line)
            .unwrap_or_default();
        let values = [
            (keys::WORK, ed.work),
            (keys::SHORT, ed.short),
            (keys::LONG, ed.long),
            (keys::ROUNDS, ed.rounds),
        ];
        for (k, v) in values {
            if ed.custom {
                line.set(k, &v.to_string()).map_err(|e| e.to_string())?;
            } else {
                line.remove(k);
            }
        }
        let desc = description::write(&old_desc, &line);

        let stored = match existing {
            Some(mut e) => {
                e.record.title = title;
                e.record.description = desc;
                e.record.start = start;
                e.record.end = end;
                e
            }
            None => {
                let c = ed
                    .collections
                    .get(ed.coll)
                    .ok_or("Pick a calendar first.")?;
                let rid = new_local_remote_id();
                StoredEvent {
                    record: EventRecord {
                        id: item_id(&c.id, &rid),
                        title,
                        description: desc,
                        start,
                        end,
                        all_day: false,
                        collection: c.name.clone(),
                        color: c.color,
                    },
                    collection_id: c.id.clone(),
                    remote_id: rid,
                    etag: None,
                    raw: String::new(),
                }
            }
        };
        self.store
            .save_event_local(&stored)
            .map_err(|e| format!("Could not save: {e}"))?;
        Ok(if ed.target.is_new() {
            "Block added"
        } else {
            "Block saved"
        })
    }

    fn save_task(&mut self, ed: &Editor, title: &str) -> Result<&'static str, String> {
        if title.is_empty() {
            return Err("Name the task, starting with a verb.".into());
        }
        let existing = match &ed.target {
            Target::Task(id) => self.store.task(id).ok().flatten(),
            _ => None,
        };
        let old_notes = existing
            .as_ref()
            .map(|t| t.record.notes.clone())
            .unwrap_or_default();
        let block = ed.blocks.get(ed.block).filter(|b| !b.is_empty());
        let found = description::find(&old_notes);
        // No tomo: line is added for a task with nothing to plan.
        let notes = if found.is_some() || ed.est > 0 || block.is_some() {
            let mut line = found.map(|f| f.parsed.line).unwrap_or_default();
            if ed.est > 0 {
                line.set(keys::EST, &ed.est.to_string())
                    .map_err(|e| e.to_string())?;
            } else {
                line.remove(keys::EST);
            }
            match block {
                Some(b) => line.set(keys::BLOCK, b).map_err(|e| e.to_string())?,
                None => {
                    line.remove(keys::BLOCK);
                }
            }
            description::write(&old_notes, &line)
        } else {
            old_notes
        };

        let stored = match existing {
            Some(mut t) => {
                t.record.title = title.to_owned();
                t.record.notes = notes;
                t.record.due = Some(ed.date);
                t.record.completed = ed.done;
                t
            }
            None => {
                let c = ed.collections.get(ed.coll).ok_or("Pick a list first.")?;
                let rid = new_local_remote_id();
                StoredTask {
                    record: TaskRecord {
                        id: item_id(&c.id, &rid),
                        title: title.to_owned(),
                        notes,
                        due: Some(ed.date),
                        project: c.name.clone(),
                        color: c.color,
                        completed: ed.done,
                        pomodoros: PomoCount::default(),
                    },
                    collection_id: c.id.clone(),
                    remote_id: rid,
                    etag: None,
                    raw: String::new(),
                }
            }
        };
        self.store
            .save_task_local(&stored)
            .map_err(|e| format!("Could not save: {e}"))?;
        Ok(if ed.target.is_new() {
            "Task added"
        } else {
            "Task saved"
        })
    }

    pub(super) fn render_editor(&mut self) {
        let Some(ui) = self.ui() else { return };
        let Some(ed) = &self.editor else {
            ui.set_editor(EditorState::default());
            return;
        };
        let task = ed.target.is_task();
        let heading = match ed.target {
            Target::NewBlock => "New focus block",
            Target::Block(_) => "Edit focus block",
            Target::NewTask => "New task",
            Target::Task(_) => "Edit task",
        };
        let choice = |c: &Collection, selected: bool| Choice {
            label: s(&c.name),
            sub: s(self.account_name(&c.account_id)),
            tint: self.colors_for(c.color, &c.name).accent,
            selected,
        };
        let collections: Vec<Choice> = ed
            .collections
            .iter()
            .enumerate()
            .map(|(i, c)| choice(c, i == ed.coll))
            .collect();
        let (collection, collection_tint) = ed
            .collections
            .get(ed.coll)
            .map(|c| {
                let account = self.account_name(&c.account_id);
                let label = if account.is_empty() {
                    c.name.clone()
                } else {
                    format!("{} · {account}", c.name)
                };
                (label, self.colors_for(c.color, &c.name).accent)
            })
            .unwrap_or_else(|| ("None available".into(), Color::default()));
        let first = week_start(ed.date);
        let days: Vec<WeekDay> = (0..7)
            .map(|i| {
                let d = first + Duration::days(i);
                WeekDay {
                    weekday: s(d.format("%a").to_string()),
                    num: s(d.day().to_string()),
                    selected: d == ed.date,
                    today: d == self.today,
                }
            })
            .collect();
        let len = ed.end.saturating_sub(ed.start);
        let lengths: Vec<Choice> = LENGTHS
            .iter()
            .map(|&m| Choice {
                label: s(length(m)),
                sub: s(""),
                tint: Color::default(),
                selected: m == len,
            })
            .collect();
        let blocks: Vec<Choice> = ed
            .blocks
            .iter()
            .enumerate()
            .map(|(i, b)| Choice {
                label: s(if b.is_empty() { "Anytime" } else { b }),
                sub: s(if b.is_empty() {
                    "No block: shows under Anytime"
                } else {
                    ""
                }),
                tint: Color::default(),
                selected: i == ed.block,
            })
            .collect();
        let note = ed.read_only.clone().unwrap_or_else(|| {
            if task {
                String::new()
            } else {
                "Saved to your calendar with a tomo: line, like an agent would.".into()
            }
        });
        let block = ed
            .blocks
            .get(ed.block)
            .filter(|b| !b.is_empty())
            .cloned()
            .unwrap_or_else(|| "Anytime".into());
        let overlap = if task || ed.read_only.is_some() {
            String::new()
        } else {
            match self.overlaps(ed).as_slice() {
                [] => String::new(),
                list => format!(
                    "Overlaps {}. Both stay in your calendar; a meeting pauses the timer unless you press play.",
                    list.join(", ")
                ),
            }
        };
        ui.set_editor(EditorState {
            open: true,
            overlap: s(overlap),
            task,
            heading: s(heading),
            note: s(note),
            read_only: ed.read_only.is_some(),
            collection_label: s(if task { "List" } else { "Calendar" }),
            collection: s(collection),
            collection_tint,
            collections: ModelRc::new(VecModel::from(collections)),
            days: ModelRc::new(VecModel::from(days)),
            lengths: ModelRc::new(VecModel::from(lengths)),
            blocks: ModelRc::new(VecModel::from(blocks)),
            can_pick_collection: ed.target.is_new() && ed.collections.len() > 1,
            day: s(day_label(ed.date, self.today)),
            start: s(clock(ed.start)),
            end: s(clock(ed.end)),
            length: s(length(len)),
            custom: ed.custom,
            defaults: s(format!(
                "Uses your timer defaults: {}",
                self.settings.timer.summary()
            )),
            work: ed.work as i32,
            short: ed.short as i32,
            long: ed.long as i32,
            rounds: ed.rounds as i32,
            block: s(block),
            est: ed.est as i32,
            done: ed.done,
            can_delete: !ed.target.is_new() && ed.read_only.is_none(),
            confirm_delete: ed.confirm_delete,
            error: s(&ed.error),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarter_hour_steps() {
        assert_eq!(snap(9 * 60, 1), 9 * 60 + 15);
        assert_eq!(snap(9 * 60, -1), 8 * 60 + 45);
        assert_eq!(snap(9 * 60 + 7, 1), 9 * 60 + 15);
        assert_eq!(snap(9 * 60 + 7, -1), 9 * 60);
        assert_eq!(snap(0, -1), 0);
        assert_eq!(rotate(0, 3, -1), 2);
        assert_eq!(rotate(2, 3, 1), 0);
    }

    #[test]
    fn labels() {
        assert_eq!(clock(9 * 60 + 5), "09:05");
        assert_eq!(clock(DAY), "Midnight");
        assert_eq!(length(150), "2 h 30 min");
        assert_eq!(length(120), "2 h");
        assert_eq!(length(45), "45 min");
        let d = NaiveDate::from_ymd_opt(2026, 12, 13).unwrap();
        assert_eq!(day_label(d, d), "Today · Sun, Dec 13");
        assert_eq!(day_label(d + Duration::days(3), d), "Wed, Dec 16");
    }

    #[test]
    fn local_minutes_round_trip() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 13).unwrap();
        for m in [0, 9 * 60 + 30, 23 * 60 + 45] {
            assert_eq!(minutes(at(d, m), d), m);
        }
        assert_eq!(minutes(at(d, DAY), d), DAY);
    }
}
