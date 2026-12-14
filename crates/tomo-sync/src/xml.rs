//! A small namespace-aware XML tree for WebDAV multistatus responses.

use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::reader::NsReader;

use crate::Error;

pub const DAV: &str = "DAV:";
pub const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
pub const CS: &str = "http://calendarserver.org/ns/";
pub const APPLE: &str = "http://apple.com/ns/ical/";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Element {
    pub ns: String,
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub text: String,
    pub children: Vec<Element>,
}

impl Element {
    pub fn is(&self, ns: &str, name: &str) -> bool {
        self.ns == ns && self.name == name
    }

    pub fn child(&self, ns: &str, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.is(ns, name))
    }

    pub fn children_named<'a>(
        &'a self,
        ns: &'a str,
        name: &'a str,
    ) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.is(ns, name))
    }

    /// First descendant (depth-first) with that name.
    pub fn find(&self, ns: &str, name: &str) -> Option<&Element> {
        self.children.iter().find_map(|c| {
            if c.is(ns, name) {
                Some(c)
            } else {
                c.find(ns, name)
            }
        })
    }

    pub fn text_of(&self, ns: &str, name: &str) -> Option<&str> {
        self.find(ns, name).map(|e| e.text.trim())
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

pub fn parse(xml: &str) -> Result<Element, Error> {
    let mut reader = NsReader::from_str(xml);
    let mut stack: Vec<Element> = vec![Element::default()];
    let err = |e: &dyn std::fmt::Display| Error::Parse(format!("XML: {e}"));
    loop {
        let (res, ev) = reader.read_resolved_event().map_err(|e| err(&e))?;
        let ns = match res {
            ResolveResult::Bound(ns) => ns.as_ref().to_owned(),
            _ => String::new(),
        };
        match ev {
            Event::Start(e) => stack.push(element(ns, &e)),
            Event::Empty(e) => {
                let el = element(ns, &e);
                stack.last_mut().expect("root").children.push(el);
            }
            Event::End(_) => {
                let el = stack.pop().expect("open element");
                stack
                    .last_mut()
                    .ok_or_else(|| err(&"unbalanced"))?
                    .children
                    .push(el);
            }
            Event::Text(t) => {
                let s = t.xml10_content();
                stack.last_mut().expect("root").text.push_str(&s);
            }
            Event::GeneralRef(r) => {
                let name = r.xml10_content();
                let s = match name.as_ref() {
                    "lt" => "<".to_owned(),
                    "gt" => ">".to_owned(),
                    "amp" => "&".to_owned(),
                    "apos" => "'".to_owned(),
                    "quot" => "\"".to_owned(),
                    other => r
                        .resolve_char_ref()
                        .ok()
                        .flatten()
                        .map(String::from)
                        .unwrap_or_else(|| format!("&{other};")),
                };
                stack.last_mut().expect("root").text.push_str(&s);
            }
            Event::CData(c) => {
                stack
                    .last_mut()
                    .expect("root")
                    .text
                    .push_str(&c.xml10_content());
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let mut root = stack.pop().ok_or_else(|| err(&"empty"))?;
    root.children.pop().ok_or_else(|| err(&"no root element"))
}

fn element(ns: String, e: &quick_xml::events::BytesStart<'_>) -> Element {
    let mut el = Element {
        ns,
        name: e.local_name().as_ref().to_owned(),
        ..Default::default()
    };
    for a in e.attributes().flatten() {
        el.attrs.push((
            a.key.local_name().as_ref().to_owned(),
            a.normalized_value(quick_xml::XmlVersion::default())
                .map(|v| v.into_owned())
                .unwrap_or_default(),
        ));
    }
    el
}

pub fn escape(s: &str) -> String {
    quick_xml::escape::escape(s).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multistatus() {
        let x = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:cal="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/cal/a%20b.ics</d:href>
    <d:propstat><d:prop><d:getetag>"1"</d:getetag>
      <cal:calendar-data>BEGIN:VCALENDAR&#13;
X:a &amp; b&lt;
END:VCALENDAR</cal:calendar-data></d:prop>
    <d:status>HTTP/1.1 200 OK</d:status></d:propstat>
  </d:response>
  <d:sync-token>tok</d:sync-token>
</d:multistatus>"#;
        let root = parse(x).unwrap();
        assert!(root.is(DAV, "multistatus"));
        let r = root.child(DAV, "response").unwrap();
        assert_eq!(r.text_of(DAV, "href"), Some("/cal/a%20b.ics"));
        assert_eq!(r.text_of(DAV, "getetag"), Some("\"1\""));
        let data = r.find(CALDAV, "calendar-data").unwrap();
        assert!(data.text.contains("X:a & b<"));
        assert!(data.text.contains("\r\n"));
        assert_eq!(root.text_of(DAV, "sync-token"), Some("tok"));
    }

    #[test]
    fn empty_elements() {
        let root =
            parse(r#"<a xmlns="DAV:"><resourcetype><collection/></resourcetype></a>"#).unwrap();
        assert!(root.find(DAV, "collection").is_some());
    }
}
