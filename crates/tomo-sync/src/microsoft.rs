//! Microsoft Graph provider: Outlook calendar and To Do (AGENTS.md §8).
//!
//! Events come from `calendarView`, which expands recurrences. Bodies are
//! requested as text; the `tomo:` line is the first line of `body.content`.

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use tomo_core::{EventRecord, FocusSession, TaskRecord};
use tomo_store::{
    Collection, CollectionKind, LOCAL_PREFIX, Store, StoredEvent, StoredTask, item_id,
};

use crate::Error;
use crate::google::saved;
use crate::http::{Auth, Http};
use crate::notes;
use crate::provider::{
    FOCUS_LOG, PullStats, Pushed, RemoteCollection, Window, notes_with_counts, parse_color,
};

const ETAG: &str = "@odata.etag";

pub const GRAPH: &str = "https://graph.microsoft.com/v1.0";

const CAL_PREFIX: &str = "cal:";
const TODO_PREFIX: &str = "todo:";

pub struct Graph {
    http: Http,
    auth: Auth,
    api: String,
}

#[derive(Deserialize)]
struct List<T> {
    #[serde(default = "Vec::new")]
    value: Vec<T>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Calendar {
    id: String,
    name: String,
    hex_color: Option<String>,
    #[serde(default = "yes")]
    can_edit: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TodoList {
    id: String,
    display_name: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GraphTime {
    date_time: String,
}

#[derive(Deserialize, Default)]
struct Body {
    #[serde(default)]
    content: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GEvent {
    id: String,
    subject: Option<String>,
    #[serde(default)]
    body: Body,
    #[serde(default)]
    start: GraphTime,
    #[serde(default)]
    end: GraphTime,
    #[serde(default)]
    is_all_day: bool,
    #[serde(default)]
    is_cancelled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GTask {
    id: String,
    title: Option<String>,
    #[serde(default)]
    body: Body,
    due_date_time: Option<GraphTime>,
    status: Option<String>,
    #[serde(rename = "@odata.etag")]
    etag: Option<String>,
}

/// Graph returns `2026-12-13T09:00:00.0000000` in the zone asked for (UTC).
fn parse_utc(s: &str) -> Option<DateTime<Utc>> {
    let s = s.get(..19)?;
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
        .ok()
        .map(|n| n.and_utc())
}

fn enc(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// HTML bodies (older items) are reduced to text so the first line is read.
fn body_text(b: &Body) -> String {
    if !b.content.trim_start().starts_with('<') {
        return b.content.replace("\r\n", "\n");
    }
    let mut out = String::new();
    let mut in_tag = false;
    let mut tag = String::new();
    for c in b.content.chars() {
        match c {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' => {
                in_tag = false;
                let t = tag.to_ascii_lowercase();
                if t.starts_with("br") || t.starts_with("/p") || t.starts_with("/div") {
                    out.push('\n');
                }
            }
            c if in_tag => tag.push(c),
            c => out.push(c),
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .trim()
        .to_owned()
}

impl Graph {
    pub fn new(http: Http, access_token: &str) -> Self {
        Self::with_endpoint(http, access_token, GRAPH)
    }

    pub fn with_endpoint(http: Http, access_token: &str, api: &str) -> Self {
        Self {
            http,
            auth: Auth::Bearer(access_token.to_owned()),
            api: api.trim_end_matches('/').to_owned(),
        }
    }

    async fn call(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> Result<crate::http::Response, Error> {
        let resp = self
            .http
            .send(|| {
                let rb = self.http.request(method.clone(), url, &self.auth).header(
                    "Prefer",
                    "outlook.timezone=\"UTC\", outlook.body-content-type=\"text\"",
                );
                match body {
                    Some(b) => rb.json(b),
                    None => rb,
                }
            })
            .await?;
        if resp.status == StatusCode::UNAUTHORIZED {
            return Err(Error::Auth("Microsoft token rejected".into()));
        }
        Ok(resp)
    }

    async fn pages<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<Vec<T>, Error> {
        let mut out = Vec::new();
        let mut next = Some(url.to_owned());
        while let Some(u) = next {
            let page: List<T> = self.call(Method::GET, &u, None).await?.ok()?.json()?;
            out.extend(page.value);
            next = page.next;
        }
        Ok(out)
    }

    pub async fn discover(&self) -> Result<Vec<RemoteCollection>, Error> {
        let cals: Vec<Calendar> = self
            .pages(&format!("{}/me/calendars?$top=100", self.api))
            .await?;
        let lists: Vec<TodoList> = self.pages(&format!("{}/me/todo/lists", self.api)).await?;
        let mut out: Vec<RemoteCollection> = cals
            .into_iter()
            .map(|c| RemoteCollection {
                remote_id: format!("{CAL_PREFIX}{}", c.id),
                name: c.name,
                kind: CollectionKind::Events,
                color: c.hex_color.as_deref().and_then(parse_color),
                writable: c.can_edit,
            })
            .collect();
        out.extend(lists.into_iter().map(|l| RemoteCollection {
            remote_id: format!("{TODO_PREFIX}{}", l.id),
            name: l.display_name,
            kind: CollectionKind::Tasks,
            color: None,
            writable: true,
        }));
        Ok(out)
    }

    pub async fn pull(
        &self,
        store: &Store,
        coll: &Collection,
        window: Window,
    ) -> Result<PullStats, Error> {
        if let Some(id) = coll.remote_id.strip_prefix(CAL_PREFIX) {
            self.pull_events(store, coll, id, window).await
        } else if let Some(id) = coll.remote_id.strip_prefix(TODO_PREFIX) {
            self.pull_tasks(store, coll, id).await
        } else {
            Ok(PullStats::default())
        }
    }

    async fn pull_events(
        &self,
        store: &Store,
        coll: &Collection,
        cal: &str,
        w: Window,
    ) -> Result<PullStats, Error> {
        let url = format!(
            "{}/me/calendars/{}/calendarView?startDateTime={}&endDateTime={}&$top=500&$select=id,subject,body,start,end,isAllDay,isCancelled",
            self.api,
            enc(cal),
            enc(&w.from.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
            enc(&w.to.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
        );
        let events: Vec<Value> = self.pages(&url).await?;
        store.clear_collection_items(&coll.id)?;
        let mut stats = PullStats::default();
        for raw in events {
            let Ok(e) = serde_json::from_value::<GEvent>(raw.clone()) else {
                continue;
            };
            if e.is_cancelled {
                continue;
            }
            let (Some(start), Some(end)) =
                (parse_utc(&e.start.date_time), parse_utc(&e.end.date_time))
            else {
                continue;
            };
            store.upsert_event(&StoredEvent {
                record: EventRecord {
                    id: item_id(&coll.id, &e.id),
                    title: e.subject.clone().unwrap_or_default(),
                    description: body_text(&e.body),
                    start,
                    end: end.max(start),
                    all_day: e.is_all_day,
                    collection: coll.name.clone(),
                    color: coll.color,
                },
                collection_id: coll.id.clone(),
                remote_id: e.id,
                etag: raw
                    .get("@odata.etag")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                raw: raw.to_string(),
            })?;
            stats.changed += 1;
        }
        Ok(stats)
    }

    async fn pull_tasks(
        &self,
        store: &Store,
        coll: &Collection,
        list: &str,
    ) -> Result<PullStats, Error> {
        let url = format!("{}/me/todo/lists/{}/tasks?$top=100", self.api, enc(list));
        let tasks: Vec<Value> = self.pages(&url).await?;
        let mut stats = PullStats::default();
        let mut seen = Vec::new();
        for raw in tasks {
            let Ok(t) = serde_json::from_value::<GTask>(raw.clone()) else {
                continue;
            };
            seen.push(t.id.clone());
            stats += store_task(store, coll, &t, &raw)?;
        }
        for (rid, _) in store.resources(&coll.id)? {
            if !seen.contains(&rid) {
                store.delete_remote(&coll.id, &rid)?;
                stats.deleted += 1;
            }
        }
        Ok(stats)
    }

    pub async fn push_pomodoro(&self, store: &Store, task_id: &str) -> Result<bool, Error> {
        let Some(task) = store.task(task_id)? else {
            return Ok(false);
        };
        let Some(coll) = store.collection(&task.collection_id)? else {
            return Ok(false);
        };
        let Some(list) = coll.remote_id.strip_prefix(TODO_PREFIX) else {
            return Ok(false);
        };
        let url = format!(
            "{}/me/todo/lists/{}/tasks/{}",
            self.api,
            enc(list),
            enc(&task.remote_id)
        );

        let resp = self.call(Method::GET, &url, None).await?;
        if resp.status == StatusCode::NOT_FOUND {
            store.delete_remote(&coll.id, &task.remote_id)?;
            return Ok(false);
        }
        let raw: Value = resp.ok()?.json()?;
        let server: GTask =
            serde_json::from_value(raw.clone()).map_err(|e| Error::Parse(e.to_string()))?;
        let merge = store_task(store, &coll, &server, &raw)?;
        let Some(local) = store.task(task_id)? else {
            return Ok(false);
        };
        let server_notes = body_text(&server.body);
        let notes = notes::write_counts(&server_notes, &local.record.pomodoros);
        if notes != server_notes {
            let body = json!({ "body": { "content": notes, "contentType": "text" } });
            let raw: Value = self
                .call(Method::PATCH, &url, Some(&body))
                .await?
                .ok()?
                .json()?;
            if let Ok(t) = serde_json::from_value::<GTask>(raw.clone()) {
                store_task(store, &coll, &t, &raw)?;
            }
        }
        Ok(merge.conflicts > 0)
    }

    /// Writes an event edited in the app. The body is sent only when its
    /// text changed, so formatted (HTML) bodies are not flattened for
    /// nothing.
    pub async fn push_event(
        &self,
        e: &StoredEvent,
        coll: &Collection,
        delete: bool,
    ) -> Result<Pushed, Error> {
        let Some(cal) = coll.remote_id.strip_prefix(CAL_PREFIX) else {
            return Err(Error::Other("Not an Outlook calendar".into()));
        };
        let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%S").to_string();
        let r = &e.record;
        let mut body = json!({
            "subject": r.title,
            "start": { "dateTime": fmt(r.start), "timeZone": "UTC" },
            "end": { "dateTime": fmt(r.end), "timeZone": "UTC" },
        });
        let server_text = serde_json::from_str::<GEvent>(&e.raw)
            .map(|g| body_text(&g.body))
            .ok();
        if server_text.as_deref() != Some(r.description.as_str()) {
            body["body"] = json!({ "contentType": "text", "content": r.description });
        }
        if let Some(key) = e.remote_id.strip_prefix(LOCAL_PREFIX) {
            if delete {
                return Ok(Pushed::Gone);
            }
            // transactionId makes a retried insert idempotent.
            body["transactionId"] = json!(format!("tomo-{key}"));
            let url = format!("{}/me/calendars/{}/events", self.api, enc(cal));
            let resp = self.call(Method::POST, &url, Some(&body)).await?;
            return saved(&resp.ok()?, ETAG);
        }
        let url = format!("{}/me/events/{}", self.api, enc(&e.remote_id));
        let resp = if delete {
            self.call(Method::DELETE, &url, None).await?
        } else {
            self.call(Method::PATCH, &url, Some(&body)).await?
        };
        match resp.status {
            StatusCode::NOT_FOUND | StatusCode::GONE => Ok(Pushed::Gone),
            _ if delete => resp.ok().map(|_| Pushed::Gone),
            _ => saved(&resp.ok()?, ETAG),
        }
    }

    /// Writes a task edited in the app, with its pomodoro count in the body.
    pub async fn push_task(
        &self,
        t: &StoredTask,
        coll: &Collection,
        delete: bool,
    ) -> Result<Pushed, Error> {
        let Some(list) = coll.remote_id.strip_prefix(TODO_PREFIX) else {
            return Err(Error::Other("Not a To Do list".into()));
        };
        let r = &t.record;
        let notes = notes_with_counts(&r.notes, &r.pomodoros);
        let mut body = json!({
            "title": r.title,
            "status": if r.completed { "completed" } else { "notStarted" },
            "dueDateTime": r.due.map(|d| json!({ "dateTime": format!("{d}T00:00:00"), "timeZone": "UTC" })),
        });
        let server_text = serde_json::from_str::<GTask>(&t.raw)
            .map(|g| body_text(&g.body))
            .ok();
        if server_text.as_deref() != Some(notes.as_str()) {
            body["body"] = json!({ "contentType": "text", "content": notes });
        }
        let lists = format!("{}/me/todo/lists/{}/tasks", self.api, enc(list));
        if t.remote_id.starts_with(LOCAL_PREFIX) {
            if delete {
                return Ok(Pushed::Gone);
            }
            let resp = self.call(Method::POST, &lists, Some(&body)).await?;
            return saved(&resp.ok()?, ETAG);
        }
        let url = format!("{lists}/{}", enc(&t.remote_id));
        let resp = if delete {
            self.call(Method::DELETE, &url, None).await?
        } else {
            self.call(Method::PATCH, &url, Some(&body)).await?
        };
        match resp.status {
            StatusCode::NOT_FOUND | StatusCode::GONE => Ok(Pushed::Gone),
            _ if delete => resp.ok().map(|_| Pushed::Gone),
            _ => saved(&resp.ok()?, ETAG),
        }
    }

    pub async fn create_focus_log(&self) -> Result<RemoteCollection, Error> {
        let resp = self
            .call(
                Method::POST,
                &format!("{}/me/calendars", self.api),
                Some(&json!({ "name": FOCUS_LOG })),
            )
            .await?;
        let v: Value = resp.ok()?.json()?;
        let id = v
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Parse("calendar without id".into()))?;
        Ok(RemoteCollection {
            remote_id: format!("{CAL_PREFIX}{id}"),
            name: FOCUS_LOG.into(),
            kind: CollectionKind::Events,
            color: None,
            writable: true,
        })
    }

    /// `transactionId` makes the insert idempotent across retries.
    pub async fn log_session(&self, coll: &Collection, s: &FocusSession) -> Result<(), Error> {
        let Some(cal) = coll.remote_id.strip_prefix(CAL_PREFIX) else {
            return Err(Error::Other("Focus log is not an Outlook calendar".into()));
        };
        let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%S").to_string();
        let body = json!({
            "subject": s.title(),
            "start": { "dateTime": fmt(s.start), "timeZone": "UTC" },
            "end": { "dateTime": fmt(s.end), "timeZone": "UTC" },
            "showAs": "free",
            "isReminderOn": false,
            "transactionId": format!("tomo-{}", s.id),
        });
        self.call(
            Method::POST,
            &format!("{}/me/calendars/{}/events", self.api, enc(cal)),
            Some(&body),
        )
        .await?
        .ok()
        .map(|_| ())
    }
}

fn store_task(
    store: &Store,
    coll: &Collection,
    t: &GTask,
    raw: &Value,
) -> Result<PullStats, Error> {
    let notes = body_text(&t.body);
    let m = store.upsert_task(&StoredTask {
        record: TaskRecord {
            id: item_id(&coll.id, &t.id),
            title: t.title.clone().unwrap_or_default(),
            pomodoros: notes::read_counts(&notes),
            notes,
            due: t
                .due_date_time
                .as_ref()
                .and_then(|d| d.date_time.get(..10))
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()),
            project: coll.name.clone(),
            color: coll.color,
            completed: t.status.as_deref() == Some("completed"),
        },
        collection_id: coll.id.clone(),
        remote_id: t.id.clone(),
        etag: t.etag.clone(),
        raw: raw.to_string(),
    })?;
    Ok(PullStats {
        changed: 1,
        deleted: 0,
        conflicts: usize::from(m.conflict),
        local_ahead: usize::from(m.local_ahead),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_times() {
        let t = parse_utc("2026-12-13T09:00:00.0000000").unwrap();
        assert_eq!(t.to_rfc3339(), "2026-12-13T09:00:00+00:00");
    }

    #[test]
    fn html_body() {
        let b = Body {
            content: "<html><body><p>tomo: work=50</p><p>Agenda &amp; notes</p></body></html>"
                .into(),
        };
        assert_eq!(body_text(&b), "tomo: work=50\nAgenda & notes");
        let b = Body {
            content: "tomo: est=2\r\nmore".into(),
        };
        assert_eq!(body_text(&b), "tomo: est=2\nmore");
    }
}
