//! Locating and rewriting the `tomo:` line inside an event description or
//! task notes. Only that line is ever rewritten; every other byte of the
//! description, including line endings, is preserved.

use std::ops::Range;

use crate::line::{Issue, Parsed, TomoLine, parse_line};

/// A `tomo:` line found in a description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Byte range of the line's content, without its line ending.
    pub span: Range<usize>,
    pub parsed: Parsed,
    /// True when it is the first non-blank line, as the format requires.
    pub first: bool,
}

/// Finds the `tomo:` line. Leading blank lines are skipped. A `tomo:` line
/// further down is still used, but [`read`] flags it as [`Issue::NotFirstLine`].
pub fn find(desc: &str) -> Option<Found> {
    let mut offset = 0;
    let mut first = true;
    for raw in desc.split_inclusive('\n') {
        let content = raw.strip_suffix('\n').unwrap_or(raw);
        let content = content.strip_suffix('\r').unwrap_or(content);
        let span = offset..offset + content.len();
        offset += raw.len();
        if content.trim().is_empty() {
            continue;
        }
        if let Some(parsed) = parse_line(content) {
            return Some(Found {
                span,
                parsed,
                first,
            });
        }
        first = false;
    }
    None
}

/// Parses the `tomo:` line of a description, if any, with all issues.
pub fn read(desc: &str) -> Option<Parsed> {
    let found = find(desc)?;
    let mut parsed = found.parsed;
    if !found.first {
        parsed.issues.push(Issue::NotFirstLine);
    }
    Some(parsed)
}

/// Returns `desc` with its `tomo:` line replaced by `line`, or with `line`
/// prepended as the first line when there is none.
pub fn write(desc: &str, line: &TomoLine) -> String {
    let line = line.to_string();
    if let Some(found) = find(desc) {
        let mut out = String::with_capacity(desc.len() + line.len());
        out.push_str(&desc[..found.span.start]);
        out.push_str(&line);
        out.push_str(&desc[found.span.end..]);
        return out;
    }
    if desc.is_empty() {
        return line;
    }
    let newline = if desc.contains("\r\n") { "\r\n" } else { "\n" };
    format!("{line}{newline}{desc}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(s: &str) -> TomoLine {
        parse_line(s).unwrap().line
    }

    #[test]
    fn first_line() {
        let p = read("tomo: work=50\nAgenda notes").unwrap();
        assert_eq!(p.line.get("work"), Some("50"));
        assert!(p.issues.is_empty());
    }

    #[test]
    fn skips_leading_blank_lines() {
        let p = read("\n  \r\ntomo: work=50\r\nmore").unwrap();
        assert!(p.issues.is_empty());
    }

    #[test]
    fn not_first_line_is_flagged() {
        let p = read("Meeting notes\ntomo: work=50").unwrap();
        assert_eq!(p.issues, vec![Issue::NotFirstLine]);
    }

    #[test]
    fn none() {
        assert!(read("").is_none());
        assert!(read("Weekly sync with the team").is_none());
    }

    #[test]
    fn write_replaces_only_the_line() {
        let desc = "tomo:  est=2   block=\"Deep work\"\r\nKeep\tthis \r\n";
        let mut l = read(desc).unwrap().line;
        l.set("done", "1").unwrap();
        assert_eq!(
            write(desc, &l),
            "tomo: est=2 block=\"Deep work\" done=1\r\nKeep\tthis \r\n"
        );
    }

    #[test]
    fn write_prepends() {
        let l = line("tomo: est=1");
        assert_eq!(write("", &l), "tomo: est=1");
        assert_eq!(write("Notes", &l), "tomo: est=1\nNotes");
        assert_eq!(write("a\r\nb", &l), "tomo: est=1\r\na\r\nb");
    }
}
