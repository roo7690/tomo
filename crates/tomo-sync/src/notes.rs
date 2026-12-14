//! Pomodoro counts stored in a task's `tomo:` line, for providers without
//! custom properties (Google Tasks, Microsoft To Do; AGENTS.md §8).
//!
//! `done=<n>` holds the total. `done_dev=<device>:<n>,…` holds the
//! per-device breakdown used to merge without losing counts.

use tomo_core::PomoCount;
use tomo_format::{description, item::keys};

pub const DONE_DEVICES: &str = "done_dev";

pub fn read_counts(notes: &str) -> PomoCount {
    let Some(p) = description::read(notes) else {
        return PomoCount::default();
    };
    PomoCount::decode(
        p.line.get(DONE_DEVICES),
        p.line.get(keys::DONE).and_then(|v| v.parse().ok()),
    )
}

/// Returns `notes` with the counter written into the `tomo:` line; every
/// other key and line is preserved.
pub fn write_counts(notes: &str, count: &PomoCount) -> String {
    let mut line = description::read(notes).map(|p| p.line).unwrap_or_default();
    // Values are digits, ':' and ',' plus device ids (hex): always valid.
    let _ = line.set(keys::DONE, &count.total().to_string());
    let _ = line.set(DONE_DEVICES, &count.encode());
    description::write(notes, &line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let notes = "tomo: est=2 block=\"Deep work\"\nDraft first";
        assert_eq!(read_counts(notes).total(), 0);
        let mut c = PomoCount::default();
        c.increment("ab12");
        let out = write_counts(notes, &c);
        assert_eq!(
            out,
            "tomo: est=2 block=\"Deep work\" done=1 done_dev=ab12:1\nDraft first"
        );
        assert_eq!(read_counts(&out), c);
    }

    #[test]
    fn plain_notes() {
        let mut c = PomoCount::default();
        c.increment("d");
        assert_eq!(
            write_counts("Buy oat milk", &c),
            "tomo: done=1 done_dev=d:1\nBuy oat milk"
        );
        assert_eq!(write_counts("", &c), "tomo: done=1 done_dev=d:1");
    }

    #[test]
    fn total_without_breakdown() {
        assert_eq!(read_counts("tomo: done=3").total(), 3);
    }
}
