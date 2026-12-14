//! Typed reading of events (focus blocks or meetings) and tasks
//! (AGENTS.md §6.1, §6.2).

use crate::description;
use crate::line::{FormatError, Issue, TomoLine};
use crate::title::BlockTitle;

/// Known keys. Unknown keys are kept and round-tripped untouched.
pub mod keys {
    pub const WORK: &str = "work";
    pub const SHORT: &str = "short";
    pub const LONG: &str = "long";
    pub const ROUNDS: &str = "rounds";
    pub const EST: &str = "est";
    pub const BLOCK: &str = "block";
    /// Pomodoro count written back on Google and Microsoft tasks (§8).
    pub const DONE: &str = "done";
}

/// Timer settings of a focus block. `None` falls back to the user's defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlockSettings {
    /// Focus length in minutes (at least 1).
    pub work: Option<u32>,
    /// Short break in minutes.
    pub short: Option<u32>,
    /// Long break in minutes.
    pub long: Option<u32>,
    /// Focus sessions per cycle (at least 1).
    pub rounds: Option<u32>,
}

impl BlockSettings {
    pub fn read(line: &TomoLine, issues: &mut Vec<Issue>) -> Self {
        Self {
            work: number(line, keys::WORK, 1, issues),
            short: number(line, keys::SHORT, 0, issues),
            long: number(line, keys::LONG, 0, issues),
            rounds: number(line, keys::ROUNDS, 1, issues),
        }
    }

    /// Writes the `Some` fields into `line`. `None` fields are left as they
    /// are, so no existing data is removed.
    pub fn write(&self, line: &mut TomoLine) -> Result<(), FormatError> {
        let fields = [
            (keys::WORK, self.work),
            (keys::SHORT, self.short),
            (keys::LONG, self.long),
            (keys::ROUNDS, self.rounds),
        ];
        for (key, value) in fields {
            if let Some(v) = value {
                line.set(key, &v.to_string())?;
            }
        }
        Ok(())
    }
}

/// Planning data of a task.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskSettings {
    /// Estimated pomodoros.
    pub est: Option<u32>,
    /// Name of the block it belongs to; `None` means "Anytime today".
    pub block: Option<String>,
    /// Completed pomodoros (Google and Microsoft write-back).
    pub done: Option<u32>,
}

impl TaskSettings {
    pub fn read(line: &TomoLine, issues: &mut Vec<Issue>) -> Self {
        Self {
            est: number(line, keys::EST, 0, issues),
            block: line
                .get(keys::BLOCK)
                .map(str::trim)
                .filter(|b| !b.is_empty())
                .map(str::to_owned),
            done: number(line, keys::DONE, 0, issues),
        }
    }

    /// Writes the `Some` fields into `line`; `None` fields are left as they are.
    pub fn write(&self, line: &mut TomoLine) -> Result<(), FormatError> {
        if let Some(v) = self.est {
            line.set(keys::EST, &v.to_string())?;
        }
        if let Some(b) = &self.block {
            line.set(keys::BLOCK, b)?;
        }
        if let Some(v) = self.done {
            line.set(keys::DONE, &v.to_string())?;
        }
        Ok(())
    }
}

fn number(line: &TomoLine, key: &str, min: u32, issues: &mut Vec<Issue>) -> Option<u32> {
    let raw = line.get(key)?;
    match raw.parse::<u32>() {
        Ok(n) if n >= min => Some(n),
        _ => {
            issues.push(Issue::InvalidValue {
                key: key.to_owned(),
                value: raw.to_owned(),
            });
            None
        }
    }
}

/// A focus block read from a calendar event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub title: BlockTitle,
    pub settings: BlockSettings,
    /// The full line, including unknown keys, for write-back.
    pub line: TomoLine,
    pub issues: Vec<Issue>,
}

impl Block {
    pub fn is_off_format(&self) -> bool {
        !self.issues.is_empty()
    }
}

/// What a calendar event is to Tomo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Block(Block),
    /// No `tomo:` line: the timer pauses for the event's duration.
    Meeting,
}

impl Event {
    pub fn read(title: &str, description: &str) -> Self {
        let Some(parsed) = description::read(description) else {
            return Event::Meeting;
        };
        let mut issues = parsed.issues;
        let title = BlockTitle::parse(title);
        if title.project.is_none() {
            issues.push(Issue::MissingProject);
        }
        let settings = BlockSettings::read(&parsed.line, &mut issues);
        Event::Block(Block {
            title,
            settings,
            line: parsed.line,
            issues,
        })
    }
}

/// A task read from its notes or `DESCRIPTION`. The title, due date and
/// project come from the provider's own fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Task {
    pub settings: TaskSettings,
    /// `None` when the notes have no `tomo:` line.
    pub line: Option<TomoLine>,
    pub issues: Vec<Issue>,
}

impl Task {
    pub fn read(notes: &str) -> Self {
        let Some(parsed) = description::read(notes) else {
            return Self::default();
        };
        let mut issues = parsed.issues;
        let settings = TaskSettings::read(&parsed.line, &mut issues);
        Self {
            settings,
            line: Some(parsed.line),
            issues,
        }
    }

    pub fn is_off_format(&self) -> bool {
        !self.issues.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meeting_without_tomo_line() {
        assert_eq!(Event::read("Team sync", "Room 4"), Event::Meeting);
        assert_eq!(Event::read("Work · Deep work", ""), Event::Meeting);
    }

    #[test]
    fn block_with_partial_settings() {
        let Event::Block(b) = Event::read("Work · Deep work", "tomo: work=50") else {
            panic!("expected block");
        };
        assert_eq!(b.settings.work, Some(50));
        assert_eq!(b.settings.short, None);
        assert!(!b.is_off_format());
    }

    #[test]
    fn block_flags() {
        let Event::Block(b) = Event::read("Deep work", "tomo: work=0 rounds=x long=15") else {
            panic!("expected block");
        };
        assert_eq!(b.settings.long, Some(15));
        assert_eq!(b.settings.work, None);
        assert_eq!(b.settings.rounds, None);
        assert!(b.issues.contains(&Issue::MissingProject));
        assert_eq!(b.issues.len(), 3);
    }

    #[test]
    fn task_without_line_is_anytime() {
        let t = Task::read("Buy milk");
        assert_eq!(t.settings, TaskSettings::default());
        assert!(t.line.is_none());
        assert!(!t.is_off_format());
    }

    #[test]
    fn task_done_write_back() {
        let notes = "tomo: est=2 block=\"Deep work\"\nDraft first";
        let mut t = Task::read(notes);
        t.settings.done = Some(1);
        let mut line = t.line.unwrap();
        t.settings.write(&mut line).unwrap();
        assert_eq!(
            description::write(notes, &line),
            "tomo: est=2 block=\"Deep work\" done=1\nDraft first"
        );
    }

    #[test]
    fn block_settings_write() {
        let mut line = TomoLine::new();
        BlockSettings {
            work: Some(50),
            rounds: Some(4),
            ..Default::default()
        }
        .write(&mut line)
        .unwrap();
        assert_eq!(line.to_string(), "tomo: work=50 rounds=4");
    }
}
