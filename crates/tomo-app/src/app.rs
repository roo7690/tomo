//! UI controller: owns the timer and the store connection on the UI thread,
//! builds the view models and handles user actions.

use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::Instant;

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, Utc};
use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};
use tomo_core::agenda::{self, day_bounds, plural};
use tomo_core::{
    AgendaDay, Dot, Durations, Entry, FocusSession, Phase, TaskView, TimerEvent, TimerMachine,
};
use tomo_format::AGENT_INSTRUCTION;
use tomo_store::{Account, CollectionKind, OpKind, ProviderKind, Settings, Store};
use tomo_sync::ANY_ACCOUNT;

use crate::colors::{self, ProjectColors};
use crate::mascot::{self, Player};
use crate::platform::{self, Clipboard};
use crate::worker::{Cmd, Event};
use crate::{
    AccountRow, AddAccountState, AgendaEntry, CollectionRow, DayCell, DayView, MainWindow, NowCard,
    OverviewBlock, OverviewView, PresetRow, SettingsView, TaskRow, Theme, ThemeRow, TimerView,
    UpcomingRow,
};

mod editor;
mod glance;

const TOAST_SECS: u64 = 3;

struct Offer {
    block_id: String,
    task_id: String,
    text: String,
}

#[derive(Default)]
struct Cycle {
    sessions: u32,
    minutes: i64,
    task: Option<String>,
}

pub struct App {
    ui: slint::Weak<MainWindow>,
    store: Store,
    settings: Settings,
    timer: TimerMachine,
    today: NaiveDate,
    agenda: AgendaDay,
    current_task: Option<String>,
    last_block: Option<String>,
    /// The meeting the user chose to focus through: it no longer holds the
    /// timer, but stays on screen.
    meeting_override: Option<String>,
    /// [`platform::SUPPORT_URL`]; screenshots set a sample.
    pub(crate) support_url: String,
    offer: Option<Offer>,
    month: (i32, u32),
    selected: NaiveDate,
    cycle: Cycle,
    syncing: Vec<String>,
    copied_until: Option<Instant>,
    toast: Option<(String, Instant)>,
    worker: Sender<Cmd>,
    clipboard: Clipboard,
    pub player: Player,
    oauth_ready: (bool, bool),
    thumbs: Vec<slint::Image>,
    editor: Option<editor::Editor>,
    /// Desktop mini window (always on top), when created.
    mini: Option<slint::Weak<crate::MiniWindow>>,
    /// Desktop tray icon, when a tray host is available.
    pub(crate) tray: Option<crate::tray::Tray>,
    /// Last content written for the home-screen widget.
    widget_key: Option<String>,
    /// Mini window: the user swapped agenda/mascot by hand; cleared when a
    /// focus session starts or ends.
    mini_swapped: bool,
    /// "Focus running" as seen by the last mini refresh.
    mini_running: Option<bool>,
}

fn rgb(c: u32) -> Color {
    Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn s(v: impl AsRef<str>) -> SharedString {
    SharedString::from(v.as_ref())
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(v)))
}

fn hm(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local).format("%H:%M").to_string()
}

fn ago(t: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let m = (now - t).num_minutes();
    match m {
        ..=0 => "just now".into(),
        1..=59 => format!("{m} min ago"),
        60..=1439 => format!("{} h ago", m / 60),
        _ => t.with_timezone(&Local).format("%b %-d").to_string(),
    }
}

impl App {
    pub fn new(
        ui: &MainWindow,
        store: Store,
        worker: Sender<Cmd>,
        oauth_ready: (bool, bool),
    ) -> Self {
        let settings = store.settings().unwrap_or_default();
        let today = Local::now().date_naive();
        let player = Player::new(mascot::theme(&settings.theme));
        let mut app = Self {
            ui: ui.as_weak(),
            timer: TimerMachine::new(settings.timer.durations()),
            agenda: AgendaDay {
                date: today,
                entries: Vec::new(),
                anytime: Vec::new(),
            },
            settings,
            store,
            today,
            current_task: None,
            last_block: None,
            meeting_override: None,
            support_url: platform::SUPPORT_URL.to_owned(),
            offer: None,
            month: (today.year(), today.month()),
            selected: today,
            cycle: Cycle::default(),
            syncing: Vec::new(),
            copied_until: None,
            toast: None,
            worker,
            clipboard: Clipboard::new(),
            player,
            oauth_ready,
            thumbs: mascot::THEMES
                .iter()
                .map(|t| {
                    mascot::thumbnail(t)
                        .map(slint::Image::from_rgba8)
                        .unwrap_or_default()
                })
                .collect(),
            editor: None,
            mini: None,
            tray: None,
            widget_key: None,
            mini_swapped: false,
            mini_running: None,
        };
        app.apply_theme();
        app.reload();
        app
    }

    fn accent(&self) -> Color {
        rgb(self.player.theme().accent)
    }

    fn apply_theme(&mut self) {
        if let Some(ui) = self.ui() {
            ui.global::<Theme>().set_accent(self.accent());
        }
    }

    pub fn set_theme(&mut self, id: &str) {
        let theme = mascot::theme(id);
        self.settings.theme = theme.id.to_owned();
        let _ = self.store.save_settings(&self.settings);
        self.player = Player::new(theme);
        self.apply_theme();
        let now = Utc::now();
        self.refresh_timer(now);
        self.refresh_day(now);
        self.refresh_settings();
    }

    fn ui(&self) -> Option<MainWindow> {
        self.ui.upgrade()
    }

    fn show_toast(&mut self, text: &str) {
        self.toast = Some((text.to_owned(), Instant::now()));
        if let Some(ui) = self.ui() {
            ui.set_toast(s(text));
        }
    }

    /// Re-reads everything from the store and refreshes every screen.
    pub fn reload(&mut self) {
        self.settings = self.store.settings().unwrap_or_default();
        self.load_agenda();
        let now = Utc::now();
        self.refresh_timer(now);
        self.refresh_day(now);
        self.refresh_overview();
        self.refresh_settings();
    }

    fn load_agenda(&mut self) {
        let (from, to) = day_bounds(self.today, &Local);
        let events = self.store.events_between(from, to).unwrap_or_default();
        let tasks = self
            .store
            .tasks(Some((self.today, self.today)))
            .unwrap_or_default();
        self.agenda = AgendaDay::build(self.today, &Local, &events, &tasks, &self.settings.timer);
    }

    fn task_view(&self, id: &str) -> Option<TaskView> {
        self.store
            .task(id)
            .ok()
            .flatten()
            .map(|t| TaskView::new(t.record))
    }

    // ---- clock ----------------------------------------------------------

    /// Called every 250 ms.
    pub fn tick(&mut self) {
        let now = Utc::now();
        let today = Local::now().date_naive();
        if today != self.today {
            self.today = today;
            self.load_agenda();
            self.refresh_overview();
        }
        if let Some((_, at)) = &self.toast
            && at.elapsed().as_secs() >= TOAST_SECS
        {
            self.toast = None;
            if let Some(ui) = self.ui() {
                ui.set_toast(s(""));
            }
        }
        if self.copied_until.is_some_and(|t| Instant::now() > t) {
            self.copied_until = None;
            self.refresh_settings();
        }
        self.follow_agenda(now);
        let events = self.timer.tick(now);
        let had_events = !events.is_empty();
        for e in events {
            self.on_timer_event(e, now);
        }
        self.refresh_timer(now);
        if had_events || now.timestamp() % 15 == 0 {
            self.refresh_day(now);
        }
        self.refresh_mini(now);
        #[cfg(target_os = "android")]
        self.write_widget(now);
        if self.tray.is_some() {
            let state = crate::tray::TrayState::from_glance(&self.glance(now, 0));
            if let Some(t) = &mut self.tray {
                t.update(state);
            }
        }
    }

    /// Links the timer to the agenda (AGENTS.md §7).
    fn follow_agenda(&mut self, now: DateTime<Utc>) {
        // A meeting holds the timer (§7) unless the user started a pomodoro
        // during it.
        let meeting = match self.agenda.current(now) {
            Some(Entry::Meeting(m)) => Some(m.id.clone()),
            _ => None,
        };
        match meeting {
            Some(id) if self.meeting_override.as_ref() == Some(&id) => {}
            Some(_) => {
                self.meeting_override = None;
                self.timer.hold(now);
            }
            None => {
                self.meeting_override = None;
                if self.timer.is_held() {
                    self.timer.release(now);
                }
            }
        }

        // Keyed by start and title, not id: a block created in the app gets
        // a new id from the server, and must not restart the cycle.
        let block = self.agenda.current_block(now).map(|b| {
            (
                format!("{}|{}", b.event.start.timestamp(), b.event.title),
                b.durations,
                b.block.title.name.clone(),
                b.first_unfinished()
                    .map(|t| (t.task.id.clone(), t.task.title.clone())),
            )
        });
        match block {
            Some((id, durations, name, first)) if self.last_block.as_ref() != Some(&id) => {
                // A block starts: use its timer values and offer its first task.
                if self.timer.is_running() || self.timer.is_held() {
                    self.timer.set_durations(durations);
                } else {
                    self.timer.restart_cycle(durations);
                }
                self.timer.stop_after_phase(false);
                self.offer = first
                    .filter(|_| !self.timer.is_running())
                    .map(|(task_id, title)| Offer {
                        block_id: self
                            .agenda
                            .current_block(now)
                            .map(|b| b.event.id.clone())
                            .unwrap_or_default(),
                        task_id,
                        text: format!("{name} started. Start on “{title}”?"),
                    });
                self.last_block = Some(id);
            }
            None if self.last_block.is_some() => {
                // The block ended: stop after the current phase.
                if self.timer.is_running() {
                    self.timer.stop_after_phase(true);
                } else {
                    self.timer.set_durations(self.settings.timer.durations());
                }
                self.last_block = None;
                self.offer = None;
            }
            _ => {}
        }
    }

    fn on_timer_event(&mut self, e: TimerEvent, now: DateTime<Utc>) {
        match e {
            TimerEvent::Completed {
                phase: Phase::Focus,
                started,
                ended,
            } => {
                self.log_focus(started, ended, now);
                let next = self.timer.phase();
                let (title, body) =
                    alert_text(Phase::Focus, next, self.timer.length_of(next), false, None);
                platform::notify(&title, &body);
            }
            TimerEvent::Completed { phase, .. } => {
                if phase == Phase::Long {
                    self.cycle = Cycle::default();
                }
                let task = self
                    .current_task
                    .as_deref()
                    .and_then(|id| self.task_view(id))
                    .map(|t| t.task.title);
                let next = self.timer.phase();
                let (title, body) = alert_text(
                    phase,
                    next,
                    self.timer.length_of(next),
                    false,
                    task.as_deref(),
                );
                platform::notify(&title, &body);
            }
            TimerEvent::Finished => {
                self.timer.set_durations(self.settings.timer.durations());
                let (title, body) =
                    alert_text(Phase::Focus, Phase::Focus, Duration::zero(), true, None);
                platform::notify(&title, &body);
            }
        }
    }

    /// Records a completed focus session: Focus log and pomodoro count (§8).
    fn log_focus(&mut self, start: DateTime<Utc>, end: DateTime<Utc>, now: DateTime<Utc>) {
        let task = self
            .current_task
            .as_deref()
            .and_then(|id| self.task_view(id));
        let block = self
            .agenda
            .blocks()
            .find(|b| {
                b.event.start <= start.max(b.event.start)
                    && b.event.end >= end.min(b.event.end)
                    && b.event.start < end
                    && b.event.end > start
            })
            .map(|b| b.event.title.clone());
        let session = FocusSession {
            id: tomo_sync::oauth::random_hex(8),
            start,
            end,
            task_id: task.as_ref().map(|t| t.task.id.clone()),
            task_title: task.as_ref().map(|t| t.task.title.clone()),
            block_title: block,
        };
        let _ = self.store.add_session(&session);
        if self.settings.log_sessions {
            let owner = self
                .settings
                .focus_log
                .as_deref()
                .and_then(|id| self.store.collection(id).ok().flatten())
                .map(|c| c.account_id)
                .unwrap_or_else(|| ANY_ACCOUNT.to_owned());
            let _ = self.store.push_op(&owner, OpKind::LogSession, &session.id);
        }
        if let Some(t) = &task {
            let _ = self
                .store
                .add_pomodoro(&t.task.id, self.settings.count_pomodoros);
        }
        self.cycle.sessions += 1;
        self.cycle.minutes += (end - start).num_minutes();
        self.cycle.task = task.map(|t| t.task.title).or(self.cycle.task.take());
        let _ = self.worker.send(Cmd::SyncAll);
        self.load_agenda();
        self.refresh_day(now);
        self.refresh_overview();
    }

    // ---- views ----------------------------------------------------------

    fn sync_chip(&self) -> (String, bool, bool) {
        let accounts = self.store.accounts().unwrap_or_default();
        if accounts.is_empty() {
            return ("Not connected".into(), false, false);
        }
        if !self.syncing.is_empty() {
            return ("Syncing…".into(), true, false);
        }
        if let Some(a) = accounts.iter().find(|a| a.last_error.is_some()) {
            let e = a.last_error.clone().unwrap_or_default();
            return (format!("{e} · {}", a.name), false, true);
        }
        let label = match accounts.as_slice() {
            [one] => format!("Synced · {}", one.name),
            many => format!("Synced · {} accounts", many.len()),
        };
        (label, true, false)
    }

    fn colors_for(&self, color: Option<u32>, project: &str) -> ProjectColors {
        colors::project(color, project)
    }

    /// The running block, else the meeting now, else the next block.
    fn context_line(&self, now: DateTime<Utc>) -> String {
        match (self.agenda.current_block(now), self.agenda.current(now)) {
            (Some(b), _) => format!("{} block · until {}", b.block.title.name, hm(b.event.end)),
            (None, Some(Entry::Meeting(e))) => format!("{} · until {}", e.title, hm(e.end)),
            _ => match self.agenda.blocks().find(|b| b.event.start > now) {
                Some(b) => format!("Next: {} at {}", b.block.title.name, hm(b.event.start)),
                None => "No block now".into(),
            },
        }
    }

    fn refresh_timer(&mut self, now: DateTime<Utc>) {
        let Some(ui) = self.ui() else { return };
        let (sync_label, sync_ok, sync_error) = self.sync_chip();
        let task = self
            .current_task
            .as_deref()
            .and_then(|id| self.task_view(id));
        // The design colours the task dot and current cycle dot with the
        // theme accent.
        let accent = self.accent();
        // The block line names the running block, even during a meeting;
        // the meeting gets its own line so it stays visible.
        let context = self.context_line(now);
        let in_block = self.agenda.current_block(now).is_some();
        let meetings: Vec<String> = self
            .agenda
            .meetings_at(now)
            .map(|m| format!("{} until {}", m.title, hm(m.end)))
            .collect();
        let meeting_note = if meetings.is_empty() {
            String::new()
        } else if self.timer.is_held() {
            format!(
                "Meeting: {} · timer paused. Press play to focus anyway.",
                meetings.join(", ")
            )
        } else {
            format!("Meeting: {}", meetings.join(", "))
        };
        let time = self.timer.display(now);
        let dots: Vec<i32> = self
            .timer
            .dots()
            .into_iter()
            .map(|d| match d {
                Dot::Done => 0,
                Dot::Current => 1,
                Dot::Todo => 2,
            })
            .collect();
        let long_break = self.timer.phase() == Phase::Long;
        let summary = {
            let h = self.cycle.minutes / 60;
            let m = self.cycle.minutes % 60;
            let dur = if h > 0 {
                format!("{h} h {m} min")
            } else {
                format!("{m} min")
            };
            let on = self
                .cycle
                .task
                .as_ref()
                .map(|t| format!(" on “{t}”"))
                .unwrap_or_default();
            format!(
                "{} · {dur}{on}. {} says: take a real break.",
                plural(self.cycle.sessions as usize, "block"),
                self.player.theme().name
            )
        };
        let mascot_state = self.timer.mascot();
        if let Some((key, bytes)) = self.player.set_state(mascot_state) {
            spawn_decode(self.ui.clone(), key, bytes);
        }
        let view = TimerView {
            sync_label: s(sync_label),
            sync_ok,
            sync_error,
            has_task: task.is_some(),
            task_title: s(task.as_ref().map(|t| t.task.title.as_str()).unwrap_or("")),
            task_accent: accent,
            context: s(context),
            in_block,
            meeting_note: s(meeting_note),
            phase_label: s(self.timer.phase().label()),
            time_chars: model(time.chars().map(|c| s(c.to_string())).collect()),
            time: s(time),
            dots: model(dots),
            running: self.timer.is_running(),
            held: self.timer.is_held(),
            mascot_alt: s(self.player.alt()),
            long_break,
            cycle_title: s(if self.cycle.sessions > 0 {
                "Cycle complete"
            } else {
                "Long break"
            }),
            cycle_summary: s(if self.cycle.sessions > 0 {
                summary
            } else {
                String::new()
            }),
            logged: self.settings.log_sessions && self.cycle.sessions > 0,
            offer: self.offer.is_some(),
            offer_text: s(self.offer.as_ref().map(|o| o.text.as_str()).unwrap_or("")),
        };
        ui.set_timer(view);
    }

    fn task_row(&self, t: &TaskView, meta: String) -> TaskRow {
        TaskRow {
            id: s(&t.task.id),
            title: s(&t.task.title),
            meta: s(meta),
            progress: s(t.progress()),
            done: t.task.completed,
            current: self.current_task.as_deref() == Some(t.task.id.as_str()),
            off_format: t.parsed.is_off_format(),
        }
    }

    fn refresh_day(&mut self, now: DateTime<Utc>) {
        let Some(ui) = self.ui() else { return };
        let entries: Vec<AgendaEntry> = self
            .agenda
            .entries
            .iter()
            .map(|e| match e {
                Entry::Block(b) => {
                    let c = self.colors_for(b.event.color, b.project());
                    AgendaEntry {
                        id: s(&b.event.id),
                        meeting: false,
                        start: s(hm(b.event.start)),
                        end: s(hm(b.event.end)),
                        title: s(&b.event.title),
                        summary: s(b.durations.summary()),
                        bg: c.bg,
                        fg2: c.fg2,
                        rule: c.rule,
                        off_format: b.block.is_off_format(),
                        tasks: model(
                            b.tasks
                                .iter()
                                .map(|t| self.task_row(t, String::new()))
                                .collect(),
                        ),
                    }
                }
                Entry::Meeting(m) => AgendaEntry {
                    id: s(&m.id),
                    meeting: true,
                    start: s(hm(m.start)),
                    end: s(hm(m.end)),
                    title: s(&m.title),
                    summary: s(""),
                    bg: Color::default(),
                    fg2: Color::default(),
                    rule: Color::default(),
                    off_format: false,
                    tasks: model(Vec::new()),
                },
            })
            .collect();
        let anytime: Vec<TaskRow> = self
            .agenda
            .anytime
            .iter()
            .map(|t| {
                let state = if t.task.completed { "done" } else { "no block" };
                self.task_row(t, format!("{} · {state}", t.task.project))
            })
            .collect();

        let now_card = match self.agenda.current_block(now) {
            Some(b) => {
                let task = self
                    .current_task
                    .as_deref()
                    .and_then(|id| b.tasks.iter().find(|t| t.task.id == id))
                    .or_else(|| b.first_unfinished());
                let left = self.timer.remaining(now).num_minutes() + 1;
                let sub = match self.timer.phase() {
                    Phase::Focus if self.timer.is_running() => format!(
                        "Pomodoro {} of {} · {left} min left",
                        self.timer.done_in_cycle() + 1,
                        self.timer.durations().rounds
                    ),
                    Phase::Focus => format!(
                        "Pomodoro {} of {} · ready",
                        self.timer.done_in_cycle() + 1,
                        self.timer.durations().rounds
                    ),
                    Phase::Short => format!("Short break · {left} min left"),
                    Phase::Long => format!("Long break · {left} min left"),
                };
                NowCard {
                    visible: true,
                    label: s(format!("NOW · {}", b.block.title.name.to_uppercase())),
                    title: s(task
                        .map(|t| t.task.title.as_str())
                        .unwrap_or(&b.event.title)),
                    sub: s(sub),
                    accent: self.accent(),
                }
            }
            None => NowCard::default(),
        };
        let has_accounts = !self.store.accounts().unwrap_or_default().is_empty();
        let view = DayView {
            date_label: s(self.today.format("%a, %b %-d").to_string().to_uppercase()),
            title: s("Today"),
            now: now_card,
            empty: entries.is_empty() && anytime.is_empty(),
            entries: model(entries),
            anytime: model(anytime),
            has_accounts,
        };
        ui.set_day(view);
    }

    fn refresh_overview(&mut self) {
        let Some(ui) = self.ui() else { return };
        let (y, m) = self.month;
        let first = NaiveDate::from_ymd_opt(y, m, 1).expect("valid month");
        let grid_start = first - Duration::days(i64::from(first.weekday().num_days_from_sunday()));
        let grid_end = grid_start + Duration::days(42);
        let (from, _) = day_bounds(grid_start, &Local);
        let (_, to) = day_bounds(grid_end, &Local);
        let events = self.store.events_between(from, to).unwrap_or_default();
        let tasks = self
            .store
            .tasks(Some((grid_start, grid_end)))
            .unwrap_or_default();
        let cells: Vec<DayCell> = agenda::month_grid(y, m, &Local, &events, &tasks)
            .into_iter()
            .map(|c| DayCell {
                key: s(c.date.to_string()),
                label: s(c.date.day().to_string()),
                in_month: c.in_month,
                today: c.date == self.today,
                selected: c.date == self.selected,
                blocks: c.blocks,
                meetings: c.meetings,
                tasks: c.tasks_due,
            })
            .collect();

        let (df, dt) = day_bounds(self.selected, &Local);
        let day_events = self.store.events_between(df, dt).unwrap_or_default();
        let day_tasks = self
            .store
            .tasks(Some((self.selected, self.selected)))
            .unwrap_or_default();
        let day = AgendaDay::build(
            self.selected,
            &Local,
            &day_events,
            &day_tasks,
            &self.settings.timer,
        );
        // Blocks and meetings in time order; the screen filters them.
        let blocks: Vec<OverviewBlock> = day
            .entries
            .iter()
            .map(|entry| {
                let ev = entry.event();
                let time = s(format!("{}–{}", hm(ev.start), hm(ev.end)));
                match entry {
                    Entry::Block(b) => {
                        let c = self.colors_for(b.event.color, b.project());
                        OverviewBlock {
                            id: s(&b.event.id),
                            time,
                            title: s(&b.event.title),
                            count: s(if b.tasks.is_empty() {
                                String::new()
                            } else {
                                plural(b.tasks.len(), "task")
                            }),
                            bg: c.bg,
                            fg2: c.fg2,
                            meeting: false,
                        }
                    }
                    Entry::Meeting(e) => OverviewBlock {
                        id: s(&e.id),
                        time,
                        title: s(&e.title),
                        count: s("Meeting"),
                        // Drawn with the theme's surface colours.
                        bg: Color::default(),
                        fg2: Color::default(),
                        meeting: true,
                    },
                }
            })
            .collect();
        let later = self
            .store
            .tasks(Some((
                self.selected + Duration::days(1),
                self.selected + Duration::days(60),
            )))
            .unwrap_or_default();
        let upcoming: Vec<UpcomingRow> = agenda::coming_up(self.selected, &later, 5)
            .into_iter()
            .map(|t| UpcomingRow {
                id: s(&t.task.id),
                title: s(&t.task.title),
                meta: s(format!(
                    "{} · {}",
                    t.task.project,
                    t.task
                        .due
                        .map(|d| d.format("%a, %b %-d").to_string())
                        .unwrap_or_default()
                )),
                progress: s(t.progress()),
                dot: self.colors_for(t.task.color, &t.task.project).accent,
            })
            .collect();
        let day_tasks: Vec<UpcomingRow> = day
            .all_tasks()
            .map(|t| UpcomingRow {
                id: s(&t.task.id),
                title: s(&t.task.title),
                meta: s(format!(
                    "{} · {}",
                    t.task.project,
                    t.parsed
                        .settings
                        .block
                        .clone()
                        .unwrap_or_else(|| "anytime".into())
                )),
                progress: s(t.progress()),
                dot: self.colors_for(t.task.color, &t.task.project).accent,
            })
            .collect();
        let view = OverviewView {
            day_tasks: model(day_tasks),
            month_label: s(first.format("%B %Y").to_string()),
            cells: model(cells),
            selected_label: s(self.selected.format("%a, %b %-d").to_string()),
            selected_summary: s(day.summary()),
            blocks: model(blocks),
            upcoming_label: s(format!(
                "COMING UP AFTER {}",
                self.selected.format("%b %-d").to_string().to_uppercase()
            )),
            upcoming: model(upcoming),
        };
        ui.set_overview(view);
    }

    fn account_row(&self, a: &Account, now: DateTime<Utc>) -> AccountRow {
        let colls = self.store.collections(Some(&a.id)).unwrap_or_default();
        let has_events = colls.iter().any(|c| c.kind == CollectionKind::Events);
        let has_tasks = colls.iter().any(|c| c.kind == CollectionKind::Tasks);
        let what = match (has_events, has_tasks) {
            (true, true) => "events + tasks",
            (true, false) => "events",
            (false, true) => "tasks",
            _ => "no collections",
        };
        let syncing = self.syncing.contains(&a.id);
        let status = if syncing {
            "Syncing…".to_owned()
        } else if let Some(e) = &a.last_error {
            e.clone()
        } else if let Some(t) = a.last_sync {
            let how = if a.kind == ProviderKind::CalDav {
                what.to_owned()
            } else {
                "OAuth".to_owned()
            };
            format!("Synced {} · {how}", ago(t, now))
        } else {
            "Not synced yet".into()
        };
        AccountRow {
            id: s(&a.id),
            letter: s(badge_letter(a)),
            name: s(&a.name),
            kind: s(a.kind.label()),
            status: s(status),
            ok: a.last_sync.is_some() && a.last_error.is_none(),
            error: a.last_error.is_some(),
            dark_badge: a.kind == ProviderKind::CalDav,
            syncing,
        }
    }

    pub(crate) fn refresh_settings(&mut self) {
        let Some(ui) = self.ui() else { return };
        let now = Utc::now();
        let accounts = self.store.accounts().unwrap_or_default();
        let letter = |id: &str| {
            accounts
                .iter()
                .find(|a| a.id == id)
                .map(badge_letter)
                .unwrap_or_default()
        };
        let collections: Vec<CollectionRow> = self
            .store
            .collections(None)
            .unwrap_or_default()
            .into_iter()
            .map(|c| {
                let kind = match c.kind {
                    CollectionKind::Events => "Events",
                    CollectionKind::Tasks => "Tasks",
                };
                let write = if self.settings.focus_log.as_deref() == Some(c.id.as_str()) {
                    " · write"
                } else {
                    ""
                };
                CollectionRow {
                    badge: s(format!("{kind} · {}{write}", letter(&c.account_id))),
                    color: self.colors_for(c.color, &c.name).accent,
                    id: s(&c.id),
                    name: s(&c.name),
                    enabled: c.enabled,
                }
            })
            .collect();
        let names: Vec<&str> = accounts.iter().map(|a| a.name.as_str()).collect();
        let t = self.settings.timer;
        let themes: Vec<ThemeRow> = mascot::THEMES
            .iter()
            .zip(&self.thumbs)
            .map(|(t, thumb)| ThemeRow {
                id: s(t.id),
                name: s(t.name),
                note: s(t.note),
                accent: rgb(t.accent),
                thumb: thumb.clone(),
                selected: t.id == self.player.theme().id,
            })
            .collect();
        let view = SettingsView {
            theme_name: s(self.player.theme().name),
            themes: model(themes),
            accounts_summary: s(if names.is_empty() {
                "None".to_owned()
            } else {
                names.join(", ")
            }),
            timer_summary: s(t.summary()),
            instruction: s(AGENT_INSTRUCTION),
            flag_off_format: self.settings.flag_off_format,
            count_pomodoros: self.settings.count_pomodoros,
            log_sessions: self.settings.log_sessions,
            work: t.work as i32,
            short: t.short as i32,
            long: t.long as i32,
            rounds: t.rounds as i32,
            accounts: model(accounts.iter().map(|a| self.account_row(a, now)).collect()),
            collections: model(collections),
            notice: s(self
                .store
                .latest_notice()
                .ok()
                .flatten()
                .map(|(n, _)| n)
                .unwrap_or_default()),
            copied: self.copied_until.is_some(),
            has_support: !self.support_url.is_empty(),
        };
        ui.set_settings(view);
    }

    // ---- actions --------------------------------------------------------

    pub fn toggle(&mut self) {
        let now = Utc::now();
        self.timer.toggle(now);
        if self.timer.is_running() {
            self.offer = None;
            // Started during a meeting: focus through it.
            if let Some(Entry::Meeting(m)) = self.agenda.current(now) {
                self.meeting_override = Some(m.id.clone());
            }
        }
        self.refresh_timer(now);
    }

    pub fn reset(&mut self) {
        self.timer.reset();
        self.refresh_timer(Utc::now());
    }

    pub fn skip(&mut self) {
        let now = Utc::now();
        if self.timer.phase() == Phase::Long {
            self.cycle = Cycle::default();
        }
        self.timer.skip(now);
        self.refresh_timer(now);
    }

    pub fn extend(&mut self) {
        self.timer.extend(Duration::minutes(5));
        self.refresh_timer(Utc::now());
    }

    pub fn accept_offer(&mut self) {
        let now = Utc::now();
        if let Some(o) = self.offer.take() {
            self.current_task = Some(o.task_id);
            if let Some(b) = self
                .agenda
                .current_block(now)
                .filter(|b| b.event.id == o.block_id)
            {
                let d: Durations = b.durations;
                if !self.timer.is_running() {
                    self.timer.restart_cycle(d);
                }
            }
            self.timer.start(now);
        }
        self.refresh_timer(now);
        self.refresh_day(now);
    }

    pub fn dismiss_offer(&mut self) {
        self.offer = None;
        self.refresh_timer(Utc::now());
    }

    pub fn pick_task(&mut self, id: &str) {
        self.current_task = Some(id.to_owned());
        self.offer = None;
        let now = Utc::now();
        self.refresh_timer(now);
        self.refresh_day(now);
        if let Some(ui) = self.ui() {
            ui.set_tab(0);
        }
    }

    pub fn month_step(&mut self, d: i32) {
        let (mut y, mut m) = self.month;
        let idx = y * 12 + m as i32 - 1 + d;
        y = idx.div_euclid(12);
        m = (idx.rem_euclid(12) + 1) as u32;
        self.month = (y, m);
        self.selected = if (y, m) == (self.today.year(), self.today.month()) {
            self.today
        } else {
            NaiveDate::from_ymd_opt(y, m, 1).expect("valid")
        };
        self.refresh_overview();
    }

    pub fn select_day(&mut self, key: &str) {
        if let Ok(d) = key.parse::<NaiveDate>() {
            self.selected = d;
            self.month = (d.year(), d.month());
            self.refresh_overview();
        }
    }

    /// Settings › Support Tomo: opens the Buy Me a Coffee page.
    pub fn open_support(&mut self) {
        if self.support_url.starts_with("https://") {
            platform::open_url(&self.support_url);
        }
    }

    pub fn copy_instruction(&mut self) {
        if self.clipboard.set(AGENT_INSTRUCTION) {
            self.copied_until = Some(Instant::now() + std::time::Duration::from_secs(2));
            self.show_toast("Agent instruction copied");
        } else {
            self.show_toast("Clipboard unavailable");
        }
        self.refresh_settings();
    }

    fn save_settings(&mut self) {
        let _ = self.store.save_settings(&self.settings);
        self.refresh_settings();
    }

    pub fn set_flag(&mut self, v: bool) {
        self.settings.flag_off_format = v;
        self.save_settings();
    }

    pub fn set_count(&mut self, v: bool) {
        self.settings.count_pomodoros = v;
        self.save_settings();
    }

    pub fn set_log(&mut self, v: bool) {
        self.settings.log_sessions = v;
        self.save_settings();
        if v {
            let _ = self.worker.send(Cmd::SyncAll);
        }
    }

    pub fn set_collection(&mut self, id: &str, v: bool) {
        let _ = self.store.set_collection_enabled(id, v);
        if v {
            let _ = self.worker.send(Cmd::SyncAll);
        }
        self.reload();
    }

    pub fn set_timer_defaults(&mut self, w: i32, sh: i32, l: i32, r: i32) {
        let c = |v: i32, lo: u32| u32::try_from(v).unwrap_or(lo).max(lo);
        self.settings.timer.work = c(w, 1);
        self.settings.timer.short = c(sh, 0);
        self.settings.timer.long = c(l, 0);
        self.settings.timer.rounds = c(r, 1);
        self.save_settings();
        if self.last_block.is_none() {
            self.timer.set_durations(self.settings.timer.durations());
        }
        self.load_agenda();
        let now = Utc::now();
        self.refresh_timer(now);
        self.refresh_day(now);
    }

    pub fn sync_now(&mut self, id: &str) {
        let _ = self.worker.send(Cmd::SyncAccount(id.to_owned()));
    }

    pub fn remove_account(&mut self, id: &str) {
        let _ = self.worker.send(Cmd::RemoveAccount(id.to_owned()));
        if let Some(ui) = self.ui() {
            ui.set_expanded_account(s(""));
        }
    }

    pub fn dismiss_notice(&mut self) {
        let _ = self.store.clear_notices();
        self.refresh_settings();
    }

    fn account_sheet(&self, step: i32) -> AddAccountState {
        // iCloud and Nextcloud are on the first page; the rest under "More".
        let presets: Vec<PresetRow> = tomo_sync::presets::PRESETS
            .iter()
            .filter(|p| p.id != "icloud" && p.id != "nextcloud")
            .map(|p| PresetRow {
                id: s(p.id),
                name: s(p.name),
                audience: s(p.audience),
            })
            .collect();
        AddAccountState {
            step,
            google_ready: self.oauth_ready.0,
            microsoft_ready: self.oauth_ready.1,
            presets: model(presets),
            form_title: s("CalDAV server"),
            user_hint: s("Username"),
            password_hint: s("App password"),
            ..Default::default()
        }
    }

    /// A CalDAV service from the picker: fills the form for it.
    pub fn add_account_preset(&mut self, id: &str) {
        let Some(ui) = self.ui() else { return };
        let Some(p) = tomo_sync::presets::preset(id) else {
            return;
        };
        let mut st = self.account_sheet(2);
        st.form_title = s(p.name);
        st.url_fixed = !p.url.is_empty();
        st.server_label = s(format!("Server: {}", p.url.trim_start_matches("https://")));
        st.user_hint = s(p.user_hint);
        st.password_hint = s(p.password_hint);
        st.help = s(p.help);
        ui.set_caldav_url(s(p.url));
        ui.set_add_account(st);
    }

    pub fn add_account_choose(&mut self, step: i32) {
        let Some(ui) = self.ui() else { return };
        let mut st = self.account_sheet(if step == 5 { 5 } else { step.min(3) });
        if step == 2 {
            ui.set_caldav_url(s(""));
        }
        match step {
            3 => {
                st.busy = true;
                let _ = self.worker.send(Cmd::SignIn(ProviderKind::Google));
            }
            4 => {
                st.busy = true;
                let _ = self.worker.send(Cmd::SignIn(ProviderKind::Microsoft));
            }
            _ => {}
        }
        ui.set_add_account(st);
    }

    pub fn connect_caldav(&mut self, url: &str, user: &str, password: &str) {
        let Some(ui) = self.ui() else { return };
        let mut st = ui.get_add_account();
        st.busy = true;
        st.error = s("");
        ui.set_add_account(st);
        let _ = self.worker.send(Cmd::AddCalDav {
            url: url.trim().to_owned(),
            user: user.trim().to_owned(),
            password: password.to_owned(),
        });
    }

    pub fn cancel_sign_in(&mut self) {
        let _ = self.worker.send(Cmd::CancelSignIn);
        if let Some(ui) = self.ui() {
            ui.set_add_account(AddAccountState::default());
        }
    }

    pub fn on_worker(&mut self, e: Event) {
        match e {
            Event::Syncing(ids) => {
                self.syncing = ids;
                self.refresh_settings();
                self.refresh_timer(Utc::now());
            }
            Event::Synced => {
                // Items created in the app got their server id.
                if let Some(id) = &self.current_task
                    && let Ok(Some(new)) = self.store.renamed(id)
                {
                    self.current_task = Some(new);
                }
                self.reload();
                if self.editor.is_some() {
                    self.render_editor();
                }
            }
            Event::AccountAdded(result) => {
                let Some(ui) = self.ui() else { return };
                match result {
                    Ok(_) => {
                        ui.set_add_account(AddAccountState::default());
                        ui.set_caldav_password(s(""));
                        self.show_toast("Account added. Syncing…");
                        self.reload();
                    }
                    Err(msg) => {
                        let mut st = ui.get_add_account();
                        if st.step == 0 {
                            return;
                        }
                        st.busy = false;
                        st.error = s(msg);
                        ui.set_add_account(st);
                    }
                }
            }
        }
    }

    /// Advances the mascot one frame (83 ms timer).
    pub fn mascot_frame(&mut self) {
        let main = self
            .ui()
            .filter(|ui| ui.window().is_visible() && !ui.window().is_minimized());
        let mini = self.mini_shows_mascot();
        if main.is_none() && !mini {
            return;
        }
        let Some(img) = self.player.next_frame() else {
            return;
        };
        if mini && let Some(m) = self.mini.as_ref().and_then(|m| m.upgrade()) {
            m.set_mascot(img.clone());
        }
        if let Some(ui) = main {
            ui.set_mascot(img);
        }
    }
}

/// Decodes a clip off the UI thread, then hands the frames to the player.
fn spawn_decode(ui: slint::Weak<MainWindow>, key: usize, bytes: &'static [u8]) {
    std::thread::spawn(move || {
        let frames = mascot::decode(bytes).unwrap_or_default();
        let _ = ui.upgrade_in_event_loop(move |_| {
            crate::with_app(|app| app.player.loaded(key, frames));
        });
    });
}

// ---- screenshot helpers --------------------------------------------------

impl App {
    /// Selects the first task of the current block (screenshot mode).
    pub(crate) fn demo_pick_task(&mut self) {
        let now = Utc::now();
        if let Some(t) = self
            .agenda
            .current_block(now)
            .and_then(|b| b.first_unfinished())
            .map(|t| t.task.id.clone())
        {
            self.pick_task(&t);
        }
    }

    /// Runs a whole cycle in the past so the long break is on screen.
    pub(crate) fn demo_cycle(&mut self) {
        let now = Utc::now();
        let d = self.timer.durations();
        let span =
            d.work * d.rounds as i32 + d.short * (d.rounds as i32 - 1) + Duration::minutes(1);
        self.timer.restart_cycle(d);
        self.timer.start(now - span);
        for e in self.timer.tick(now) {
            self.on_timer_event(e, now);
        }
        self.refresh_timer(now);
    }

    pub(crate) fn mascot_state(&self) -> tomo_core::MascotState {
        self.timer.mascot()
    }
}

// ---- window chrome (custom title bar) -----------------------------------

#[cfg(not(target_os = "android"))]
impl App {
    fn with_winit(&self, f: impl FnOnce(&slint::winit_030::winit::window::Window)) {
        use slint::winit_030::WinitWindowAccessor;
        if let Some(ui) = self.ui() {
            ui.window().with_winit_window(f);
        }
    }

    /// Hands the move to the compositor. `x`/`y` is the pointer position.
    pub fn start_drag(&mut self, x: f32, y: f32) {
        self.with_winit(|w| {
            let _ = w.drag_window();
        });
        self.release_pointer(x, y);
    }

    /// Once the compositor owns a move or resize, the button release never
    /// reaches Slint, so the pressed TouchArea would keep the pointer grab
    /// and swallow every later click. Send the missing release ourselves,
    /// after the current event has been handled.
    fn release_pointer(&self, x: f32, y: f32) {
        let ui = self.ui.clone();
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            use slint::platform::{PointerEventButton, WindowEvent};
            if let Some(ui) = ui.upgrade() {
                let position = slint::LogicalPosition::new(x, y);
                let w = ui.window();
                w.dispatch_event(WindowEvent::PointerReleased {
                    position,
                    button: PointerEventButton::Left,
                });
                w.dispatch_event(WindowEvent::PointerExited);
            }
        });
    }

    pub fn start_resize(&mut self, dir: i32, x: f32, y: f32) {
        use slint::winit_030::winit::window::ResizeDirection as D;
        let d = match dir {
            0 => D::North,
            1 => D::East,
            2 => D::South,
            3 => D::West,
            4 => D::NorthEast,
            5 => D::SouthEast,
            6 => D::SouthWest,
            _ => D::NorthWest,
        };
        self.with_winit(|w| {
            let _ = w.drag_resize_window(d);
        });
        self.release_pointer(x, y);
    }

    pub fn toggle_maximize(&mut self) {
        if let Some(ui) = self.ui() {
            let m = !ui.window().is_maximized();
            ui.window().set_maximized(m);
            ui.set_is_maximized(m);
        }
    }

    pub fn minimize(&mut self) {
        if let Some(ui) = self.ui() {
            ui.window().set_minimized(true);
        }
    }

    pub fn close(&mut self) {
        let _ = slint::quit_event_loop();
    }
}

/// What to say when a phase ends (desktop notification, Android alarm).
pub(crate) fn alert_text(
    ended: Phase,
    next: Phase,
    next_length: Duration,
    finished: bool,
    task: Option<&str>,
) -> (String, String) {
    let mins = next_length.num_minutes();
    if finished {
        return ("Block finished".into(), "The focus block has ended.".into());
    }
    match (ended, next) {
        (Phase::Focus, Phase::Long) => (
            "Cycle complete".into(),
            format!("Take a real break: {mins} min."),
        ),
        (Phase::Focus, _) => ("Focus done".into(), format!("Short break: {mins} min.")),
        _ => (
            "Break over".into(),
            task.map(|t| format!("Back to “{t}”."))
                .unwrap_or_else(|| "Back to focus.".into()),
        ),
    }
}

/// The provider's letter: G or M, or the service name's initial on CalDAV
/// ("iCloud", "Nextcloud"). Account names are often addresses, so they are
/// not used for Google and Microsoft.
fn badge_letter(a: &Account) -> String {
    match a.kind {
        ProviderKind::CalDav => a
            .name
            .chars()
            .next()
            .unwrap_or('C')
            .to_uppercase()
            .to_string(),
        ProviderKind::Google => "G".into(),
        ProviderKind::Microsoft => "M".into(),
    }
}
