//! CalDAV integration test against a local Radicale server (AGENTS.md §9).
//!
//! Start one with `scripts/radicale.sh`, then run:
//! `TOMO_RADICALE_URL=http://127.0.0.1:5232 cargo test -p tomo-sync --test radicale`.
//! The test is skipped when the variable is unset.

use std::cell::RefCell;
use std::collections::HashMap;

use chrono::{Duration, Local, TimeZone, Utc};
use reqwest::Method;
use tomo_core::FocusSession;
use tomo_core::{EventRecord, PomoCount, TaskRecord};
use tomo_store::{
    Account, Collection, CollectionKind, ItemState, OpKind, ProviderKind, Store, StoredEvent,
    StoredTask, item_id, new_local_remote_id,
};
use tomo_sync::{ANY_ACCOUNT, Engine, OAuthApps, Secrets, password_key};

struct MemSecrets(RefCell<HashMap<String, String>>);

impl Secrets for MemSecrets {
    fn get(&self, key: &str) -> Option<String> {
        self.0.borrow().get(key).cloned()
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.0.borrow_mut().insert(key.into(), value.into());
        Ok(())
    }
    fn delete(&self, key: &str) {
        self.0.borrow_mut().remove(key);
    }
}

async fn dav(
    method: &str,
    url: &str,
    user: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> (u16, String) {
    let c = reqwest::Client::new();
    let mut rb = c
        .request(Method::from_bytes(method.as_bytes()).unwrap(), url)
        .basic_auth(user, Some("pw"))
        .body(body.to_owned());
    for (k, v) in headers {
        rb = rb.header(*k, *v);
    }
    let r = rb.send().await.unwrap();
    let s = r.status().as_u16();
    (s, r.text().await.unwrap())
}

async fn mkcal(base: &str, user: &str, path: &str, name: &str, comp: &str) {
    let body = format!(
        r#"<?xml version="1.0"?><c:mkcalendar xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:set><d:prop><d:displayname>{name}</d:displayname><c:supported-calendar-component-set><c:comp name="{comp}"/></c:supported-calendar-component-set></d:prop></d:set></c:mkcalendar>"#
    );
    let (s, b) = dav(
        "MKCALENDAR",
        &format!("{base}/{user}/{path}/"),
        user,
        &body,
        &[],
    )
    .await;
    assert_eq!(s, 201, "{b}");
}

fn local_stamp(h: u32) -> String {
    let today = Local::now().date_naive();
    Local
        .from_local_datetime(&today.and_hms_opt(h, 0, 0).unwrap())
        .earliest()
        .unwrap()
        .with_timezone(&Utc)
        .format("%Y%m%dT%H%M%SZ")
        .to_string()
}

#[tokio::test(flavor = "current_thread")]
async fn radicale_round_trip() {
    let Ok(base) = std::env::var("TOMO_RADICALE_URL") else {
        eprintln!("TOMO_RADICALE_URL not set: skipping");
        return;
    };
    let base = base.trim_end_matches('/').to_owned();
    let user = format!("u{}", Utc::now().timestamp_micros());
    // Radicale creates the principal on first authenticated request.
    dav(
        "PROPFIND",
        &format!("{base}/{user}/"),
        &user,
        "",
        &[("Depth", "0")],
    )
    .await;
    mkcal(&base, &user, "work", "Work", "VEVENT").await;
    mkcal(&base, &user, "tasks", "Work tasks", "VTODO").await;

    let today = Local::now().date_naive().format("%Y%m%d").to_string();
    let block = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VEVENT\r\nUID:b1\r\nDTSTAMP:20260101T000000Z\r\nDTSTART:{}\r\nDTEND:{}\r\nSUMMARY:Work · Deep work\r\nDESCRIPTION:tomo: work=50 short=10\\nAgenda\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        local_stamp(9),
        local_stamp(11)
    );
    let recurring = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VEVENT\r\nUID:r1\r\nDTSTAMP:20260101T000000Z\r\nDTSTART:{}\r\nDTEND:{}\r\nRRULE:FREQ=DAILY;COUNT=5\r\nSUMMARY:Standup\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        local_stamp(12),
        local_stamp(13)
    );
    let task = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VTODO\r\nUID:t1\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:Write the sync engine\r\nDESCRIPTION:tomo: est=4 block=\"Deep work\"\r\nDUE;VALUE=DATE:{today}\r\nX-KEEP-ME;X-P=\"a:b\":unchanged value\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
    );
    for (path, body) in [
        ("work/b1.ics", &block),
        ("work/r1.ics", &recurring),
        ("tasks/t1.ics", &task),
    ] {
        let (s, b) = dav(
            "PUT",
            &format!("{base}/{user}/{path}"),
            &user,
            body,
            &[("Content-Type", "text/calendar")],
        )
        .await;
        assert!(s == 201 || s == 204, "PUT {path}: {s} {b}");
    }

    let store = Store::open_in_memory().unwrap();
    let account = Account {
        id: "rad".into(),
        kind: ProviderKind::CalDav,
        name: "Radicale".into(),
        url: base.clone(),
        username: user.clone(),
        last_sync: None,
        last_error: None,
    };
    store.upsert_account(&account).unwrap();
    let secrets = MemSecrets(RefCell::new(HashMap::new()));
    secrets.set(&password_key("rad"), "pw").unwrap();
    let apps = OAuthApps::default();
    let engine = Engine::new(&store, &secrets, &apps);

    // First sync: discovery (well-known → principal → home), Focus log
    // creation, initial sync-collection.
    let report = engine.sync_account(&account, Utc::now()).await.unwrap();
    assert!(report.pulled.changed >= 3, "{report:?}");
    let names: Vec<String> = store
        .collections(None)
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert!(names.contains(&"Work".to_owned()), "{names:?}");
    assert!(names.contains(&"Focus log".to_owned()), "{names:?}");
    assert!(store.settings().unwrap().focus_log.is_some());

    let now = Utc::now();
    let events = store
        .events_between(now - Duration::days(1), now + Duration::days(7))
        .unwrap();
    assert_eq!(
        events.iter().filter(|e| e.title == "Standup").count(),
        5,
        "recurrence expanded"
    );
    assert!(
        events
            .iter()
            .any(|e| e.description.starts_with("tomo: work=50"))
    );
    let tasks = store.tasks(None).unwrap();
    assert_eq!(tasks.len(), 1);
    let task_id = tasks[0].id.clone();

    // Count two pomodoros and log a session, then push.
    store.add_pomodoro(&task_id, true).unwrap();
    store.add_pomodoro(&task_id, true).unwrap();
    let session = FocusSession {
        id: "0123abcd".into(),
        start: now - Duration::minutes(25),
        end: now,
        task_id: Some(task_id.clone()),
        task_title: Some("Write the sync engine".into()),
        block_title: Some("Work · Deep work".into()),
    };
    store.add_session(&session).unwrap();
    store
        .push_op(ANY_ACCOUNT, OpKind::LogSession, &session.id)
        .unwrap();
    let report = engine.sync_account(&account, Utc::now()).await.unwrap();
    assert_eq!(report.pushed, 2, "{report:?}");
    assert_eq!(store.pending_count().unwrap(), 0);

    let (_, server_task) = dav(
        "GET",
        &format!("{base}/{user}/tasks/t1.ics"),
        &user,
        "",
        &[],
    )
    .await;
    assert!(
        server_task.contains("X-TOMO-POMO;X-TOMO-DEVICES="),
        "{server_task}"
    );
    assert!(server_task.contains(":2\r\n") || server_task.contains(":2\n"));
    assert!(
        server_task.contains("X-KEEP-ME;X-P=\"a:b\":unchanged value"),
        "unknown property preserved"
    );

    let (s, log) = dav(
        "PROPFIND",
        &format!("{base}/{user}/tomo-focus-log/"),
        &user,
        "",
        &[("Depth", "1")],
    )
    .await;
    assert_eq!(s, 207);
    assert!(log.contains("tomo-0123abcd.ics"), "{log}");

    // Another device writes its count; we add one locally. The ETag no
    // longer matches, so the push gets 412, refetches and merges.
    let other = server_task.replace(
        &server_task[server_task.find("X-TOMO-POMO").unwrap()..]
            .split_inclusive('\n')
            .next()
            .unwrap()
            .to_owned(),
        "",
    );
    let dev = store.device_id().unwrap();
    let other = other
        .replace(
            "END:VTODO",
            &format!(
                "X-TOMO-POMO;X-TOMO-DEVICES=\"phone:3,{dev}:2\":5\r\nSUMMARY-NOTE:x\r\nEND:VTODO"
            ),
        )
        .replace("SUMMARY-NOTE:x\r\n", "")
        .replace(
            "SUMMARY:Write the sync engine",
            "SUMMARY:Write the sync engine v2",
        );
    let (s, b) = dav(
        "PUT",
        &format!("{base}/{user}/tasks/t1.ics"),
        &user,
        &other,
        &[("Content-Type", "text/calendar")],
    )
    .await;
    assert!(s == 201 || s == 204, "{s} {b}");
    store.add_pomodoro(&task_id, false).unwrap();
    store
        .push_op("rad", OpKind::TaskPomodoro, &task_id)
        .unwrap();

    let report = engine.sync_account(&account, Utc::now()).await.unwrap();
    assert!(report.conflicts >= 1, "{report:?}");
    let t = store.task(&task_id).unwrap().unwrap();
    assert_eq!(
        t.record.title, "Write the sync engine v2",
        "server text wins"
    );
    assert_eq!(t.record.pomodoros.total(), 6, "phone 3 + this device 3");
    assert!(store.latest_notice().unwrap().is_some());
    let (_, server_task) = dav(
        "GET",
        &format!("{base}/{user}/tasks/t1.ics"),
        &user,
        "",
        &[],
    )
    .await;
    assert!(server_task.contains(":6\r\n"), "{server_task}");

    // A deletion on the server reaches the store through sync-collection.
    let (s, _) = dav(
        "DELETE",
        &format!("{base}/{user}/work/b1.ics"),
        &user,
        "",
        &[],
    )
    .await;
    assert!(s == 200 || s == 204);
    let report = engine.sync_account(&account, Utc::now()).await.unwrap();
    assert!(report.pulled.deleted >= 1, "{report:?}");
    let events = store
        .events_between(now - Duration::days(1), now + Duration::days(7))
        .unwrap();
    assert!(!events.iter().any(|e| e.title == "Work · Deep work"));
}

/// Blocks and tasks made in the app (no agent): create, edit on top of a
/// server change, delete.
#[tokio::test(flavor = "current_thread")]
async fn radicale_in_app_edits() {
    let Ok(base) = std::env::var("TOMO_RADICALE_URL") else {
        eprintln!("TOMO_RADICALE_URL not set: skipping");
        return;
    };
    let base = base.trim_end_matches('/').to_owned();
    let user = format!("e{}", Utc::now().timestamp_micros());
    dav(
        "PROPFIND",
        &format!("{base}/{user}/"),
        &user,
        "",
        &[("Depth", "0")],
    )
    .await;
    mkcal(&base, &user, "work", "Work", "VEVENT").await;
    mkcal(&base, &user, "tasks", "Work tasks", "VTODO").await;

    let store = Store::open_in_memory().unwrap();
    let account = Account {
        id: "rad".into(),
        kind: ProviderKind::CalDav,
        name: "Radicale".into(),
        url: base.clone(),
        username: user.clone(),
        last_sync: None,
        last_error: None,
    };
    store.upsert_account(&account).unwrap();
    let secrets = MemSecrets(RefCell::new(HashMap::new()));
    secrets.set(&password_key("rad"), "pw").unwrap();
    let apps = OAuthApps::default();
    let engine = Engine::new(&store, &secrets, &apps);
    engine.sync_account(&account, Utc::now()).await.unwrap();

    let coll = |kind| {
        store
            .collections(Some("rad"))
            .unwrap()
            .into_iter()
            .find(|c: &Collection| c.kind == kind && c.name != "Focus log")
            .unwrap()
    };
    let (work, list) = (coll(CollectionKind::Events), coll(CollectionKind::Tasks));
    let now = Utc::now();
    let start = chrono::DateTime::from_timestamp(now.timestamp() + 3600, 0).unwrap();

    // Create a block and a task in the app.
    let rid = new_local_remote_id();
    let mut block = StoredEvent {
        record: EventRecord {
            id: item_id(&work.id, &rid),
            title: "Thesis · Writing".into(),
            description: "tomo: work=45".into(),
            start,
            end: start + Duration::hours(2),
            all_day: false,
            collection: work.name.clone(),
            color: None,
        },
        collection_id: work.id.clone(),
        remote_id: rid,
        etag: None,
        raw: String::new(),
    };
    store.save_event_local(&block).unwrap();
    let rid = new_local_remote_id();
    let task = StoredTask {
        record: TaskRecord {
            id: item_id(&list.id, &rid),
            title: "Outline chapter 3".into(),
            notes: "tomo: est=3 block=\"Writing\"".into(),
            due: Some(Local::now().date_naive()),
            project: list.name.clone(),
            color: None,
            completed: false,
            pomodoros: PomoCount::default(),
        },
        collection_id: list.id.clone(),
        remote_id: rid,
        etag: None,
        raw: String::new(),
    };
    store.save_task_local(&task).unwrap();
    let report = engine.sync_account(&account, Utc::now()).await.unwrap();
    assert_eq!(report.pushed, 2, "{report:?}");
    assert_eq!(store.pending_count().unwrap(), 0);

    let block_id = store.renamed(&block.record.id).unwrap().expect("renamed");
    let task_id = store.renamed(&task.record.id).unwrap().expect("renamed");
    let stored = store.event(&block_id).unwrap().unwrap();
    let url = format!("{base}{}", stored.remote_id);
    let (s, ics) = dav("GET", &url, &user, "", &[]).await;
    assert_eq!(s, 200);
    assert!(ics.contains("SUMMARY:Thesis · Writing"), "{ics}");
    assert!(ics.contains("DESCRIPTION:tomo: work=45"), "{ics}");
    // A second sync does not duplicate what the push created.
    engine.sync_account(&account, Utc::now()).await.unwrap();
    let all = store.events_between(now, now + Duration::days(1)).unwrap();
    assert_eq!(
        all.iter().filter(|e| e.title == "Thesis · Writing").count(),
        1
    );

    // Someone adds a location on the server; we edit the timer values.
    // The push meets 412, applies the edit to the new copy and keeps the
    // location.
    let changed = ics.replace("END:VEVENT", "LOCATION:Library\r\nEND:VEVENT");
    let (s, _) = dav(
        "PUT",
        &url,
        &user,
        &changed,
        &[("Content-Type", "text/calendar")],
    )
    .await;
    assert!(s == 201 || s == 204);
    block = store.event(&block_id).unwrap().unwrap();
    block.record.description = "tomo: work=50 short=10".into();
    block.record.end = start + Duration::minutes(150);
    store.save_event_local(&block).unwrap();
    engine.sync_account(&account, Utc::now()).await.unwrap();
    assert_eq!(store.item_state(&block_id).unwrap(), Some(ItemState::Clean));
    let (_, ics) = dav("GET", &url, &user, "", &[]).await;
    assert!(ics.contains("LOCATION:Library"), "{ics}");
    assert!(ics.contains("DESCRIPTION:tomo: work=50 short=10"), "{ics}");
    let e = store.event(&block_id).unwrap().unwrap();
    assert_eq!(e.record.end, start + Duration::minutes(150));

    // Complete the task, then delete the block.
    let mut t = store.task(&task_id).unwrap().unwrap();
    t.record.completed = true;
    store.save_task_local(&t).unwrap();
    store.delete_local(&block_id).unwrap();
    engine.sync_account(&account, Utc::now()).await.unwrap();
    let (s, _) = dav("GET", &url, &user, "", &[]).await;
    assert_eq!(s, 404, "block deleted on the server");
    assert!(store.event(&block_id).unwrap().is_none());
    let t = store.task(&task_id).unwrap().unwrap();
    assert!(t.record.completed);
    let (_, ics) = dav("GET", &format!("{base}{}", t.remote_id), &user, "", &[]).await;
    assert!(ics.contains("STATUS:COMPLETED"), "{ics}");
}
