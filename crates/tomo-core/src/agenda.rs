//! Agenda model: what the Day and Overview screens show (AGENTS.md §4, §6).

use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc, Weekday};
use tomo_format::{Block, Event, Task, block_names_match};

use crate::pomo::PomoCount;
use crate::settings::{Durations, TimerDefaults};

/// A calendar event as cached locally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRecord {
    /// Stable local id.
    pub id: String,
    pub title: String,
    pub description: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub all_day: bool,
    /// Calendar (collection) name.
    pub collection: String,
    /// `0xRRGGBB` from the provider, if any.
    pub color: Option<u32>,
}

/// A task as cached locally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRecord {
    pub id: String,
    pub title: String,
    pub notes: String,
    pub due: Option<NaiveDate>,
    /// List or collection name, or CalDAV `CATEGORIES` (§6.2).
    pub project: String,
    pub color: Option<u32>,
    pub completed: bool,
    pub pomodoros: PomoCount,
}

/// A task with its parsed `tomo:` data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskView {
    pub task: TaskRecord,
    pub parsed: Task,
}

impl TaskView {
    pub fn new(task: TaskRecord) -> Self {
        let parsed = Task::read(&task.notes);
        Self { task, parsed }
    }

    pub fn est(&self) -> Option<u32> {
        self.parsed.settings.est
    }

    /// Completed pomodoros: the larger of the merged counter and a `done=`
    /// value written by another client.
    pub fn done(&self) -> u32 {
        self.task
            .pomodoros
            .total()
            .max(self.parsed.settings.done.unwrap_or(0))
    }

    /// `2/4`, or `2` when there is no estimate.
    pub fn progress(&self) -> String {
        match self.est() {
            Some(est) => format!("{}/{}", self.done(), est),
            None => self.done().to_string(),
        }
    }

    pub fn is_unfinished(&self) -> bool {
        !self.task.completed && self.est().is_none_or(|e| self.done() < e)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockEntry {
    pub event: EventRecord,
    pub block: Block,
    pub durations: Durations,
    pub tasks: Vec<TaskView>,
}

impl BlockEntry {
    /// The first task that still needs work (§7: offered when a block starts).
    pub fn first_unfinished(&self) -> Option<&TaskView> {
        self.tasks.iter().find(|t| t.is_unfinished())
    }

    /// Project name, falling back to the calendar name.
    pub fn project(&self) -> &str {
        self.block
            .title
            .project
            .as_deref()
            .unwrap_or(&self.event.collection)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Block(Box<BlockEntry>),
    /// No `tomo:` line: the timer is held for its duration.
    Meeting(EventRecord),
}

impl Entry {
    pub fn event(&self) -> &EventRecord {
        match self {
            Entry::Block(b) => &b.event,
            Entry::Meeting(e) => e,
        }
    }

    pub fn contains(&self, t: DateTime<Utc>) -> bool {
        let e = self.event();
        e.start <= t && t < e.end
    }
}

/// One day of the agenda, in time order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgendaDay {
    pub date: NaiveDate,
    pub entries: Vec<Entry>,
    /// Tasks due that day with no matching block (§6.2).
    pub anytime: Vec<TaskView>,
}

/// UTC bounds of a local calendar day.
pub fn day_bounds<Tz: TimeZone>(date: NaiveDate, tz: &Tz) -> (DateTime<Utc>, DateTime<Utc>) {
    let at = |d: NaiveDate| {
        let naive = d.and_hms_opt(0, 0, 0).expect("midnight");
        tz.from_local_datetime(&naive)
            .earliest()
            // Midnight skipped by a DST jump: take the first valid instant.
            .unwrap_or_else(|| tz.from_utc_datetime(&naive))
            .with_timezone(&Utc)
    };
    (at(date), at(date + Duration::days(1)))
}

impl AgendaDay {
    pub fn build<Tz: TimeZone>(
        date: NaiveDate,
        tz: &Tz,
        events: &[EventRecord],
        tasks: &[TaskRecord],
        defaults: &TimerDefaults,
    ) -> Self {
        let (from, to) = day_bounds(date, tz);
        let mut timed: Vec<&EventRecord> = events
            .iter()
            .filter(|e| !e.all_day && e.start < to && e.end > from)
            .collect();
        timed.sort_by(|a, b| (a.start, a.end, &a.id).cmp(&(b.start, b.end, &b.id)));

        let mut entries: Vec<Entry> = timed
            .into_iter()
            .map(|e| match Event::read(&e.title, &e.description) {
                Event::Block(block) => Entry::Block(Box::new(BlockEntry {
                    event: e.clone(),
                    durations: defaults.resolve(&block.settings),
                    block,
                    tasks: Vec::new(),
                })),
                Event::Meeting => Entry::Meeting(e.clone()),
            })
            .collect();

        let mut anytime = Vec::new();
        let mut due: Vec<&TaskRecord> = tasks.iter().filter(|t| t.due == Some(date)).collect();
        due.sort_by(|a, b| (a.completed, &a.title, &a.id).cmp(&(b.completed, &b.title, &b.id)));
        for t in due {
            let view = TaskView::new(t.clone());
            let target = view.parsed.settings.block.as_deref().and_then(|name| {
                entries.iter_mut().find_map(|en| match en {
                    Entry::Block(b) if block_names_match(&b.block.title.name, name) => Some(b),
                    _ => None,
                })
            });
            match target {
                Some(b) => b.tasks.push(view),
                None => anytime.push(view),
            }
        }

        Self {
            date,
            entries,
            anytime,
        }
    }

    pub fn blocks(&self) -> impl Iterator<Item = &BlockEntry> {
        self.entries.iter().filter_map(|e| match e {
            Entry::Block(b) => Some(b.as_ref()),
            Entry::Meeting(_) => None,
        })
    }

    /// The entry running at `now`. A meeting wins over an overlapping block,
    /// because meetings hold the timer.
    pub fn current(&self, now: DateTime<Utc>) -> Option<&Entry> {
        let mut found = self.entries.iter().filter(|e| e.contains(now));
        let first = found.next()?;
        if matches!(first, Entry::Meeting(_)) {
            return Some(first);
        }
        Some(
            found
                .find(|e| matches!(e, Entry::Meeting(_)))
                .unwrap_or(first),
        )
    }

    /// The block running at `now`. Blocks may overlap: the one that started
    /// last wins (entries are sorted by start).
    pub fn current_block(&self, now: DateTime<Utc>) -> Option<&BlockEntry> {
        self.blocks()
            .filter(|b| b.event.start <= now && now < b.event.end)
            .last()
    }

    /// Meetings running at `now` (shown while a pomodoro runs through them).
    pub fn meetings_at(&self, now: DateTime<Utc>) -> impl Iterator<Item = &EventRecord> {
        self.entries.iter().filter_map(move |e| match e {
            Entry::Meeting(m) if m.start <= now && now < m.end => Some(m),
            _ => None,
        })
    }

    pub fn all_tasks(&self) -> impl Iterator<Item = &TaskView> {
        self.blocks()
            .flat_map(|b| b.tasks.iter())
            .chain(self.anytime.iter())
    }

    /// `2 blocks · 3 tasks · 7 pomodoros`; the pomodoro count is the sum of
    /// estimates.
    pub fn summary(&self) -> String {
        let blocks = self.blocks().count();
        let tasks = self.all_tasks().count();
        let pomos: u32 = self.all_tasks().filter_map(TaskView::est).sum();
        format!(
            "{} \u{B7} {} \u{B7} {}",
            plural(blocks, "block"),
            plural(tasks, "task"),
            plural(pomos as usize, "pomodoro")
        )
    }
}

pub fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// Marks on one cell of the month grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayMarks {
    pub date: NaiveDate,
    /// Whether the date belongs to the displayed month.
    pub in_month: bool,
    /// Dot: the day has focus blocks.
    pub blocks: bool,
    /// Grey dot: the day has meetings (timed events without a `tomo:` line).
    pub meetings: bool,
    /// Ring: the day has tasks due.
    pub tasks_due: bool,
}

/// The Overview month grid: whole weeks starting on Sunday.
pub fn month_grid<Tz: TimeZone>(
    year: i32,
    month: u32,
    tz: &Tz,
    events: &[EventRecord],
    tasks: &[TaskRecord],
) -> Vec<DayMarks> {
    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("valid month");
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    }
    .expect("valid month");
    let lead = first.weekday().num_days_from_sunday();
    let start = first - Duration::days(i64::from(lead));
    let days = (next - start).num_days();
    let cells = (days + 6) / 7 * 7;
    // Timed events, each read once: (event, is a focus block).
    let kinds: Vec<(&EventRecord, bool)> = events
        .iter()
        .filter(|e| !e.all_day)
        .map(|e| {
            let block = matches!(Event::read(&e.title, &e.description), Event::Block(_));
            (e, block)
        })
        .collect();

    (0..cells)
        .map(|i| {
            let date = start + Duration::days(i);
            let (from, to) = day_bounds(date, tz);
            DayMarks {
                date,
                in_month: date.month() == month,
                blocks: kinds
                    .iter()
                    .any(|(e, block)| *block && e.start < to && e.end > from),
                meetings: kinds
                    .iter()
                    .any(|(e, block)| !*block && e.start < to && e.end > from),
                tasks_due: tasks.iter().any(|t| t.due == Some(date)),
            }
        })
        .collect()
}

/// Open tasks due after `date`, soonest first ("Coming up after …").
pub fn coming_up(after: NaiveDate, tasks: &[TaskRecord], limit: usize) -> Vec<TaskView> {
    let mut list: Vec<&TaskRecord> = tasks
        .iter()
        .filter(|t| !t.completed && t.due.is_some_and(|d| d > after))
        .collect();
    list.sort_by(|a, b| (a.due, &a.title).cmp(&(b.due, &b.title)));
    list.into_iter()
        .take(limit)
        .map(|t| TaskView::new(t.clone()))
        .collect()
}

/// Week starts on Sunday in the grid header (`S M T W T F S`).
pub const WEEK_START: Weekday = Weekday::Sun;

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn tz() -> FixedOffset {
        FixedOffset::east_opt(3600).unwrap()
    }

    fn at(h: u32, m: u32) -> DateTime<Utc> {
        tz().with_ymd_and_hms(2026, 12, 13, h, m, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn date() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 13).unwrap()
    }

    fn ev(id: &str, title: &str, desc: &str, s: (u32, u32), e: (u32, u32)) -> EventRecord {
        EventRecord {
            id: id.into(),
            title: title.into(),
            description: desc.into(),
            start: at(s.0, s.1),
            end: at(e.0, e.1),
            all_day: false,
            collection: "Work".into(),
            color: None,
        }
    }

    fn task(id: &str, title: &str, notes: &str, due: Option<NaiveDate>) -> TaskRecord {
        TaskRecord {
            id: id.into(),
            title: title.into(),
            notes: notes.into(),
            due,
            project: "Work".into(),
            color: None,
            completed: false,
            pomodoros: PomoCount::default(),
        }
    }

    fn sample() -> AgendaDay {
        let events = vec![
            ev("3", "Thesis · Writing", "tomo:", (14, 0), (16, 0)),
            ev(
                "1",
                "Work · Deep work",
                "tomo: work=50 short=10",
                (9, 0),
                (11, 30),
            ),
            ev("2", "Standup", "", (11, 30), (11, 45)),
        ];
        let tasks = vec![
            task(
                "a",
                "Write the sync engine",
                "tomo: est=4 block=\"deep work\"",
                Some(date()),
            ),
            task("b", "Call the landlord", "tomo: est=1", Some(date())),
            task(
                "c",
                "Read RFC 6578 notes",
                "tomo: est=2 block=Writing",
                Some(date()),
            ),
            task("d", "Tomorrow", "", Some(date() + Duration::days(1))),
            task("e", "Orphan", "tomo: block=Nope", Some(date())),
        ];
        AgendaDay::build(date(), &tz(), &events, &tasks, &TimerDefaults::default())
    }

    #[test]
    fn builds_day_in_time_order() {
        let day = sample();
        let titles: Vec<_> = day
            .entries
            .iter()
            .map(|e| e.event().title.as_str())
            .collect();
        assert_eq!(titles, ["Work · Deep work", "Standup", "Thesis · Writing"]);
        assert!(matches!(day.entries[1], Entry::Meeting(_)));
        let Entry::Block(b) = &day.entries[0] else {
            panic!()
        };
        assert_eq!(b.durations.summary(), "50 / 10 · ×4");
        assert_eq!(b.tasks.len(), 1);
        assert_eq!(b.tasks[0].progress(), "0/4");
        let anytime: Vec<_> = day.anytime.iter().map(|t| t.task.title.as_str()).collect();
        assert_eq!(anytime, ["Call the landlord", "Orphan"]);
        assert_eq!(day.summary(), "2 blocks · 4 tasks · 7 pomodoros");
    }

    #[test]
    fn current_entry() {
        let day = sample();
        assert_eq!(day.current(at(10, 0)).unwrap().event().id, "1");
        assert_eq!(day.current(at(11, 30)).unwrap().event().id, "2");
        assert!(day.current(at(12, 0)).is_none());
        let b = day.current_block(at(9, 5)).unwrap();
        assert_eq!(b.first_unfinished().unwrap().task.id, "a");
    }

    #[test]
    fn meeting_wins_over_overlapping_block() {
        let events = vec![
            ev("1", "Work · Deep work", "tomo:", (9, 0), (12, 0)),
            ev("2", "Call", "", (10, 0), (10, 30)),
        ];
        let day = AgendaDay::build(date(), &tz(), &events, &[], &TimerDefaults::default());
        assert_eq!(day.current(at(10, 10)).unwrap().event().id, "2");
    }

    #[test]
    fn overlapping_blocks_latest_start_wins() {
        let events = vec![
            ev("1", "Work · Deep work", "tomo:", (9, 0), (12, 0)),
            ev("2", "Thesis · Reading", "tomo: work=45", (10, 0), (11, 0)),
            ev("3", "Call", "", (10, 15), (10, 30)),
        ];
        let day = AgendaDay::build(date(), &tz(), &events, &[], &TimerDefaults::default());
        assert_eq!(day.current_block(at(9, 30)).unwrap().event.id, "1");
        assert_eq!(day.current_block(at(10, 20)).unwrap().event.id, "2");
        assert_eq!(day.current_block(at(11, 30)).unwrap().event.id, "1");
        assert_eq!(day.meetings_at(at(10, 20)).count(), 1);
        assert_eq!(day.meetings_at(at(10, 40)).count(), 0);
    }

    #[test]
    fn all_day_events_are_not_meetings() {
        let mut e = ev("1", "Holiday", "", (0, 0), (0, 0));
        e.all_day = true;
        e.end = e.start + Duration::days(1);
        let day = AgendaDay::build(date(), &tz(), &[e], &[], &TimerDefaults::default());
        assert!(day.entries.is_empty());
    }

    #[test]
    fn done_and_unfinished() {
        let mut t = task("a", "X", "tomo: est=2 done=1", Some(date()));
        t.pomodoros.increment("me");
        t.pomodoros.increment("me");
        let v = TaskView::new(t);
        assert_eq!(v.progress(), "2/2");
        assert!(!v.is_unfinished());
    }

    #[test]
    fn grid_for_december_2026() {
        let events = vec![
            ev("1", "Work · Deep work", "tomo:", (9, 0), (10, 0)),
            ev("2", "Standup", "", (11, 0), (11, 15)),
        ];
        let tasks = vec![task("a", "X", "", Some(date() + Duration::days(2)))];
        let g = month_grid(2026, 12, &tz(), &events, &tasks);
        assert_eq!(g.len(), 35);
        assert_eq!(g[0].date, NaiveDate::from_ymd_opt(2026, 11, 29).unwrap());
        assert!(!g[0].in_month);
        let d13 = g.iter().find(|c| c.date == date()).unwrap();
        assert!(d13.blocks && d13.meetings && !d13.tasks_due);
        let d15 = g
            .iter()
            .find(|c| c.date == date() + Duration::days(2))
            .unwrap();
        assert!(d15.tasks_due && !d15.blocks && !d15.meetings);
    }

    #[test]
    fn coming_up_sorted() {
        let mut done = task("z", "Done", "", Some(date() + Duration::days(1)));
        done.completed = true;
        let tasks = vec![
            task("b", "Later", "", Some(date() + Duration::days(5))),
            task("a", "Soon", "", Some(date() + Duration::days(1))),
            task("c", "Today", "", Some(date())),
            done,
        ];
        let up: Vec<_> = coming_up(date(), &tasks, 10)
            .into_iter()
            .map(|t| t.task.title)
            .collect();
        assert_eq!(up, ["Soon", "Later"]);
    }
}
