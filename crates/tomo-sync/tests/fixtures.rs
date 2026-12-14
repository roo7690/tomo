//! Google and Microsoft providers against recorded fixtures (AGENTS.md §9),
//! served by a local mock HTTP server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::Value;
use tomo_core::{AgendaDay, FocusSession, TimerDefaults};
use tomo_store::{Account, Collection, ProviderKind, Store};
use tomo_sync::google::Google;
use tomo_sync::http::Http;
use tomo_sync::microsoft::Graph;
use tomo_sync::provider::{RemoteCollection, Window};

#[derive(Debug, Clone)]
struct Req {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

type Handler = dyn Fn(&Req) -> (u16, String) + Send + Sync;

/// Serves requests on a background thread; returns the base URL and the log.
fn serve(handler: Box<Handler>) -> (String, Arc<Mutex<Vec<Req>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let log2 = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap_or("").to_owned();
            let path = parts.next().unwrap_or("").to_owned();
            let mut headers = Vec::new();
            let mut len = 0;
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).unwrap();
                let h = h.trim_end();
                if h.is_empty() {
                    break;
                }
                if let Some((k, v)) = h.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                    headers.push((k.to_ascii_lowercase(), v.trim().to_owned()));
                }
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            let req = Req {
                method,
                path,
                headers,
                body: String::from_utf8_lossy(&body).into_owned(),
            };
            let (status, resp) = handler(&req);
            log2.lock().unwrap().push(req);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp}",
                resp.len()
            );
        }
    });
    (base, log)
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn store_with(kind: ProviderKind, remote: &[RemoteCollection]) -> (Store, Vec<Collection>) {
    let store = Store::open_in_memory().unwrap();
    store
        .upsert_account(&Account {
            id: "a".into(),
            kind,
            name: "x".into(),
            url: String::new(),
            username: String::new(),
            last_sync: None,
            last_error: None,
        })
        .unwrap();
    let colls = remote
        .iter()
        .map(|r| {
            let c = Collection {
                id: Collection::local_id("a", &r.remote_id),
                account_id: "a".into(),
                remote_id: r.remote_id.clone(),
                name: r.name.clone(),
                kind: r.kind,
                color: r.color,
                enabled: true,
                writable: r.writable,
                sync_token: None,
                ctag: None,
            };
            store.upsert_collection(&c).unwrap();
            c
        })
        .collect();
    (store, colls)
}

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 13).unwrap()
}

fn window() -> Window {
    Window::around(DateTime::<Utc>::from_naive_utc_and_offset(
        day().and_hms_opt(12, 0, 0).unwrap(),
        Utc,
    ))
}

#[tokio::test(flavor = "current_thread")]
async fn google_pull_push_and_log() {
    let patched = Arc::new(Mutex::new(None::<String>));
    let p2 = patched.clone();
    let (base, log) = serve(Box::new(move |r: &Req| {
        let p = r.path.split('?').next().unwrap();
        match (r.method.as_str(), p) {
            ("GET", "/cal/users/me/calendarList") => (200, fixture("google/calendarList.json")),
            ("GET", "/tasks/users/@me/lists") => (200, fixture("google/tasklists.json")),
            ("GET", p) if p.ends_with("/events") => (200, fixture("google/events.json")),
            ("GET", "/tasks/lists/L1/tasks") => (200, fixture("google/tasks.json")),
            ("GET", "/tasks/lists/L1/tasks/T1") => {
                let v: Value = serde_json::from_str(&fixture("google/tasks.json")).unwrap();
                (200, v["items"][0].to_string())
            }
            ("PATCH", "/tasks/lists/L1/tasks/T1") => {
                let body: Value = serde_json::from_str(&r.body).unwrap();
                *p2.lock().unwrap() = body["notes"].as_str().map(str::to_owned);
                let mut v: Value = serde_json::from_str(&fixture("google/tasks.json")).unwrap();
                v["items"][0]["notes"] = body["notes"].clone();
                (200, v["items"][0].to_string())
            }
            ("POST", "/cal/calendars") => (200, r#"{"id":"log@group"}"#.into()),
            ("POST", p) if p.ends_with("/events") => (200, "{}".into()),
            _ => (404, "{}".into()),
        }
    }));
    let g = Google::with_endpoints(
        Http::new(),
        "tok",
        &format!("{base}/cal"),
        &format!("{base}/tasks"),
    );

    let remote = g.discover().await.unwrap();
    assert_eq!(remote.len(), 3);
    assert_eq!(remote[0].color, Some(0xFFC83D));
    assert!(remote[0].writable && !remote[1].writable);

    let (store, colls) = store_with(ProviderKind::Google, &remote);
    for c in &colls {
        g.pull(&store, c, window()).await.unwrap();
    }
    let (from, to) = (window().from, window().to);
    let events = store.events_between(from, to).unwrap();
    // Two holiday-calendar copies of the same fixture plus Work: cancelled
    // events are dropped.
    assert_eq!(
        events
            .iter()
            .filter(|e| e.title == "Work · Deep work")
            .count(),
        2
    );
    assert!(events.iter().all(|e| e.title != "Cancelled"));

    let tz = chrono::FixedOffset::east_opt(3600).unwrap();
    let tasks = store.tasks(None).unwrap();
    let agenda = AgendaDay::build(day(), &tz, &events, &tasks, &TimerDefaults::default());
    let block = agenda.blocks().next().unwrap();
    assert_eq!(block.durations.summary(), "50 / 10 · ×4");
    assert_eq!(block.tasks.len(), 1);
    assert_eq!(block.tasks[0].progress(), "1/4");
    assert!(agenda.anytime.iter().any(|t| t.task.completed));

    // Count one pomodoro locally and push: the phone's count survives.
    let t1 = tasks
        .iter()
        .find(|t| t.title == "Write the sync engine")
        .unwrap();
    store.add_pomodoro(&t1.id, false).unwrap();
    g.push_pomodoro(&store, &t1.id).await.unwrap();
    let notes = patched.lock().unwrap().clone().unwrap();
    let dev = store.device_id().unwrap();
    assert!(
        notes.starts_with("tomo: est=4 block=\"Deep work\" done=2 done_dev="),
        "{notes}"
    );
    assert!(notes.contains(&format!("{dev}:1")) && notes.contains("phone:1"));
    assert!(notes.ends_with("\nDraft"));

    let log_cal = g.create_focus_log().await.unwrap();
    let (_, lc) = store_with(ProviderKind::Google, std::slice::from_ref(&log_cal));
    let now = Utc::now();
    g.log_session(
        &lc[0],
        &FocusSession {
            id: "ABCDEF12".into(),
            start: now - Duration::minutes(25),
            end: now,
            task_id: None,
            task_title: Some("Write the sync engine".into()),
            block_title: None,
        },
    )
    .await
    .unwrap();
    let reqs = log.lock().unwrap();
    let ins = reqs.iter().rev().find(|r| r.method == "POST").unwrap();
    let body: Value = serde_json::from_str(&ins.body).unwrap();
    assert_eq!(body["transparency"], "transparent");
    assert_eq!(body["id"], "tomoabcdef12");
    assert!(
        ins.headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer tok")
    );
}

#[tokio::test(flavor = "current_thread")]
async fn graph_pull_push_and_log() {
    let (base, log) = serve(Box::new(move |r: &Req| {
        let p = r.path.split('?').next().unwrap();
        match (r.method.as_str(), p) {
            ("GET", "/me/calendars") => (200, fixture("graph/calendars.json")),
            ("GET", "/me/todo/lists") => (200, fixture("graph/lists.json")),
            ("GET", "/me/calendars/C1/calendarView") => (200, fixture("graph/calendarView.json")),
            ("GET", "/me/todo/lists/TL1/tasks") => (200, fixture("graph/tasks.json")),
            ("GET", "/me/todo/lists/TL1/tasks/MT1") => {
                let v: Value = serde_json::from_str(&fixture("graph/tasks.json")).unwrap();
                (200, v["value"][0].to_string())
            }
            ("PATCH", "/me/todo/lists/TL1/tasks/MT1") => {
                let body: Value = serde_json::from_str(&r.body).unwrap();
                let mut v: Value = serde_json::from_str(&fixture("graph/tasks.json")).unwrap();
                v["value"][0]["body"] = body["body"].clone();
                (200, v["value"][0].to_string())
            }
            ("POST", "/me/calendars") => (201, r#"{"id":"LOG"}"#.into()),
            ("POST", "/me/calendars/LOG/events") => (201, "{}".into()),
            _ => (404, "{}".into()),
        }
    }));
    let g = Graph::with_endpoint(Http::new(), "tok", &base);
    let remote = g.discover().await.unwrap();
    assert_eq!(remote.len(), 2);
    let (store, colls) = store_with(ProviderKind::Microsoft, &remote);
    for c in &colls {
        g.pull(&store, c, window()).await.unwrap();
    }
    let events = store.events_between(window().from, window().to).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].description, "tomo: work=25\nNotes");

    let tasks = store.tasks(None).unwrap();
    assert_eq!(tasks[0].notes, "tomo: est=2 block=Writing");
    let tz = chrono::FixedOffset::east_opt(0).unwrap();
    let agenda = AgendaDay::build(day(), &tz, &events, &tasks, &TimerDefaults::default());
    assert_eq!(
        agenda.blocks().next().unwrap().tasks.len(),
        1,
        "linked by block name"
    );

    store.add_pomodoro(&tasks[0].id, false).unwrap();
    g.push_pomodoro(&store, &tasks[0].id).await.unwrap();
    let after = store.task(&tasks[0].id).unwrap().unwrap();
    assert!(
        after
            .record
            .notes
            .starts_with("tomo: est=2 block=Writing done=1 done_dev=")
    );

    let lc = g.create_focus_log().await.unwrap();
    let (_, lcs) = store_with(ProviderKind::Microsoft, &[lc]);
    let now = Utc::now();
    g.log_session(
        &lcs[0],
        &FocusSession {
            id: "s1".into(),
            start: now - Duration::minutes(25),
            end: now,
            task_id: None,
            task_title: None,
            block_title: Some("Thesis · Writing".into()),
        },
    )
    .await
    .unwrap();
    let reqs = log.lock().unwrap();
    let ins = reqs.iter().rev().find(|r| r.method == "POST").unwrap();
    let body: Value = serde_json::from_str(&ins.body).unwrap();
    assert_eq!(body["showAs"], "free");
    assert_eq!(body["subject"], "Thesis · Writing");
    assert!(reqs.iter().any(|r| {
        r.headers
            .iter()
            .any(|(k, v)| k == "prefer" && v.contains("outlook.timezone"))
    }));
}

#[tokio::test(flavor = "current_thread")]
async fn rate_limit_is_retried() {
    let hits = Arc::new(Mutex::new(0));
    let h2 = hits.clone();
    let (base, _) = serve(Box::new(move |_r: &Req| {
        let mut n = h2.lock().unwrap();
        *n += 1;
        if *n == 1 {
            (429, "{}".into())
        } else {
            (200, r#"{"value":[]}"#.into())
        }
    }));
    let g = Graph::with_endpoint(Http::new(), "tok", &base);
    let started = std::time::Instant::now();
    g.discover().await.unwrap();
    assert!(*hits.lock().unwrap() >= 3);
    assert!(started.elapsed() >= std::time::Duration::from_secs(1));
}

/// Answers writes by echoing the JSON body with an id and an ETag; DELETE
/// answers 204, and ids starting with "gone" answer 404.
fn echo(id_key: &'static str, etag_key: &'static str) -> Box<Handler> {
    Box::new(move |r: &Req| {
        if r.path.contains("/gone") {
            return (404, "{}".into());
        }
        match r.method.as_str() {
            "DELETE" => (204, String::new()),
            "POST" | "PATCH" => {
                let mut v: Value = serde_json::from_str(&r.body).unwrap();
                if v.get(id_key).is_none() {
                    v[id_key] = Value::from("srv1");
                }
                v[etag_key] = Value::from("\"e2\"");
                (200, v.to_string())
            }
            _ => (404, "{}".into()),
        }
    })
}

fn local_event(coll: &Collection, remote: &str, raw: &str) -> tomo_store::StoredEvent {
    let start =
        DateTime::<Utc>::from_naive_utc_and_offset(day().and_hms_opt(9, 0, 0).unwrap(), Utc);
    tomo_store::StoredEvent {
        record: tomo_core::EventRecord {
            id: tomo_store::item_id(&coll.id, remote),
            title: "Thesis · Writing".into(),
            description: "tomo: work=45".into(),
            start,
            end: start + Duration::hours(2),
            all_day: false,
            collection: coll.name.clone(),
            color: None,
        },
        collection_id: coll.id.clone(),
        remote_id: remote.into(),
        etag: None,
        raw: raw.into(),
    }
}

fn local_task(coll: &Collection, remote: &str, raw: &str) -> tomo_store::StoredTask {
    let mut pomodoros = tomo_core::PomoCount::default();
    pomodoros.increment("dev1");
    tomo_store::StoredTask {
        record: tomo_core::TaskRecord {
            id: tomo_store::item_id(&coll.id, remote),
            title: "Outline chapter 3".into(),
            notes: "tomo: est=3".into(),
            due: Some(day()),
            project: coll.name.clone(),
            color: None,
            completed: true,
            pomodoros,
        },
        collection_id: coll.id.clone(),
        remote_id: remote.into(),
        etag: None,
        raw: raw.into(),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn google_in_app_edits() {
    use tomo_sync::provider::Pushed;
    let (base, log) = serve(echo("id", "etag"));
    let g = Google::with_endpoints(
        Http::new(),
        "tok",
        &format!("{base}/cal"),
        &format!("{base}/tasks"),
    );
    let (_, colls) = store_with(
        ProviderKind::Google,
        &[
            RemoteCollection {
                remote_id: "cal:primary".into(),
                name: "Work".into(),
                kind: tomo_store::CollectionKind::Events,
                color: None,
                writable: true,
            },
            RemoteCollection {
                remote_id: "tasks:L1".into(),
                name: "Thesis".into(),
                kind: tomo_store::CollectionKind::Tasks,
                color: None,
                writable: true,
            },
        ],
    );
    let (cal, list) = (&colls[0], &colls[1]);

    // New event: a client-chosen id makes retries idempotent.
    let rid = tomo_store::new_local_remote_id();
    let out = g
        .push_event(&local_event(cal, &rid, ""), cal, false)
        .await
        .unwrap();
    let Pushed::Saved {
        remote_id, etag, ..
    } = out
    else {
        panic!("{out:?}")
    };
    assert_eq!(remote_id, format!("tomo{}", &rid[6..]));
    assert_eq!(etag.as_deref(), Some("\"e2\""));
    // Update patches; delete of a missing event is fine.
    g.push_event(&local_event(cal, "ev1", "{}"), cal, false)
        .await
        .unwrap();
    let gone = g
        .push_event(&local_event(cal, "gone1", "{}"), cal, true)
        .await
        .unwrap();
    assert_eq!(gone, Pushed::Gone);

    // New task: completed, with the count in the notes.
    let out = g
        .push_task(
            &local_task(list, &tomo_store::new_local_remote_id(), ""),
            list,
            false,
        )
        .await
        .unwrap();
    assert!(matches!(out, Pushed::Saved { ref remote_id, .. } if remote_id == "srv1"));

    let log = log.lock().unwrap();
    let post = &log[0];
    assert_eq!(
        (post.method.as_str(), post.path.as_str()),
        ("POST", "/cal/calendars/primary/events")
    );
    let body: Value = serde_json::from_str(&post.body).unwrap();
    assert_eq!(body["description"], "tomo: work=45");
    assert_eq!(body["start"]["dateTime"], "2026-12-13T09:00:00+00:00");
    assert_eq!(
        (log[1].method.as_str(), log[1].path.as_str()),
        ("PATCH", "/cal/calendars/primary/events/ev1")
    );
    assert_eq!(log[2].method, "DELETE");
    let task: Value = serde_json::from_str(&log[3].body).unwrap();
    assert_eq!(log[3].path, "/tasks/lists/L1/tasks");
    assert_eq!(task["status"], "completed");
    assert_eq!(task["due"], "2026-12-13T00:00:00.000Z");
    assert!(task["notes"].as_str().unwrap().contains("done=1"), "{task}");
}

#[tokio::test(flavor = "current_thread")]
async fn graph_in_app_edits() {
    use tomo_sync::provider::Pushed;
    let (base, log) = serve(echo("id", "@odata.etag"));
    let g = Graph::with_endpoint(Http::new(), "tok", &base);
    let (_, colls) = store_with(
        ProviderKind::Microsoft,
        &[
            RemoteCollection {
                remote_id: "cal:C1".into(),
                name: "Calendar".into(),
                kind: tomo_store::CollectionKind::Events,
                color: None,
                writable: true,
            },
            RemoteCollection {
                remote_id: "todo:T1".into(),
                name: "Tasks".into(),
                kind: tomo_store::CollectionKind::Tasks,
                color: None,
                writable: true,
            },
        ],
    );
    let (cal, list) = (&colls[0], &colls[1]);

    let rid = tomo_store::new_local_remote_id();
    let out = g
        .push_event(&local_event(cal, &rid, ""), cal, false)
        .await
        .unwrap();
    assert!(matches!(out, Pushed::Saved { ref etag, .. } if etag.as_deref() == Some("\"e2\"")));
    // Unchanged HTML body: not sent, so its formatting survives.
    let raw = r#"{"id":"ev1","body":{"contentType":"html","content":"<p>tomo: work=45</p>"}}"#;
    g.push_event(&local_event(cal, "ev1", raw), cal, false)
        .await
        .unwrap();
    g.push_task(
        &local_task(
            list,
            "tk1",
            r#"{"id":"tk1","body":{"content":"tomo: est=3"}}"#,
        ),
        list,
        false,
    )
    .await
    .unwrap();
    g.push_task(&local_task(list, "tk2", "{}"), list, true)
        .await
        .unwrap();

    let log = log.lock().unwrap();
    let create: Value = serde_json::from_str(&log[0].body).unwrap();
    assert_eq!(log[0].path, "/me/calendars/C1/events");
    assert_eq!(create["transactionId"], format!("tomo-{}", &rid[6..]));
    assert_eq!(create["body"]["content"], "tomo: work=45");
    assert_eq!(create["start"]["timeZone"], "UTC");
    let patch: Value = serde_json::from_str(&log[1].body).unwrap();
    assert_eq!(
        (log[1].method.as_str(), log[1].path.as_str()),
        ("PATCH", "/me/events/ev1")
    );
    assert!(patch.get("body").is_none(), "{patch}");
    let task: Value = serde_json::from_str(&log[2].body).unwrap();
    assert_eq!(log[2].path, "/me/todo/lists/T1/tasks/tk1");
    assert_eq!(task["status"], "completed");
    assert!(task["body"]["content"].as_str().unwrap().contains("done=1"));
    assert_eq!(
        (log[3].method.as_str(), log[3].path.as_str()),
        ("DELETE", "/me/todo/lists/T1/tasks/tk2")
    );
}

/// A CalDAV server that answers multiget without calendar-data (seen with
/// Feishu): Tomo must fetch each resource with GET.
#[tokio::test(flavor = "current_thread")]
async fn caldav_multiget_without_data_falls_back_to_get() {
    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//x//x//EN\r\nBEGIN:VEVENT\r\n\
               UID:m1\r\nDTSTAMP:20261201T000000Z\r\nDTSTART:20261213T100000Z\r\n\
               DTEND:20261213T110000Z\r\nSUMMARY:Standup\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let (base, log) = serve(Box::new(move |r: &Req| {
        let ms = |inner: &str| {
            format!(
                r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">{inner}</d:multistatus>"#
            )
        };
        match (r.method.as_str(), r.path.as_str()) {
            ("REPORT", "/cal/") if r.body.contains("sync-collection") => (501, String::new()),
            ("PROPFIND", "/cal/") => (
                207,
                ms(
                    r#"<d:response><d:href>/cal/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
                      <d:response><d:href>/cal/m1.ics</d:href><d:propstat><d:prop><d:getetag>"e1"</d:getetag><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#,
                ),
            ),
            ("REPORT", "/cal/") => (
                207,
                ms(
                    r#"<d:response><d:href>/cal/m1.ics</d:href><d:propstat><d:prop><d:getetag>"e1"</d:getetag></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#,
                ),
            ),
            ("GET", "/cal/m1.ics") => (200, ics.to_owned()),
            _ => (404, String::new()),
        }
    }));
    let remote = RemoteCollection {
        remote_id: format!("{base}/cal/"),
        name: "Work".into(),
        kind: tomo_store::CollectionKind::Events,
        color: None,
        writable: false,
    };
    let (store, colls) = store_with(ProviderKind::CalDav, &[remote]);
    let mut dav = tomo_sync::caldav::CalDav::new(Http::new(), &base, "u", "p").unwrap();
    dav.pull(&store, &colls[0], window()).await.unwrap();
    let (from, to) = (window().from, window().to);
    let events = store.events_between(from, to).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].title, "Standup");
    assert!(
        log.lock()
            .unwrap()
            .iter()
            .any(|r| r.method == "GET" && r.path == "/cal/m1.ics")
    );
}
