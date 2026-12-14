//! Parser and serializer for a single `tomo:` line (AGENTS.md §6.3).
//!
//! Parsing is lenient: the prefix is matched case-insensitively, any run of
//! whitespace separates pairs, and typographic quotes (`“…”`) are accepted
//! around values. Nothing is dropped: tokens that are not valid pairs are kept
//! as [`Token::Raw`] and reported as [`Issue`]s.
//!
//! Serialization is canonical: `tomo:` followed by each token preceded by one
//! space. A line already in canonical form round-trips byte for byte.

use std::fmt;

/// The literal that starts every `tomo:` line.
pub const PREFIX: &str = "tomo:";

/// One `key=value` pair. Keys keep their original spelling; lookups compare
/// them ASCII case-insensitively.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    key: String,
    value: String,
    quoted: bool,
}

impl Pair {
    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    /// Whether the value is written between double quotes.
    pub fn is_quoted(&self) -> bool {
        self.quoted
    }
}

impl fmt::Display for Pair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.quoted {
            write!(f, "{}=\"{}\"", self.key, self.value)
        } else {
            write!(f, "{}={}", self.key, self.value)
        }
    }
}

/// A whitespace-separated element of a `tomo:` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    Pair(Pair),
    /// Text that is not a valid pair, kept verbatim so no data is lost.
    Raw(String),
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Token::Pair(p) => p.fmt(f),
            Token::Raw(s) => f.write_str(s),
        }
    }
}

/// A problem that makes an item "off format" (AGENTS.md §6.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Issue {
    /// A token that is not a `key=value` pair.
    Unparsed { text: String },
    /// A quoted value with no closing quote; the rest of the line was taken.
    UnterminatedQuote { key: String },
    /// The same key appears more than once; the first one wins.
    DuplicateKey { key: String },
    /// A known key whose value has the wrong type or range.
    InvalidValue { key: String, value: String },
    /// The `tomo:` line is in the description but not on its first line.
    NotFirstLine,
    /// A block event whose title has no `Project · Block name` separator.
    MissingProject,
}

/// Error returned when writing a pair that cannot be represented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatError {
    /// Keys must be one or more of `A-Z a-z 0-9 _`.
    InvalidKey(String),
    /// Values cannot contain `"` or control characters such as line breaks.
    InvalidValue(String),
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormatError::InvalidKey(k) => write!(f, "invalid tomo key: {k:?}"),
            FormatError::InvalidValue(v) => write!(f, "invalid tomo value: {v:?}"),
        }
    }
}

impl std::error::Error for FormatError {}

/// The parsed content of a `tomo:` line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TomoLine {
    tokens: Vec<Token>,
}

/// Result of parsing a line: the data plus any off-format issues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub line: TomoLine,
    pub issues: Vec<Issue>,
}

impl Parsed {
    /// True when the line should be flagged "off format".
    pub fn is_off_format(&self) -> bool {
        !self.issues.is_empty()
    }
}

impl TomoLine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }

    pub fn pairs(&self) -> impl Iterator<Item = &Pair> {
        self.tokens.iter().filter_map(|t| match t {
            Token::Pair(p) => Some(p),
            Token::Raw(_) => None,
        })
    }

    /// Value of the first pair whose key matches, ASCII case-insensitively.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs()
            .find(|p| p.key.eq_ignore_ascii_case(key))
            .map(Pair::value)
    }

    /// Sets `key` to `value`. An existing pair is updated in place (keeping
    /// its position, spelling and quoting); otherwise the pair is appended.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), FormatError> {
        if key.is_empty() || !key.chars().all(is_key_char) {
            return Err(FormatError::InvalidKey(key.to_owned()));
        }
        if value.chars().any(|c| c == '"' || c.is_control()) {
            return Err(FormatError::InvalidValue(value.to_owned()));
        }
        let quote = needs_quotes(value);
        let existing = self.tokens.iter_mut().find_map(|t| match t {
            Token::Pair(p) if p.key.eq_ignore_ascii_case(key) => Some(p),
            _ => None,
        });
        match existing {
            Some(p) => {
                p.value = value.to_owned();
                p.quoted |= quote;
            }
            None => self.tokens.push(Token::Pair(Pair {
                key: key.to_owned(),
                value: value.to_owned(),
                quoted: quote,
            })),
        }
        Ok(())
    }

    /// Removes every pair whose key matches. Returns whether any was removed.
    pub fn remove(&mut self, key: &str) -> bool {
        let before = self.tokens.len();
        self.tokens
            .retain(|t| !matches!(t, Token::Pair(p) if p.key.eq_ignore_ascii_case(key)));
        self.tokens.len() != before
    }
}

impl fmt::Display for TomoLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(PREFIX)?;
        for t in &self.tokens {
            write!(f, " {t}")?;
        }
        Ok(())
    }
}

/// Parses `line` if it is a `tomo:` line; returns `None` otherwise.
pub fn parse_line(line: &str) -> Option<Parsed> {
    let mut rest = strip_prefix_ci(line.trim(), PREFIX)?;
    let mut tokens = Vec::new();
    let mut issues = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let (token, remaining) = next_token(rest, &mut issues);
        tokens.push(token);
        rest = remaining;
    }

    let mut seen: Vec<&str> = Vec::new();
    let mut reported: Vec<&str> = Vec::new();
    for t in &tokens {
        if let Token::Pair(p) = t {
            let dup = |k: &&str| k.eq_ignore_ascii_case(&p.key);
            if !seen.iter().any(dup) {
                seen.push(&p.key);
            } else if !reported.iter().any(dup) {
                reported.push(&p.key);
                issues.push(Issue::DuplicateKey { key: p.key.clone() });
            }
        }
    }

    Some(Parsed {
        line: TomoLine { tokens },
        issues,
    })
}

fn next_token<'a>(s: &'a str, issues: &mut Vec<Issue>) -> (Token, &'a str) {
    let key_len = s.find(|c| !is_key_char(c)).unwrap_or(s.len());
    if key_len > 0 && s[key_len..].starts_with('=') {
        let key = &s[..key_len];
        let after = &s[key_len + 1..];
        if let Some(open) = after.chars().next().filter(|&c| is_quote(c)) {
            let inner = &after[open.len_utf8()..];
            return match inner.find(|c| closes(open, c)) {
                Some(end) => {
                    let close_len = inner[end..].chars().next().map_or(0, char::len_utf8);
                    (pair(key, &inner[..end], true), &inner[end + close_len..])
                }
                None => {
                    issues.push(Issue::UnterminatedQuote {
                        key: key.to_owned(),
                    });
                    (pair(key, inner.trim_end(), true), "")
                }
            };
        }
        let end = after.find(char::is_whitespace).unwrap_or(after.len());
        let value = &after[..end];
        if !value.is_empty() && !value.contains(is_quote) {
            return (pair(key, value, false), &after[end..]);
        }
    }
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    issues.push(Issue::Unparsed {
        text: s[..end].to_owned(),
    });
    (Token::Raw(s[..end].to_owned()), &s[end..])
}

fn pair(key: &str, value: &str, quoted: bool) -> Token {
    Token::Pair(Pair {
        key: key.to_owned(),
        value: value.to_owned(),
        quoted,
    })
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\u{201C}' | '\u{201D}')
}

/// A straight quote closes only on a straight quote; a typographic opening
/// quote closes on either kind.
fn closes(open: char, c: char) -> bool {
    if open == '"' { c == '"' } else { is_quote(c) }
}

/// Strict grammar: unquoted values are one or more VCHAR (`!`..=`~`).
fn needs_quotes(value: &str) -> bool {
    value.is_empty() || value.chars().any(|c| !('!'..='~').contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Parsed {
        parse_line(s).expect("tomo line")
    }

    #[test]
    fn rejects_non_tomo_lines() {
        assert!(parse_line("Team sync").is_none());
        assert!(parse_line("tom: work=5").is_none());
        assert!(parse_line("").is_none());
    }

    #[test]
    fn empty_line() {
        let p = parse("tomo:");
        assert!(p.line.tokens().is_empty());
        assert!(p.issues.is_empty());
        assert_eq!(p.line.to_string(), "tomo:");
    }

    #[test]
    fn lenient_prefix_and_spacing() {
        let p = parse("  TOMO:work=50   short=10\t");
        assert!(p.issues.is_empty());
        assert_eq!(p.line.get("work"), Some("50"));
        assert_eq!(p.line.get("SHORT"), Some("10"));
        assert_eq!(p.line.to_string(), "tomo: work=50 short=10");
    }

    #[test]
    fn typographic_quotes() {
        let p = parse("tomo: block=\u{201C}Deep work\u{201D} est=2");
        assert!(p.issues.is_empty());
        assert_eq!(p.line.get("block"), Some("Deep work"));
        assert_eq!(p.line.to_string(), "tomo: block=\"Deep work\" est=2");
    }

    #[test]
    fn straight_quote_keeps_typographic_inside() {
        let p = parse("tomo: a=\"\u{201C}x\u{201D}\"");
        assert_eq!(p.line.get("a"), Some("\u{201C}x\u{201D}"));
        let again = parse(&p.line.to_string());
        assert_eq!(again.line, p.line);
    }

    #[test]
    fn malformed_tokens_are_kept() {
        let p = parse("tomo: work=50 oops =3 x= y=a\"b");
        assert_eq!(p.line.get("work"), Some("50"));
        assert_eq!(p.issues.len(), 4);
        assert_eq!(p.line.to_string(), "tomo: work=50 oops =3 x= y=a\"b");
    }

    #[test]
    fn unterminated_quote() {
        let p = parse("tomo: est=1 block=\"Deep work  ");
        assert_eq!(p.line.get("block"), Some("Deep work"));
        assert_eq!(
            p.issues,
            vec![Issue::UnterminatedQuote {
                key: "block".into()
            }]
        );
        assert_eq!(p.line.to_string(), "tomo: est=1 block=\"Deep work\"");
    }

    #[test]
    fn duplicate_keys_first_wins() {
        let p = parse("tomo: work=50 Work=30 work=20");
        assert_eq!(p.line.get("work"), Some("50"));
        assert_eq!(p.issues, vec![Issue::DuplicateKey { key: "Work".into() }]);
    }

    #[test]
    fn set_updates_in_place_and_appends() {
        let mut l = parse("tomo: est=2 block=\"Deep work\" x=1").line;
        l.set("EST", "3").unwrap();
        l.set("done", "1").unwrap();
        l.set("block", "Admin").unwrap();
        assert_eq!(l.to_string(), "tomo: est=3 block=\"Admin\" x=1 done=1");
        l.set("x", "two words").unwrap();
        assert_eq!(l.get("x"), Some("two words"));
        assert!(l.to_string().ends_with("x=\"two words\" done=1"));
    }

    #[test]
    fn set_validates() {
        let mut l = TomoLine::new();
        assert!(matches!(l.set("a-b", "1"), Err(FormatError::InvalidKey(_))));
        assert!(matches!(l.set("", "1"), Err(FormatError::InvalidKey(_))));
        assert!(matches!(
            l.set("a", "x\"y"),
            Err(FormatError::InvalidValue(_))
        ));
        assert!(matches!(
            l.set("a", "x\ny"),
            Err(FormatError::InvalidValue(_))
        ));
        l.set("a", "").unwrap();
        assert_eq!(l.to_string(), "tomo: a=\"\"");
    }

    #[test]
    fn remove() {
        let mut l = parse("tomo: a=1 b=2 A=3").line;
        assert!(l.remove("a"));
        assert!(!l.remove("zzz"));
        assert_eq!(l.to_string(), "tomo: b=2");
    }
}
