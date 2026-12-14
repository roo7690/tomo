//! Domain model: blocks, tasks, sessions, timer state machine, agenda day.
//!
//! Pure: no network or file I/O (AGENTS.md §3).

pub mod agenda;
pub mod glance;
pub mod pomo;
pub mod session;
pub mod settings;
pub mod timer;

pub use agenda::{AgendaDay, BlockEntry, DayMarks, Entry, EventRecord, TaskRecord, TaskView};
pub use glance::{Glance, GlanceAlarm, GlanceItem, GlanceKind};
pub use pomo::PomoCount;
pub use session::FocusSession;
pub use settings::{Durations, TimerDefaults};
pub use timer::{Dot, MascotState, Phase, PhaseEnd, TimerEvent, TimerMachine};
