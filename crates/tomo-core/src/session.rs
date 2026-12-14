//! Completed focus sessions, logged to the "Focus log" calendar (AGENTS.md §8).

use chrono::{DateTime, Utc};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusSession {
    /// Stable id, also used as the iCalendar `UID` of the log event.
    pub id: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    /// Task worked on, if any.
    pub task_id: Option<String>,
    pub task_title: Option<String>,
    /// Block title (`Project · Block name`), if the session ran in a block.
    pub block_title: Option<String>,
}

impl FocusSession {
    /// Title of the log event: the task, else the block, else "Focus".
    pub fn title(&self) -> String {
        self.task_title
            .as_deref()
            .or(self.block_title.as_deref())
            .unwrap_or("Focus")
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_fallbacks() {
        let t = DateTime::from_timestamp(0, 0).unwrap();
        let mut s = FocusSession {
            id: "1".into(),
            start: t,
            end: t,
            task_id: None,
            task_title: None,
            block_title: Some("Work · Deep work".into()),
        };
        assert_eq!(s.title(), "Work · Deep work");
        s.task_title = Some("Write the sync engine".into());
        assert_eq!(s.title(), "Write the sync engine");
        s.block_title = None;
        s.task_title = None;
        assert_eq!(s.title(), "Focus");
    }
}
