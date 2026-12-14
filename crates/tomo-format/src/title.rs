//! Focus-block titles: `<Project> · <Block name>` (AGENTS.md §6.1).

use std::fmt;

/// Canonical separator between project and block name (U+00B7 with spaces).
pub const SEPARATOR: &str = " \u{B7} ";

/// A block title split into project and block name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockTitle {
    /// `None` when the title has no separator.
    pub project: Option<String>,
    pub name: String,
}

impl BlockTitle {
    /// Splits a title. The middle dot `·` is accepted with any surrounding
    /// whitespace; the ASCII alternative `-` needs a space on both sides so
    /// hyphenated words are not split. The first separator wins, with `·`
    /// preferred over ` - `.
    pub fn parse(title: &str) -> Self {
        let title = title.trim();
        let split = title
            .split_once('\u{B7}')
            .or_else(|| title.split_once(" - "));
        if let Some((project, name)) = split {
            let (project, name) = (project.trim(), name.trim());
            if !name.is_empty() {
                return Self {
                    project: (!project.is_empty()).then(|| project.to_owned()),
                    name: name.to_owned(),
                };
            }
        }
        Self {
            project: None,
            name: title.to_owned(),
        }
    }
}

impl fmt::Display for BlockTitle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.project {
            Some(p) => write!(f, "{p}{SEPARATOR}{}", self.name),
            None => f.write_str(&self.name),
        }
    }
}

/// Whether a task's `block` value refers to a block name. Comparison is
/// case-insensitive and ignores surrounding whitespace (AGENTS.md §6.2).
pub fn block_names_match(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(project: Option<&str>, name: &str) -> BlockTitle {
        BlockTitle {
            project: project.map(str::to_owned),
            name: name.to_owned(),
        }
    }

    #[test]
    fn separators() {
        assert_eq!(
            BlockTitle::parse("Work · Deep work"),
            t(Some("Work"), "Deep work")
        );
        assert_eq!(
            BlockTitle::parse("Work·Deep work"),
            t(Some("Work"), "Deep work")
        );
        assert_eq!(
            BlockTitle::parse("Thesis - Chapter 2"),
            t(Some("Thesis"), "Chapter 2")
        );
        assert_eq!(BlockTitle::parse("Re-read notes"), t(None, "Re-read notes"));
        assert_eq!(BlockTitle::parse("Deep work"), t(None, "Deep work"));
    }

    #[test]
    fn middle_dot_preferred() {
        assert_eq!(
            BlockTitle::parse("Q4 - Work · Deep work"),
            t(Some("Q4 - Work"), "Deep work")
        );
    }

    #[test]
    fn degenerate() {
        assert_eq!(BlockTitle::parse(" · Deep work"), t(None, "Deep work"));
        assert_eq!(BlockTitle::parse("Work · "), t(None, "Work ·"));
    }

    #[test]
    fn display() {
        assert_eq!(t(Some("Work"), "Deep work").to_string(), "Work · Deep work");
        assert_eq!(t(None, "Deep work").to_string(), "Deep work");
    }

    #[test]
    fn name_matching() {
        assert!(block_names_match("Deep work", " deep WORK "));
        assert!(block_names_match("Écriture", "écriture"));
        assert!(!block_names_match("Deep work", "Deep-work"));
    }
}
