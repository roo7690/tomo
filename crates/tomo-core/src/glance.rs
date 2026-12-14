//! A compact, read-only summary of the timer and today's agenda. The desktop
//! mini window, the tray icon and home-screen widgets all draw from it, so
//! they agree with the main window.

use chrono::{DateTime, Utc};

use crate::agenda::{AgendaDay, Entry};
use crate::timer::Phase;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlanceKind {
    Block,
    Meeting,
    Task,
}

impl GlanceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            GlanceKind::Block => "block",
            GlanceKind::Meeting => "meeting",
            GlanceKind::Task => "task",
        }
    }
}

/// One line of the agenda viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlanceItem {
    pub kind: GlanceKind,
    pub title: String,
    /// Events only; tasks have no time.
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
    /// `0xRRGGBB` of the calendar or list, if the provider gives one.
    pub color: Option<u32>,
    /// Project name: picks a palette colour when there is no `color`.
    pub project: String,
    /// Running at the moment the glance was taken.
    pub now: bool,
    /// Blocks: task count. Tasks: pomodoro progress (`1/3`).
    pub detail: String,
}

/// A notification to show at a phase end (Android alarms).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlanceAlarm {
    pub at: DateTime<Utc>,
    /// The phase that starts then (the widget shows it once `at` passed).
    pub next: Phase,
    pub title: String,
    pub body: String,
}

/// Timer plus agenda, as of one instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glance {
    pub phase: Phase,
    pub running: bool,
    /// Paused by a meeting (§7).
    pub held: bool,
    /// When the phase ends, while running. Widgets count down to it on
    /// their own, without the app.
    pub ends_at: Option<DateTime<Utc>>,
    /// `MM:SS` left, as shown in the app.
    pub time: String,
    pub task: Option<String>,
    /// The block or meeting now, or the next block.
    pub context: String,
    pub items: Vec<GlanceItem>,
    /// Coming phase ends while running, so the phone can ring without the
    /// app.
    pub alarms: Vec<GlanceAlarm>,
}

/// Today's agenda still ahead of `now`: events that have not ended, in time
/// order, then unfinished tasks with no block. At most `limit` items.
pub fn agenda_items(day: &AgendaDay, now: DateTime<Utc>, limit: usize) -> Vec<GlanceItem> {
    let events = day
        .entries
        .iter()
        .filter(|e| e.event().end > now && !e.event().all_day)
        .map(|e| {
            let ev = e.event();
            let (kind, title, detail, project) = match e {
                Entry::Block(b) => {
                    let open = b.tasks.iter().filter(|t| t.is_unfinished()).count();
                    let detail = match open {
                        0 => String::new(),
                        1 => "1 task".into(),
                        n => format!("{n} tasks"),
                    };
                    let project = b.project().to_owned();
                    (
                        GlanceKind::Block,
                        b.block.title.name.clone(),
                        detail,
                        project,
                    )
                }
                Entry::Meeting(m) => (
                    GlanceKind::Meeting,
                    m.title.clone(),
                    String::new(),
                    m.collection.clone(),
                ),
            };
            GlanceItem {
                kind,
                title,
                start: Some(ev.start),
                end: Some(ev.end),
                color: ev.color,
                project,
                now: e.contains(now),
                detail,
            }
        });
    let tasks = day
        .anytime
        .iter()
        .filter(|t| t.is_unfinished())
        .map(|t| GlanceItem {
            kind: GlanceKind::Task,
            title: t.task.title.clone(),
            start: None,
            end: None,
            color: t.task.color,
            project: t.task.project.clone(),
            now: false,
            detail: t.progress(),
        });
    events.chain(tasks).take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agenda::{EventRecord, TaskRecord};
    use crate::pomo::PomoCount;
    use crate::settings::TimerDefaults;
    use chrono::{NaiveDate, TimeZone};

    fn ev(id: &str, title: &str, desc: &str, h: (u32, u32)) -> EventRecord {
        EventRecord {
            id: id.into(),
            title: title.into(),
            description: desc.into(),
            start: Utc.with_ymd_and_hms(2026, 12, 14, h.0, 0, 0).unwrap(),
            end: Utc.with_ymd_and_hms(2026, 12, 14, h.1, 0, 0).unwrap(),
            all_day: false,
            collection: "Work".into(),
            color: Some(0xFFC83D),
        }
    }

    fn task(id: &str, title: &str, notes: &str) -> TaskRecord {
        TaskRecord {
            id: id.into(),
            title: title.into(),
            notes: notes.into(),
            due: Some(NaiveDate::from_ymd_opt(2026, 12, 14).unwrap()),
            project: "Work".into(),
            color: None,
            completed: false,
            pomodoros: PomoCount::default(),
        }
    }

    fn day() -> AgendaDay {
        AgendaDay::build(
            NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(),
            &Utc,
            &[
                ev("a", "Work · Early", "tomo: work=25", (7, 8)),
                ev("b", "Work · Deep work", "tomo: work=50", (9, 11)),
                ev("c", "Standup", "", (10, 11)),
                ev("d", "Work · Review", "tomo:", (14, 15)),
            ],
            &[
                task("t1", "Write intro", "tomo: est=2 block=\"Deep work\""),
                task("t2", "Call bank", "tomo: est=1"),
            ],
            &TimerDefaults::default(),
        )
    }

    #[test]
    fn upcoming_events_then_open_tasks() {
        let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 30, 0).unwrap();
        let items = agenda_items(&day(), now, 10);
        let titles: Vec<&str> = items.iter().map(|i| i.title.as_str()).collect();
        // The 07:00 block has ended; the task with a block shows inside it.
        assert_eq!(titles, ["Deep work", "Standup", "Review", "Call bank"]);
        assert_eq!(items[0].kind, GlanceKind::Block);
        assert_eq!(items[0].detail, "1 task");
        assert!(items[0].now && items[1].now && !items[2].now);
        assert_eq!(items[1].kind, GlanceKind::Meeting);
        assert_eq!(items[3].kind, GlanceKind::Task);
        assert_eq!(items[3].detail, "0/1");
        assert_eq!(items[3].start, None);
    }

    #[test]
    fn limit_keeps_the_nearest() {
        let now = Utc.with_ymd_and_hms(2026, 12, 14, 6, 0, 0).unwrap();
        let items = agenda_items(&day(), now, 2);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Early");
        assert!(!items[0].now);
    }
}
