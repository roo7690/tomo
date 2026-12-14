//! Timer defaults and the durations resolved for a block.

use chrono::Duration;
use tomo_format::BlockSettings;

/// The user's timer defaults (Settings › Timer defaults), in minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerDefaults {
    pub work: u32,
    pub short: u32,
    pub long: u32,
    pub rounds: u32,
}

impl Default for TimerDefaults {
    fn default() -> Self {
        Self {
            work: 25,
            short: 5,
            long: 15,
            rounds: 4,
        }
    }
}

impl TimerDefaults {
    /// `25 / 5 / 15 · ×4`, as shown in Settings.
    pub fn summary(&self) -> String {
        format!(
            "{} / {} / {} · \u{D7}{}",
            self.work, self.short, self.long, self.rounds
        )
    }

    /// Resolves a block's `tomo:` settings; missing keys use the defaults.
    pub fn resolve(&self, block: &BlockSettings) -> Durations {
        let m = |v: Option<u32>, d: u32| Duration::minutes(i64::from(v.unwrap_or(d)));
        Durations {
            work: m(block.work, self.work.max(1)),
            short: m(block.short, self.short),
            long: m(block.long, self.long),
            rounds: block.rounds.unwrap_or(self.rounds).max(1),
        }
    }

    pub fn durations(&self) -> Durations {
        self.resolve(&BlockSettings::default())
    }
}

/// Concrete phase lengths used by the timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Durations {
    pub work: Duration,
    pub short: Duration,
    pub long: Duration,
    pub rounds: u32,
}

impl Default for Durations {
    fn default() -> Self {
        TimerDefaults::default().durations()
    }
}

impl Durations {
    /// `50 / 10 · ×4`, as shown on a block in the agenda.
    pub fn summary(&self) -> String {
        format!(
            "{} / {} \u{B7} \u{D7}{}",
            self.work.num_minutes(),
            self.short.num_minutes(),
            self.rounds
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_falls_back_per_key() {
        let d = TimerDefaults::default().resolve(&BlockSettings {
            work: Some(50),
            rounds: Some(2),
            ..Default::default()
        });
        assert_eq!(d.work, Duration::minutes(50));
        assert_eq!(d.short, Duration::minutes(5));
        assert_eq!(d.long, Duration::minutes(15));
        assert_eq!(d.rounds, 2);
        assert_eq!(d.summary(), "50 / 5 · ×2");
    }

    #[test]
    fn summary() {
        assert_eq!(TimerDefaults::default().summary(), "25 / 5 / 15 · ×4");
    }
}
