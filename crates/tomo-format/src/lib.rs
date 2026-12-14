//! Parser and serializer for the Tomo agenda format v1 (AGENTS.md §6).
//!
//! - [`line`]: the `tomo:` line grammar (§6.3).
//! - [`title`]: `Project · Block name` titles (§6.1).
//! - [`description`]: finding and rewriting the line in a description.
//! - [`item`]: typed events (blocks or meetings) and tasks (§6.1, §6.2).
//!
//! Parsing is lenient and never drops data; serialization is exact.

pub mod description;
pub mod item;
pub mod line;
pub mod title;

pub use item::{Block, BlockSettings, Event, Task, TaskSettings};
pub use line::{FormatError, Issue, Pair, Parsed, Token, TomoLine, parse_line};
pub use title::{BlockTitle, block_names_match};

/// Text placed on the clipboard by the Copy button in Settings (§6.4).
/// The UI and the tests both use this constant.
pub const AGENT_INSTRUCTION: &str = "\
You manage my agenda for the Tomo app.
Follow this format exactly.

EVENTS = focus blocks
- Title: \"Project · Block name\"
- Description, first line:
  tomo: work=50 short=10 long=20 rounds=4
- No tomo line = meeting (timer pauses).
- Never overlap two blocks.

TASKS = to-dos
- Title starts with a verb (\"Write…\").
- Due date = the day it must be done.
- List or category = the project.
- Notes, first line:
  tomo: est=2 block=\"Deep work\"
- est = pomodoros; no block = anytime.";
