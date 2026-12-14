//! Types shared by the providers.

use chrono::{DateTime, Duration, Utc};
use tomo_store::CollectionKind;

/// A calendar or task list as listed by the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCollection {
    pub remote_id: String,
    pub name: String,
    pub kind: CollectionKind,
    pub color: Option<u32>,
    pub writable: bool,
}

/// Outcome of pushing an event or task edited in the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pushed {
    /// Saved on the server, with its id there and the copy it now holds.
    Saved {
        remote_id: String,
        etag: Option<String>,
        raw: String,
    },
    /// Not on the server any more: deleted by us or by someone else.
    Gone,
}

/// Task notes to send: the counter goes into the `tomo:` line only once
/// there is something to count (Google, Microsoft; AGENTS.md §8).
pub fn notes_with_counts(notes: &str, count: &tomo_core::PomoCount) -> String {
    if count.total() == 0 {
        notes.to_owned()
    } else {
        crate::notes::write_counts(notes, count)
    }
}

/// What one pull changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PullStats {
    pub changed: usize,
    pub deleted: usize,
    /// Tasks whose pomodoro counter was merged from both sides.
    pub conflicts: usize,
    /// Tasks where local counts must still be pushed.
    pub local_ahead: usize,
}

impl std::ops::AddAssign for PullStats {
    fn add_assign(&mut self, o: Self) {
        self.changed += o.changed;
        self.deleted += o.deleted;
        self.conflicts += o.conflicts;
        self.local_ahead += o.local_ahead;
    }
}

/// The time range of events kept locally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
}

impl Window {
    /// One month back, six months ahead.
    pub fn around(now: DateTime<Utc>) -> Self {
        Self {
            from: now - Duration::days(31),
            to: now + Duration::days(183),
        }
    }
}

/// Name of the calendar that receives logged sessions.
pub const FOCUS_LOG: &str = "Focus log";

/// Parses `#RRGGBB` or `#RRGGBBAA` into `0xRRGGBB`.
pub fn parse_color(s: &str) -> Option<u32> {
    let h = s.trim().strip_prefix('#')?;
    let rgb = h.get(..6)?;
    u32::from_str_radix(rgb, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors() {
        assert_eq!(parse_color("#FFC83D"), Some(0xFFC83D));
        assert_eq!(parse_color("#8fa8ffff"), Some(0x8FA8FF));
        assert_eq!(parse_color("red"), None);
    }
}
