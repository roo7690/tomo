//! Minimal, lossless iCalendar (RFC 5545) reader and writer.
//!
//! Every property keeps its original (folded) text, so a resource that Tomo
//! edits is written back with all properties it does not understand
//! unchanged, byte for byte (AGENTS.md §3).

use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use tomo_core::PomoCount;

/// A parameter such as `TZID=Europe/Paris`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    pub params: Vec<Param>,
    /// Raw value, still escaped.
    pub value: String,
    /// Original folded text without the final line break; `None` once edited.
    raw: Option<String>,
}

impl Property {
    pub fn new(name: &str, value: impl Into<String>) -> Self {
        Self {
            name: name.to_ascii_uppercase(),
            params: Vec::new(),
            value: value.into(),
            raw: None,
        }
    }

    pub fn with_param(mut self, name: &str, value: &str) -> Self {
        self.params.push(Param {
            name: name.to_ascii_uppercase(),
            values: vec![value.to_owned()],
        });
        self
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
            .and_then(|p| p.values.first())
            .map(String::as_str)
    }

    /// The value decoded as TEXT (RFC 5545 §3.3.11).
    pub fn text(&self) -> String {
        unescape_text(&self.value)
    }

    fn write_line(&self) -> String {
        let mut s = self.name.clone();
        for p in &self.params {
            s.push(';');
            s.push_str(&p.name);
            s.push('=');
            let vals: Vec<String> = p
                .values
                .iter()
                .map(|v| {
                    if v.contains([':', ';', ',']) {
                        format!("\"{v}\"")
                    } else {
                        v.clone()
                    }
                })
                .collect();
            s.push_str(&vals.join(","));
        }
        s.push(':');
        s.push_str(&self.value);
        fold(&s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Prop(Property),
    Child(Component),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    pub name: String,
    pub nodes: Vec<Node>,
}

impl Component {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            nodes: Vec::new(),
        }
    }

    pub fn props(&self) -> impl Iterator<Item = &Property> {
        self.nodes.iter().filter_map(|n| match n {
            Node::Prop(p) => Some(p),
            Node::Child(_) => None,
        })
    }

    pub fn children(&self) -> impl Iterator<Item = &Component> {
        self.nodes.iter().filter_map(|n| match n {
            Node::Child(c) => Some(c),
            Node::Prop(_) => None,
        })
    }

    pub fn children_mut(&mut self) -> impl Iterator<Item = &mut Component> {
        self.nodes.iter_mut().filter_map(|n| match n {
            Node::Child(c) => Some(c),
            Node::Prop(_) => None,
        })
    }

    pub fn prop(&self, name: &str) -> Option<&Property> {
        self.props().find(|p| p.name.eq_ignore_ascii_case(name))
    }

    /// Replaces the first property with that name, or appends it before
    /// any sub-component.
    pub fn set_prop(&mut self, prop: Property) {
        for n in &mut self.nodes {
            if let Node::Prop(p) = n
                && p.name.eq_ignore_ascii_case(&prop.name)
            {
                *p = prop;
                return;
            }
        }
        let at = self
            .nodes
            .iter()
            .position(|n| matches!(n, Node::Child(_)))
            .unwrap_or(self.nodes.len());
        self.nodes.insert(at, Node::Prop(prop));
    }

    /// Removes every property with that name.
    pub fn remove_prop(&mut self, name: &str) {
        self.nodes
            .retain(|n| !matches!(n, Node::Prop(p) if p.name.eq_ignore_ascii_case(name)));
    }

    pub fn push_prop(&mut self, prop: Property) {
        self.nodes.push(Node::Prop(prop));
    }

    pub fn push_child(&mut self, c: Component) {
        self.nodes.push(Node::Child(c));
    }

    fn write(&self, out: &mut String) {
        out.push_str(&format!("BEGIN:{}\r\n", self.name));
        for n in &self.nodes {
            match n {
                Node::Prop(p) => {
                    out.push_str(p.raw.clone().unwrap_or_else(|| p.write_line()).as_str());
                    out.push_str("\r\n");
                }
                Node::Child(c) => c.write(out),
            }
        }
        out.push_str(&format!("END:{}\r\n", self.name));
    }

    pub fn to_ics(&self) -> String {
        let mut s = String::new();
        self.write(&mut s);
        s
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "iCalendar: {}", self.0)
    }
}

impl std::error::Error for ParseError {}

/// Parses the first top-level component (normally `VCALENDAR`).
pub fn parse(text: &str) -> Result<Component, ParseError> {
    let mut stack: Vec<Component> = Vec::new();
    for (raw, line) in unfold(text) {
        let prop = parse_line(&line, raw)
            .ok_or_else(|| ParseError(format!("bad content line: {line:.60}")))?;
        if prop.name == "BEGIN" {
            stack.push(Component::new(&prop.value.to_ascii_uppercase()));
        } else if prop.name == "END" {
            let done = stack
                .pop()
                .ok_or_else(|| ParseError("END without BEGIN".into()))?;
            if !done.name.eq_ignore_ascii_case(&prop.value) {
                return Err(ParseError(format!(
                    "END:{} closes {}",
                    prop.value, done.name
                )));
            }
            match stack.last_mut() {
                Some(parent) => parent.push_child(done),
                None => return Ok(done),
            }
        } else if let Some(cur) = stack.last_mut() {
            cur.push_prop(prop);
        }
    }
    Err(ParseError("unterminated component".into()))
}

/// Yields `(raw folded text, unfolded line)` pairs.
fn unfold(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(cont) = line.strip_prefix([' ', '\t'])
            && let Some((raw, un)) = out.last_mut()
        {
            raw.push_str("\r\n");
            raw.push_str(line);
            un.push_str(cont);
            continue;
        }
        if !line.is_empty() {
            out.push((line.to_owned(), line.to_owned()));
        }
    }
    out
}

fn parse_line(line: &str, raw: String) -> Option<Property> {
    let mut i = 0;
    let bytes = line.as_bytes();
    while i < bytes.len() && bytes[i] != b';' && bytes[i] != b':' {
        i += 1;
    }
    let name = line.get(..i)?.trim().to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    let mut params = Vec::new();
    while i < bytes.len() && bytes[i] == b';' {
        i += 1;
        let start = i;
        while i < bytes.len() && bytes[i] != b'=' {
            i += 1;
        }
        let pname = line.get(start..i)?.to_ascii_uppercase();
        i += 1;
        let mut values = Vec::new();
        loop {
            if i < bytes.len() && bytes[i] == b'"' {
                let end = line[i + 1..].find('"')? + i + 1;
                values.push(line[i + 1..end].to_owned());
                i = end + 1;
            } else {
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b',' | b';' | b':') {
                    i += 1;
                }
                values.push(line.get(start..i)?.to_owned());
            }
            if i < bytes.len() && bytes[i] == b',' {
                i += 1;
            } else {
                break;
            }
        }
        params.push(Param {
            name: pname,
            values,
        });
    }
    if i >= bytes.len() || bytes[i] != b':' {
        return None;
    }
    Some(Property {
        name,
        params,
        value: line[i + 1..].to_owned(),
        raw: Some(raw),
    })
}

/// Folds a content line at 75 octets without splitting UTF-8 sequences.
fn fold(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + line.len() / 74 * 3);
    let mut width = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if width + n > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += n;
    }
    out
}

pub fn unescape_text(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn escape_text(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// A DATE or DATE-TIME value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IcalTime {
    Date(NaiveDate),
    Floating(NaiveDateTime),
    Utc(DateTime<Utc>),
    Zoned(NaiveDateTime, String),
}

impl IcalTime {
    pub fn parse(p: &Property) -> Option<Self> {
        let v = p.value.trim();
        if p.param("VALUE")
            .is_some_and(|v| v.eq_ignore_ascii_case("DATE"))
            || v.len() == 8
        {
            return NaiveDate::parse_from_str(v, "%Y%m%d").ok().map(Self::Date);
        }
        if let Some(utc) = v.strip_suffix('Z') {
            let n = NaiveDateTime::parse_from_str(utc, "%Y%m%dT%H%M%S").ok()?;
            return Some(Self::Utc(Utc.from_utc_datetime(&n)));
        }
        let n = NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").ok()?;
        Some(match p.param("TZID") {
            Some(tz) => Self::Zoned(n, tz.to_owned()),
            None => Self::Floating(n),
        })
    }

    pub fn is_date(&self) -> bool {
        matches!(self, Self::Date(_))
    }

    /// The instant; dates and floating times use the local time zone.
    pub fn to_utc(&self) -> DateTime<Utc> {
        let local = |n: NaiveDateTime| {
            Local
                .from_local_datetime(&n)
                .earliest()
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|| Utc.from_utc_datetime(&n))
        };
        match self {
            Self::Date(d) => local(d.and_hms_opt(0, 0, 0).expect("midnight")),
            Self::Floating(n) => local(*n),
            Self::Utc(u) => *u,
            Self::Zoned(n, tz) => match resolve_tz(tz) {
                Some(tz) => tz
                    .from_local_datetime(n)
                    .earliest()
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|| local(*n)),
                None => local(*n),
            },
        }
    }

    /// The calendar date in the local time zone (for task `DUE`).
    pub fn local_date(&self) -> NaiveDate {
        match self {
            Self::Date(d) => *d,
            Self::Floating(n) => n.date(),
            other => other.to_utc().with_timezone(&Local).date_naive(),
        }
    }
}

/// Resolves an IANA name, tolerating prefixes such as
/// `/mozilla.org/20050126_1/Europe/Paris`.
pub fn resolve_tz(tzid: &str) -> Option<chrono_tz::Tz> {
    let t = tzid.trim().trim_matches('"');
    if let Ok(tz) = t.parse() {
        return Some(tz);
    }
    let parts: Vec<&str> = t.split('/').collect();
    (1..parts.len()).find_map(|i| parts[i..].join("/").parse().ok())
}

/// RFC 5545 §3.3.6 duration, e.g. `PT1H30M`, `-P1D`.
pub fn parse_duration(v: &str) -> Option<Duration> {
    let v = v.trim();
    let (neg, v) = match v.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, v.strip_prefix('+').unwrap_or(v)),
    };
    let v = v.strip_prefix('P')?;
    let mut total = Duration::zero();
    let mut num = String::new();
    let mut in_time = false;
    for c in v.chars() {
        match c {
            'T' => in_time = true,
            '0'..='9' => num.push(c),
            unit => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                total += match (unit, in_time) {
                    ('W', _) => Duration::weeks(n),
                    ('D', _) => Duration::days(n),
                    ('H', true) => Duration::hours(n),
                    ('M', true) => Duration::minutes(n),
                    ('S', true) => Duration::seconds(n),
                    _ => return None,
                };
            }
        }
    }
    Some(if neg { -total } else { total })
}

/// One occurrence of a VEVENT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventInstance {
    pub uid: String,
    /// Distinguishes occurrences of a recurring event; empty otherwise.
    pub instance: String,
    pub summary: String,
    pub description: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub all_day: bool,
}

/// Expands the VEVENTs of one calendar resource into occurrences that
/// overlap `[from, to)`. Recurring all-day events are not expanded: all-day
/// events never become blocks or meetings.
pub fn event_instances(
    cal: &Component,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Vec<EventInstance> {
    let vevents: Vec<&Component> = cal.children().filter(|c| c.name == "VEVENT").collect();
    let overrides: Vec<(DateTime<Utc>, &Component)> = vevents
        .iter()
        .filter_map(|e| {
            e.prop("RECURRENCE-ID")
                .and_then(IcalTime::parse)
                .map(|t| (t.to_utc(), *e))
        })
        .collect();

    let mut out = Vec::new();
    for ev in &vevents {
        if ev.prop("RECURRENCE-ID").is_some() {
            // Emitted below as an override of its master.
            if let Some(i) = single(ev) {
                let key = ev
                    .prop("RECURRENCE-ID")
                    .and_then(IcalTime::parse)
                    .map(|t| t.to_utc().timestamp().to_string())
                    .unwrap_or_default();
                if overlaps(&i, from, to)
                    && ev.prop("STATUS").is_none_or(|s| s.value != "CANCELLED")
                {
                    out.push(EventInstance { instance: key, ..i });
                }
            }
            continue;
        }
        let Some(base) = single(ev) else { continue };
        let rrule = ev.prop("RRULE");
        if rrule.is_none() || base.all_day {
            if overlaps(&base, from, to) {
                out.push(base);
            }
            continue;
        }
        let len = base.end - base.start;
        for start in expand(ev, from - len, to) {
            if overrides.iter().any(|(t, _)| *t == start) {
                continue;
            }
            let inst = EventInstance {
                instance: start.timestamp().to_string(),
                start,
                end: start + len,
                ..base.clone()
            };
            if overlaps(&inst, from, to) {
                out.push(inst);
            }
        }
    }
    out
}

fn overlaps(e: &EventInstance, from: DateTime<Utc>, to: DateTime<Utc>) -> bool {
    e.start < to && e.end > from
}

fn single(ev: &Component) -> Option<EventInstance> {
    let start = IcalTime::parse(ev.prop("DTSTART")?)?;
    let all_day = start.is_date();
    let start_utc = start.to_utc();
    let end = if let Some(t) = ev.prop("DTEND").and_then(IcalTime::parse) {
        t.to_utc()
    } else if let Some(d) = ev.prop("DURATION").and_then(|p| parse_duration(&p.value)) {
        start_utc + d
    } else if all_day {
        start_utc + Duration::days(1)
    } else {
        start_utc
    };
    Some(EventInstance {
        uid: ev.prop("UID").map(|p| p.value.clone()).unwrap_or_default(),
        instance: String::new(),
        summary: ev.prop("SUMMARY").map(Property::text).unwrap_or_default(),
        description: ev
            .prop("DESCRIPTION")
            .map(Property::text)
            .unwrap_or_default(),
        start: start_utc,
        end: end.max(start_utc),
        all_day,
    })
}

/// Occurrence starts in `[from, to)` using the `rrule` crate.
fn expand(ev: &Component, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<DateTime<Utc>> {
    let mut text = String::new();
    for p in ev.props() {
        if matches!(p.name.as_str(), "DTSTART" | "RRULE" | "RDATE" | "EXDATE") {
            let mut p = p.clone();
            p.raw = None;
            // The rrule crate needs IANA names; normalise prefixed TZIDs.
            for param in &mut p.params {
                if param.name == "TZID"
                    && let Some(v) = param.values.first_mut()
                    && let Some(tz) = resolve_tz(v)
                {
                    *v = tz.name().to_owned();
                }
            }
            text.push_str(&p.write_line().replace("\r\n ", ""));
            text.push('\n');
        }
    }
    let Ok(set) = text.trim_end().parse::<rrule::RRuleSet>() else {
        return Vec::new();
    };
    let utc = rrule::Tz::UTC;
    set.after(from.with_timezone(&utc))
        .before(to.with_timezone(&utc))
        .all(1000)
        .dates
        .into_iter()
        .map(|d| d.with_timezone(&Utc))
        .collect()
}

/// A VTODO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Todo {
    pub uid: String,
    pub summary: String,
    pub description: String,
    pub due: Option<NaiveDate>,
    pub completed: bool,
    /// First `CATEGORIES` value; overrides the list name as project (§6.2).
    pub category: Option<String>,
    pub pomodoros: PomoCount,
}

/// Name of the pomodoro counter property (AGENTS.md §8).
pub const POMO_PROP: &str = "X-TOMO-POMO";
/// Parameter holding the per-device breakdown.
pub const POMO_DEVICES_PARAM: &str = "X-TOMO-DEVICES";

pub fn todo(cal: &Component) -> Option<Todo> {
    let t = cal.children().find(|c| c.name == "VTODO")?;
    let pomo = t.prop(POMO_PROP);
    Some(Todo {
        uid: t.prop("UID").map(|p| p.value.clone()).unwrap_or_default(),
        summary: t.prop("SUMMARY").map(Property::text).unwrap_or_default(),
        description: t
            .prop("DESCRIPTION")
            .map(Property::text)
            .unwrap_or_default(),
        due: t
            .prop("DUE")
            .or_else(|| t.prop("DTSTART"))
            .and_then(IcalTime::parse)
            .map(|d| d.local_date()),
        completed: t
            .prop("STATUS")
            .is_some_and(|s| s.value.eq_ignore_ascii_case("COMPLETED"))
            || t.prop("COMPLETED").is_some(),
        category: t
            .prop("CATEGORIES")
            .and_then(|p| split_list(&p.value).into_iter().next())
            .filter(|c| !c.is_empty()),
        pomodoros: PomoCount::decode(
            pomo.and_then(|p| p.param(POMO_DEVICES_PARAM)),
            pomo.and_then(|p| p.value.trim().parse().ok()),
        ),
    })
}

/// Splits a comma-separated TEXT list, honouring `\,` escapes.
fn split_list(v: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut esc = false;
    for c in v.chars() {
        if esc {
            out.last_mut().expect("non-empty").push('\\');
            out.last_mut().expect("non-empty").push(c);
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == ',' {
            out.push(String::new());
        } else {
            out.last_mut().expect("non-empty").push(c);
        }
    }
    out.into_iter().map(|s| unescape_text(s.trim())).collect()
}

/// Sets the pomodoro counter on the VTODO of `cal`, leaving every other
/// property untouched. Returns `false` when there is no VTODO.
pub fn set_pomodoros(cal: &mut Component, count: &PomoCount) -> bool {
    let Some(t) = cal.children_mut().find(|c| c.name == "VTODO") else {
        return false;
    };
    t.set_prop(
        Property::new(POMO_PROP, count.total().to_string())
            .with_param(POMO_DEVICES_PARAM, &count.encode()),
    );
    true
}

fn utc_stamp(t: DateTime<Utc>) -> String {
    t.format("%Y%m%dT%H%M%SZ").to_string()
}

/// A free (`TRANSP:TRANSPARENT`) event for the Focus log (AGENTS.md §8).
pub fn focus_log_event(
    uid: &str,
    title: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    now: DateTime<Utc>,
) -> String {
    let mut cal = Component::new("VCALENDAR");
    cal.push_prop(Property::new("VERSION", "2.0"));
    cal.push_prop(Property::new("PRODID", "-//Tomo//Tomo//EN"));
    let mut ev = Component::new("VEVENT");
    ev.push_prop(Property::new("UID", uid));
    ev.push_prop(Property::new("DTSTAMP", utc_stamp(now)));
    ev.push_prop(Property::new("DTSTART", utc_stamp(start)));
    ev.push_prop(Property::new("DTEND", utc_stamp(end)));
    ev.push_prop(Property::new("SUMMARY", escape_text(title)));
    ev.push_prop(Property::new("TRANSP", "TRANSPARENT"));
    ev.push_prop(Property::new("CATEGORIES", "Tomo"));
    cal.push_child(ev);
    cal.to_ics()
}

/// The fields Tomo edits on an event (AGENTS.md §6.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventEdit {
    pub title: String,
    pub description: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// The fields Tomo edits on a to-do (AGENTS.md §6.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoEdit {
    pub title: String,
    pub description: String,
    pub due: Option<NaiveDate>,
    pub completed: bool,
    pub pomodoros: PomoCount,
}

fn calendar() -> Component {
    let mut cal = Component::new("VCALENDAR");
    cal.push_prop(Property::new("VERSION", "2.0"));
    cal.push_prop(Property::new("PRODID", "-//Tomo//Tomo//EN"));
    cal
}

fn set_text(c: &mut Component, name: &str, value: &str) -> bool {
    if c.prop(name).map(Property::text).unwrap_or_default() == value {
        return false;
    }
    if value.is_empty() {
        c.remove_prop(name);
    } else {
        c.set_prop(Property::new(name, escape_text(value)));
    }
    true
}

fn touch(c: &mut Component, now: DateTime<Utc>) {
    c.set_prop(Property::new("DTSTAMP", utc_stamp(now)));
    c.set_prop(Property::new("LAST-MODIFIED", utc_stamp(now)));
}

/// A new calendar resource with one VEVENT.
pub fn new_event(uid: &str, e: &EventEdit, now: DateTime<Utc>) -> String {
    let mut cal = calendar();
    let mut ev = Component::new("VEVENT");
    ev.push_prop(Property::new("UID", uid));
    ev.push_prop(Property::new("DTSTAMP", utc_stamp(now)));
    ev.push_prop(Property::new("DTSTART", utc_stamp(e.start)));
    ev.push_prop(Property::new("DTEND", utc_stamp(e.end)));
    ev.push_prop(Property::new("SUMMARY", escape_text(&e.title)));
    if !e.description.is_empty() {
        ev.push_prop(Property::new("DESCRIPTION", escape_text(&e.description)));
    }
    cal.push_child(ev);
    cal.to_ics()
}

/// Applies `e` to the main VEVENT of `cal`. Only the fields that differ
/// are rewritten; every other property is kept as it is. Returns `false`
/// when there is no VEVENT.
pub fn edit_event(cal: &mut Component, e: &EventEdit, now: DateTime<Utc>) -> bool {
    let Some(ev) = cal
        .children_mut()
        .find(|c| c.name == "VEVENT" && c.prop("RECURRENCE-ID").is_none())
    else {
        return false;
    };
    let mut changed = set_text(ev, "SUMMARY", &e.title);
    changed |= set_text(ev, "DESCRIPTION", &e.description);
    let start = ev
        .prop("DTSTART")
        .and_then(IcalTime::parse)
        .map(|t| t.to_utc());
    let end = ev
        .prop("DTEND")
        .and_then(IcalTime::parse)
        .map(|t| t.to_utc())
        .or_else(|| Some(start? + parse_duration(&ev.prop("DURATION")?.value)?));
    if start != Some(e.start) || end != Some(e.end) {
        ev.set_prop(Property::new("DTSTART", utc_stamp(e.start)));
        ev.remove_prop("DURATION");
        ev.set_prop(Property::new("DTEND", utc_stamp(e.end)));
        let seq = ev
            .prop("SEQUENCE")
            .and_then(|p| p.value.trim().parse::<u32>().ok())
            .unwrap_or(0);
        ev.set_prop(Property::new("SEQUENCE", (seq + 1).to_string()));
        changed = true;
    }
    if changed {
        touch(ev, now);
    }
    true
}

fn set_todo_fields(t: &mut Component, e: &TodoEdit, now: DateTime<Utc>) {
    let mut changed = set_text(t, "SUMMARY", &e.title);
    changed |= set_text(t, "DESCRIPTION", &e.description);
    let due = t
        .prop("DUE")
        .and_then(IcalTime::parse)
        .map(|d| d.local_date());
    if due != e.due {
        match e.due {
            Some(d) => t.set_prop(
                Property::new("DUE", d.format("%Y%m%d").to_string()).with_param("VALUE", "DATE"),
            ),
            None => t.remove_prop("DUE"),
        }
        changed = true;
    }
    let completed = t
        .prop("STATUS")
        .is_some_and(|s| s.value.eq_ignore_ascii_case("COMPLETED"))
        || t.prop("COMPLETED").is_some();
    if completed != e.completed {
        if e.completed {
            t.set_prop(Property::new("STATUS", "COMPLETED"));
            t.set_prop(Property::new("COMPLETED", utc_stamp(now)));
            t.set_prop(Property::new("PERCENT-COMPLETE", "100"));
        } else {
            t.set_prop(Property::new("STATUS", "NEEDS-ACTION"));
            t.remove_prop("COMPLETED");
            t.remove_prop("PERCENT-COMPLETE");
        }
        changed = true;
    }
    if changed {
        touch(t, now);
    }
}

/// A new calendar resource with one VTODO.
pub fn new_todo(uid: &str, e: &TodoEdit, now: DateTime<Utc>) -> String {
    let mut cal = calendar();
    let mut t = Component::new("VTODO");
    t.push_prop(Property::new("UID", uid));
    t.push_prop(Property::new("DTSTAMP", utc_stamp(now)));
    t.push_prop(Property::new("STATUS", "NEEDS-ACTION"));
    set_todo_fields(&mut t, e, now);
    cal.push_child(t);
    if e.pomodoros.total() > 0 {
        set_pomodoros(&mut cal, &e.pomodoros);
    }
    cal.to_ics()
}

/// Applies `e` to the VTODO of `cal`, keeping every other property.
/// Returns `false` when there is no VTODO.
pub fn edit_todo(cal: &mut Component, e: &TodoEdit, now: DateTime<Utc>) -> bool {
    let Some(t) = cal.children_mut().find(|c| c.name == "VTODO") else {
        return false;
    };
    set_todo_fields(t, e, now);
    let has_count = t.prop(POMO_PROP).is_some();
    if has_count || e.pomodoros.total() > 0 {
        set_pomodoros(cal, &e.pomodoros);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODO: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Nextcloud//EN\r\nBEGIN:VTODO\r\nUID:t1\r\nSUMMARY:Write the sync engine\r\nDESCRIPTION:tomo: est=4 block=\"Deep work\"\\nmore\\, notes\r\nDUE;VALUE=DATE:20261213\r\nCATEGORIES:Work,Backend\r\nX-UNKNOWN;FOO=\"a:b\":keep me\r\nX-LONG:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n bbbbbbbbbb\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";

    #[test]
    fn round_trip_is_identity() {
        let cal = parse(TODO).unwrap();
        assert_eq!(cal.to_ics(), TODO);
    }

    #[test]
    fn reads_todo() {
        let t = todo(&parse(TODO).unwrap()).unwrap();
        assert_eq!(t.summary, "Write the sync engine");
        assert_eq!(
            t.description,
            "tomo: est=4 block=\"Deep work\"\nmore, notes"
        );
        assert_eq!(t.due, NaiveDate::from_ymd_opt(2026, 12, 13));
        assert_eq!(t.category.as_deref(), Some("Work"));
        assert!(!t.completed);
        assert_eq!(t.pomodoros.total(), 0);
    }

    #[test]
    fn set_pomodoros_preserves_the_rest() {
        let mut cal = parse(TODO).unwrap();
        let mut c = PomoCount::default();
        c.increment("dev1");
        c.increment("dev1");
        assert!(set_pomodoros(&mut cal, &c));
        let out = cal.to_ics();
        assert!(out.contains("X-TOMO-POMO;X-TOMO-DEVICES=\"dev1:2\":2\r\n"));
        assert!(out.contains("X-UNKNOWN;FOO=\"a:b\":keep me\r\n"));
        assert!(out.contains("X-LONG:aaaa"));
        assert_eq!(
            out.len(),
            TODO.len() + "X-TOMO-POMO;X-TOMO-DEVICES=\"dev1:2\":2\r\n".len()
        );
        let back = todo(&parse(&out).unwrap()).unwrap();
        assert_eq!(back.pomodoros, c);
    }

    #[test]
    fn folding() {
        let long = "X".repeat(200);
        let p = Property::new("SUMMARY", long.clone());
        let line = p.write_line();
        assert!(line.split("\r\n").all(|l| l.len() <= 75));
        let cal = format!("BEGIN:VCALENDAR\r\n{line}\r\nEND:VCALENDAR\r\n");
        assert_eq!(parse(&cal).unwrap().prop("SUMMARY").unwrap().value, long);
    }

    #[test]
    fn folding_keeps_utf8() {
        let s = "é".repeat(80);
        let line = Property::new("SUMMARY", s.clone()).write_line();
        let cal = format!("BEGIN:VCALENDAR\r\n{line}\r\nEND:VCALENDAR\r\n");
        assert_eq!(parse(&cal).unwrap().prop("SUMMARY").unwrap().value, s);
    }

    #[test]
    fn times() {
        let p = |s: &str| parse_line(s, s.into()).unwrap();
        let t = IcalTime::parse(&p("DTSTART;TZID=Europe/Paris:20261213T090000")).unwrap();
        assert_eq!(utc_stamp(t.to_utc()), "20261213T080000Z");
        let t = IcalTime::parse(&p(
            "DTSTART;TZID=/mozilla.org/x/Europe/Paris:20260701T090000",
        ))
        .unwrap();
        assert_eq!(utc_stamp(t.to_utc()), "20260701T070000Z");
        let t = IcalTime::parse(&p("DTSTART:20261213T090000Z")).unwrap();
        assert_eq!(utc_stamp(t.to_utc()), "20261213T090000Z");
        assert!(
            IcalTime::parse(&p("DTSTART;VALUE=DATE:20261213"))
                .unwrap()
                .is_date()
        );
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("PT1H30M"), Some(Duration::minutes(90)));
        assert_eq!(parse_duration("P1DT2H"), Some(Duration::hours(26)));
        assert_eq!(parse_duration("-PT15M"), Some(Duration::minutes(-15)));
        assert_eq!(parse_duration("P2W"), Some(Duration::weeks(2)));
        assert_eq!(parse_duration("1H"), None);
    }

    fn utc(s: &str) -> DateTime<Utc> {
        Utc.from_utc_datetime(&NaiveDateTime::parse_from_str(s, "%Y%m%dT%H%M%S").unwrap())
    }

    #[test]
    fn recurring_with_override_and_exdate() {
        let ics = "BEGIN:VCALENDAR\r\n\
BEGIN:VEVENT\r\nUID:r1\r\nSUMMARY:Work · Deep work\r\nDESCRIPTION:tomo: work=50\r\n\
DTSTART;TZID=Europe/Paris:20261207T090000\r\nDTEND;TZID=Europe/Paris:20261207T113000\r\n\
RRULE:FREQ=DAILY;COUNT=10\r\nEXDATE;TZID=Europe/Paris:20261209T090000\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:r1\r\nRECURRENCE-ID;TZID=Europe/Paris:20261210T090000\r\nSUMMARY:Moved\r\n\
DTSTART;TZID=Europe/Paris:20261210T140000\r\nDTEND;TZID=Europe/Paris:20261210T150000\r\nEND:VEVENT\r\n\
END:VCALENDAR\r\n";
        let cal = parse(ics).unwrap();
        let got = event_instances(&cal, utc("20261208T000000"), utc("20261211T000000"));
        let starts: Vec<_> = got
            .iter()
            .map(|e| (utc_stamp(e.start), e.summary.as_str()))
            .collect();
        assert_eq!(
            starts,
            vec![
                ("20261208T080000Z".to_owned(), "Work · Deep work"),
                ("20261210T130000Z".to_owned(), "Moved"),
            ]
        );
        assert_eq!(got[0].end - got[0].start, Duration::minutes(150));
        assert_ne!(got[0].instance, got[1].instance);
    }

    #[test]
    fn focus_log_event_is_free() {
        let s = focus_log_event(
            "u1",
            "Write, test",
            utc("20261213T080000"),
            utc("20261213T082500"),
            utc("20261213T082500"),
        );
        let cal = parse(&s).unwrap();
        let ev = cal.children().next().unwrap();
        assert_eq!(ev.prop("TRANSP").unwrap().value, "TRANSPARENT");
        assert_eq!(ev.prop("SUMMARY").unwrap().text(), "Write, test");
        let got = event_instances(&cal, utc("20261213T000000"), utc("20261214T000000"));
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn edit_todo_keeps_unknown_properties() {
        let mut cal = parse(TODO).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 10, 0, 0).unwrap();
        let mut count = PomoCount::default();
        count.increment("dev");
        let edit = TodoEdit {
            title: "Write the sync engine, part 2".into(),
            description: "tomo: est=5 block=\"Deep work\"\nmore, notes".into(),
            due: NaiveDate::from_ymd_opt(2026, 12, 14),
            completed: true,
            pomodoros: count,
        };
        assert!(edit_todo(&mut cal, &edit, now));
        let ics = cal.to_ics();
        assert!(ics.contains("X-UNKNOWN;FOO=\"a:b\":keep me"));
        assert!(ics.contains("CATEGORIES:Work,Backend"));
        assert!(ics.contains("DUE;VALUE=DATE:20261214"));
        assert!(ics.contains("STATUS:COMPLETED"));
        let t = todo(&parse(&ics).unwrap()).unwrap();
        assert_eq!(t.summary, edit.title);
        assert_eq!(t.description, edit.description);
        assert!(t.completed);
        assert_eq!(t.pomodoros.total(), 1);

        // Reopening removes the completion stamp.
        let reopen = TodoEdit {
            completed: false,
            ..edit
        };
        let mut cal = parse(&ics).unwrap();
        edit_todo(&mut cal, &reopen, now);
        let ics = cal.to_ics();
        assert!(!ics.contains("\r\nCOMPLETED:"));
        assert!(!todo(&parse(&ics).unwrap()).unwrap().completed);
    }

    #[test]
    fn edit_event_rewrites_only_what_changed() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:e1\r\nDTSTART;TZID=Europe/Paris:20261213T090000\r\nDURATION:PT2H\r\nSUMMARY:Work · Deep work\r\nLOCATION:Office\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 7, 0, 0).unwrap();
        let start = Utc.with_ymd_and_hms(2026, 12, 13, 8, 0, 0).unwrap();
        let end = Utc.with_ymd_and_hms(2026, 12, 13, 10, 0, 0).unwrap();
        // Same times: the zone-local DTSTART stays untouched.
        let mut cal = parse(ics).unwrap();
        let edit = EventEdit {
            title: "Work · Deep work".into(),
            description: "tomo: work=50".into(),
            start,
            end,
        };
        assert!(edit_event(&mut cal, &edit, now));
        let out = cal.to_ics();
        assert!(out.contains("DTSTART;TZID=Europe/Paris:20261213T090000"));
        assert!(out.contains("DESCRIPTION:tomo: work=50"));
        assert!(out.contains("LOCATION:Office"));
        // New end: written in UTC, DURATION replaced.
        let later = EventEdit {
            end: end + Duration::minutes(30),
            ..edit
        };
        let mut cal = parse(&out).unwrap();
        edit_event(&mut cal, &later, now);
        let out = cal.to_ics();
        assert!(out.contains("DTEND:20261213T103000Z"));
        assert!(!out.contains("DURATION"));
        assert!(out.contains("SEQUENCE:1"));
        let inst = event_instances(&parse(&out).unwrap(), start, end + Duration::hours(1));
        assert_eq!(inst[0].end, later.end);
    }

    #[test]
    fn new_items_parse_back() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 7, 0, 0).unwrap();
        let start = Utc.with_ymd_and_hms(2026, 12, 13, 8, 0, 0).unwrap();
        let ics = new_event(
            "u1",
            &EventEdit {
                title: "Thesis · Writing".into(),
                description: "tomo:".into(),
                start,
                end: start + Duration::hours(2),
            },
            now,
        );
        let inst = event_instances(&parse(&ics).unwrap(), start, start + Duration::hours(3));
        assert_eq!(inst[0].summary, "Thesis · Writing");
        assert_eq!(inst[0].description, "tomo:");
        let ics = new_todo(
            "u2",
            &TodoEdit {
                title: "Call the landlord".into(),
                description: String::new(),
                due: NaiveDate::from_ymd_opt(2026, 12, 13),
                completed: false,
                pomodoros: PomoCount::default(),
            },
            now,
        );
        let t = todo(&parse(&ics).unwrap()).unwrap();
        assert_eq!(t.uid, "u2");
        assert_eq!(t.due, NaiveDate::from_ymd_opt(2026, 12, 13));
        assert!(!t.completed);
    }
}
