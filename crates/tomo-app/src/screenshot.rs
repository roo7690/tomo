//! `tomo --screenshot <dir>`: renders every screen offscreen at 390×844 so
//! it can be checked against its design file (AGENTS.md §9). Uses demo data
//! in a temporary database; no network, no keyring, no notifications.

use std::error::Error;
use std::path::Path;
use std::rc::Rc;

use chrono::{Datelike, Duration, Local, NaiveDate, TimeZone, Timelike, Utc};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, Model, PhysicalSize, Rgb8Pixel};
use tomo_core::{EventRecord, PomoCount, TaskRecord};
use tomo_store::{
    Account, Collection, CollectionKind, ProviderKind, Settings, Store, StoredEvent, StoredTask,
    item_id,
};

use crate::{MainWindow, app, platform, with_app};

/// The first window is the main one; later ones (the mini window) get
/// their own buffer.
struct Offscreen {
    window: Rc<MinimalSoftwareWindow>,
    others: Rc<std::cell::RefCell<Vec<Rc<MinimalSoftwareWindow>>>>,
    created: std::cell::Cell<usize>,
}

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let n = self.created.get();
        self.created.set(n + 1);
        if n == 0 {
            return Ok(self.window.clone());
        }
        let w = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        self.others.borrow_mut().push(w.clone());
        Ok(w)
    }
}

/// Renders `window` at `w`×`h` into `path`.
fn render(
    window: &MinimalSoftwareWindow,
    w: u32,
    h: u32,
    path: &Path,
) -> Result<(), Box<dyn Error>> {
    window.set_size(PhysicalSize::new(w, h));
    slint::platform::update_timers_and_animations();
    window.request_redraw();
    let mut buf = vec![Rgb8Pixel { r: 0, g: 0, b: 0 }; (w * h) as usize];
    window.draw_if_needed(|r| {
        r.render(&mut buf, w as usize);
    });
    let raw: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    image::RgbImage::from_raw(w, h, raw)
        .ok_or("buffer size")?
        .save(path)?;
    println!("{}", path.display());
    Ok(())
}

const W: u32 = 390;
const H: u32 = 844;
const TITLEBAR: u32 = 36;
const SHORT: u32 = 560;

/// Sends a mouse-wheel scroll of `dy` logical pixels at the window centre.
fn scroll(window: &MinimalSoftwareWindow, dy: f32) {
    use slint::platform::WindowEvent;
    let position = slint::LogicalPosition::new(W as f32 / 2.0, SHORT as f32 / 2.0);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerScrolled {
        position,
        delta_x: 0.0,
        delta_y: -dy,
    });
    slint::platform::update_timers_and_animations();
}

fn click(window: &MinimalSoftwareWindow, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    window.dispatch_event(WindowEvent::PointerExited);
    slint::platform::update_timers_and_animations();
}

pub fn run(out: &Path) -> Result<(), Box<dyn Error>> {
    std::fs::create_dir_all(out)?;
    platform::set_quiet(true);
    let db = std::env::temp_dir().join(format!("tomo-shot-{}.sqlite3", std::process::id()));
    let _ = std::fs::remove_file(&db);
    let store = Store::open(&db)?;
    seed(&store)?;

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let others = Rc::new(std::cell::RefCell::new(Vec::new()));
    slint::platform::set_platform(Box::new(Offscreen {
        window: window.clone(),
        others: others.clone(),
        created: std::cell::Cell::new(0),
    }))
    .map_err(|e| format!("{e:?}"))?;
    window.set_size(PhysicalSize::new(W, H));

    let ui = MainWindow::new()?;
    ui.set_custom_titlebar(false);
    ui.show()?;
    let (tx, _rx) = std::sync::mpsc::channel();
    crate::APP.with(|a| *a.borrow_mut() = Some(app::App::new(&ui, store, tx, (true, true))));

    let shot_at = |name: &str, w: u32, h: u32| -> Result<(), Box<dyn Error>> {
        window.set_size(PhysicalSize::new(w, h));
        with_app(|a| {
            a.tick();
            let st = a.mascot_state();
            a.player.load_now(st);
            a.mascot_frame();
        });
        slint::platform::update_timers_and_animations();
        // Let toggle animations settle.
        std::thread::sleep(std::time::Duration::from_millis(200));
        slint::platform::update_timers_and_animations();
        render(&window, w, h, &out.join(format!("{name}.png")))
    };
    let shot = |name: &str, h: u32| shot_at(name, W, h);

    shot("timer-offer", H)?;
    with_app(|a| a.dismiss_offer());
    shot("timer-idle", H)?;
    with_app(|a| {
        a.demo_pick_task();
        a.toggle();
    });
    shot("timer-running", H)?;
    for theme in ["kitsune", "kappa", "baku", "rabbit"] {
        with_app(|a| a.set_theme(theme));
        shot(&format!("theme-{theme}"), H)?;
    }
    with_app(|a| a.set_theme("tanuki"));

    ui.set_tab(1);
    shot("agenda-day", H)?;
    ui.set_agenda_view(1);
    with_app(|a| a.select_day(&(Local::now().date_naive() + Duration::days(2)).to_string()));
    shot("agenda-overview", H)?;
    with_app(|a| a.select_day(&Local::now().date_naive().to_string()));
    shot("agenda-overview-today", H)?;
    ui.set_overview_filter(2);
    shot("agenda-overview-meetings", H)?;
    ui.set_overview_filter(0);

    ui.set_tab(2);
    with_app(|a| {
        a.support_url = "https://buymeacoffee.com/example".into();
        a.refresh_settings();
    });
    shot("settings", H)?;
    ui.set_settings_page(1);
    shot("settings-accounts", H)?;
    ui.set_expanded_account("g".into());
    shot("settings-account-remove", H)?;
    ui.set_expanded_account("".into());
    ui.set_settings_page(2);
    shot("settings-timer-defaults", H)?;
    ui.set_settings_page(3);
    shot("settings-companion", H)?;
    ui.set_settings_page(0);
    with_app(|a| a.add_account_choose(1));
    shot("add-account", H)?;
    with_app(|a| a.add_account_choose(5));
    shot("add-account-more", H)?;
    with_app(|a| a.add_account_preset("icloud"));
    shot("add-account-icloud", H)?;
    with_app(|a| a.cancel_sign_in());

    // Planning without an agent.
    ui.set_tab(1);
    ui.set_agenda_view(0);
    ui.set_new_item_open(true);
    shot("new-item", H)?;
    ui.set_new_item_open(false);
    with_app(|a| a.new_item(0, ""));
    ui.set_edit_title("Reading".into());
    with_app(|a| {
        a.editor_toggle("custom", true);
        a.editor_set("work", 45);
    });
    shot("editor-new-block", H)?;
    // Narrow window: the sheet must fit, nothing may overflow.
    shot_at("narrow-editor-new-block", 340, H)?;
    // Open the calendar list (the row under the two fields), then close it.
    window.set_size(PhysicalSize::new(W, H));
    click(&window, 190.0, 320.0);
    shot("editor-calendar-list", H)?;
    click(&window, 190.0, 320.0);
    // Push it to an evening slot clear of the demo blocks, then save.
    with_app(|a| {
        for _ in 0..40 {
            a.editor_step("start", 1);
        }
    });
    with_app(|a| a.editor_save());
    let added = ui.get_editor();
    if added.open {
        return Err(format!("block not saved: {}", added.error).into());
    }
    with_app(|a| a.new_item(1, ""));
    ui.set_edit_title("Skim two papers".into());
    with_app(|a| {
        a.editor_set("est", 2);
        // Rotate to the new block.
        while !ui.get_editor().block.contains("Reading") {
            a.editor_step("block", 1);
        }
    });
    shot("editor-new-task", H)?;
    with_app(|a| a.editor_pick("day", 6));
    shot("editor-new-task-saturday", H)?;
    with_app(|a| {
        a.editor_pick(
            "day",
            Local::now().date_naive().weekday().num_days_from_sunday() as i32,
        );
        // Back on today: pick the new block again.
        while !ui.get_editor().block.contains("Reading") {
            a.editor_step("block", 1);
        }
    });
    with_app(|a| a.editor_save());
    let in_block = ui.get_day().entries.iter().any(|e| {
        e.title.contains("Reading") && e.tasks.iter().any(|t| t.title == "Skim two papers")
    });
    if !in_block {
        return Err("new task is not inside the new block".into());
    }
    shot("agenda-day-edited", H)?;
    with_app(|a| a.demo_pick_task());
    with_app(|a| a.edit_current_task());
    shot("editor-edit-task", H)?;
    with_app(|a| a.editor_close());
    with_app(|a| a.edit_current_block());
    shot("editor-edit-block", H)?;
    with_app(|a| a.editor_close());

    ui.set_tab(0);
    shot_at("narrow-timer", 340, H)?;

    // A meeting now, inside the running block: the timer is held, play
    // focuses through it, and the meeting stays on screen.
    let now = Utc::now();
    let cid = Collection::local_id("nc", "work");
    Store::open(&db)?.upsert_event(&StoredEvent {
        record: EventRecord {
            id: item_id(&cid, "meeting-now"),
            title: "Client call".into(),
            description: String::new(),
            start: now - Duration::minutes(5),
            end: now + Duration::minutes(25),
            all_day: false,
            collection: "Work".into(),
            color: Some(0xFFC83D),
        },
        collection_id: cid,
        remote_id: "meeting-now".into(),
        etag: None,
        raw: String::new(),
    })?;
    with_app(|a| a.reload());
    shot("timer-meeting-held", H)?;
    with_app(|a| a.toggle());
    shot("timer-meeting-focus", H)?;
    let still = ui.get_timer();
    if !still.running || still.meeting_note.is_empty() {
        return Err("play during a meeting must run and keep the meeting shown".into());
    }

    // Mini window (desktop), running through the meeting, then paused.
    let mini = crate::MiniWindow::new()?;
    with_app(|a| a.set_mini(&mini));
    mini.show()?;
    let mini_window = others.borrow().last().cloned().ok_or("mini window")?;
    let mini_shot = |name: &str, w: u32, h: u32| -> Result<(), Box<dyn Error>> {
        with_app(|a| a.tick());
        render(&mini_window, w, h, &out.join(format!("{name}.png")))
    };
    // Running: the companion replaces the agenda.
    with_app(|a| a.tick());
    for _ in 0..3 {
        with_app(|a| a.mascot_frame());
    }
    mini_shot("mini-running", 300, 420)?;
    if !mini.get_view().running || !mini.get_show_mascot() || mini.get_mascot().size().width == 0 {
        return Err("a running session must show the mascot in the mini window".into());
    }
    // A manual swap shows today's agenda until the timer stops.
    with_app(|a| a.mini_swap());
    mini_shot("mini-running-agenda", 300, 420)?;
    if mini.get_show_mascot() || mini.get_view().items.row_count() == 0 {
        return Err("swapping must bring today's agenda back".into());
    }
    with_app(|a| a.toggle());
    mini_shot("mini-paused-small", 260, 200)?;
    if mini.get_show_mascot() {
        return Err("a paused timer shows the agenda".into());
    }
    with_app(|a| a.toggle());
    mini.hide()?;
    ui.show()?;
    with_app(|a| a.toggle());
    with_app(|a| a.demo_cycle());
    shot("long-break", H)?;

    // Short window: content must scroll, not clip (wheel over the list).
    ui.set_tab(1);
    ui.set_agenda_view(0);
    shot("short-agenda-day", SHORT)?;
    scroll(&window, 300.0);
    shot("short-agenda-day-scrolled", SHORT)?;
    ui.set_tab(0);
    shot("short-timer", SHORT)?;
    scroll(&window, 300.0);
    shot("short-timer-scrolled", SHORT)?;
    ui.set_tab(2);
    shot("short-settings", SHORT)?;
    scroll(&window, 600.0);
    shot("short-settings-scrolled", SHORT)?;
    ui.set_tab(0);

    ui.set_custom_titlebar(true);
    shot("desktop-titlebar", H + TITLEBAR)?;

    crate::APP.with(|a| a.borrow_mut().take());
    let _ = std::fs::remove_file(&db);
    Ok(())
}

/// Demo agenda shaped like the design files, placed around the current time.
fn seed(store: &Store) -> Result<(), Box<dyn Error>> {
    let now = Utc::now();
    let today = Local::now().date_naive();
    let local = |d: NaiveDate, h: u32, m: u32| {
        Local
            .from_local_datetime(&d.and_hms_opt(h, m, 0).expect("valid"))
            .earliest()
            .expect("local time")
            .with_timezone(&Utc)
    };
    let hour = Local::now().hour().clamp(1, 17);

    for (id, kind, name) in [
        ("nc", ProviderKind::CalDav, "Nextcloud"),
        ("g", ProviderKind::Google, "alex.martin@example.com"),
    ] {
        store.upsert_account(&Account {
            id: id.into(),
            kind,
            name: name.into(),
            url: String::new(),
            username: String::new(),
            last_sync: Some(now - Duration::minutes(if id == "nc" { 2 } else { 1 })),
            last_error: None,
        })?;
    }
    let colls = [
        ("nc", "work", "Work", CollectionKind::Events, 0xFFC83D),
        ("nc", "thesis", "Thesis", CollectionKind::Events, 0x8FA8FF),
        ("g", "log", "Focus log", CollectionKind::Events, 0x7BC8A4),
        (
            "nc",
            "worktasks",
            "Work tasks",
            CollectionKind::Tasks,
            0xFFC83D,
        ),
        ("g", "mytasks", "My Tasks", CollectionKind::Tasks, 0x8FA8FF),
        ("g", "home", "Home", CollectionKind::Tasks, 0x7BC8A4),
    ];
    for (acc, rid, name, kind, color) in colls {
        store.upsert_collection(&Collection {
            id: Collection::local_id(acc, rid),
            account_id: acc.into(),
            remote_id: rid.into(),
            name: name.into(),
            kind,
            color: Some(color),
            enabled: true,
            writable: true,
            sync_token: None,
            ctag: None,
        })?;
    }
    store.save_settings(&Settings {
        focus_log: Some(Collection::local_id("g", "log")),
        ..Settings::default()
    })?;

    let coll = |acc: &str, rid: &str| Collection::local_id(acc, rid);
    let mut n = 0;
    let mut event = |acc: &str,
                     rid: &str,
                     name: &str,
                     color: u32,
                     title: &str,
                     desc: &str,
                     d: NaiveDate,
                     s: (u32, u32),
                     e: (u32, u32)| {
        n += 1;
        let cid = coll(acc, rid);
        store.upsert_event(&StoredEvent {
            record: EventRecord {
                id: item_id(&cid, &format!("e{n}")),
                title: title.into(),
                description: desc.into(),
                start: local(d, s.0, s.1),
                end: local(d, e.0, e.1),
                all_day: false,
                collection: name.into(),
                color: Some(color),
            },
            collection_id: cid,
            remote_id: format!("e{n}"),
            etag: None,
            raw: String::new(),
        })
    };
    event(
        "nc",
        "work",
        "Work",
        0xFFC83D,
        "Work · Deep work",
        "tomo: work=50 short=10 long=20 rounds=4",
        today,
        (hour - 1, 0),
        (hour + 1, 30),
    )?;
    event(
        "nc",
        "work",
        "Work",
        0xFFC83D,
        "Standup",
        "",
        today,
        (hour + 1, 30),
        (hour + 1, 45),
    )?;
    event(
        "nc",
        "thesis",
        "Thesis",
        0x8FA8FF,
        "Thesis · Writing",
        "tomo:",
        today,
        (hour + 4, 0),
        (hour + 6, 0),
    )?;
    for k in [1i64, 2, 3, 6, 7, 8, 9, 13, 14, 15] {
        let d = today + Duration::days(k);
        event(
            "nc",
            "work",
            "Work",
            0xFFC83D,
            "Work · Deep work",
            "tomo: work=50 short=10",
            d,
            (9, 0),
            (11, 30),
        )?;
        if k % 2 == 0 {
            event(
                "nc",
                "thesis",
                "Thesis",
                0x8FA8FF,
                "Thesis · Reading",
                "tomo:",
                d,
                (14, 0),
                (15, 0),
            )?;
        }
    }

    let mut t = 0;
    let mut task = |acc: &str,
                    rid: &str,
                    project: &str,
                    color: u32,
                    title: &str,
                    notes: &str,
                    due: NaiveDate,
                    done: u32,
                    completed: bool| {
        t += 1;
        let cid = coll(acc, rid);
        let mut pomo = PomoCount::default();
        for _ in 0..done {
            pomo.increment("demo");
        }
        store.upsert_task(&StoredTask {
            record: TaskRecord {
                id: item_id(&cid, &format!("t{t}")),
                title: title.into(),
                notes: notes.into(),
                due: Some(due),
                project: project.into(),
                color: Some(color),
                completed,
                pomodoros: pomo,
            },
            collection_id: cid,
            remote_id: format!("t{t}"),
            etag: None,
            raw: String::new(),
        })
    };
    task(
        "nc",
        "worktasks",
        "Work",
        0xFFC83D,
        "Write the sync engine",
        "tomo: est=4 block=\"Deep work\"",
        today,
        2,
        false,
    )?;
    task(
        "nc",
        "worktasks",
        "Work",
        0xFFC83D,
        "Fix ETag conflict on 412",
        "tomo: est=1 block=\"Deep work\"",
        today,
        0,
        false,
    )?;
    task(
        "g",
        "mytasks",
        "Thesis",
        0x8FA8FF,
        "Read RFC 6578 notes",
        "tomo: est=2 block=Writing",
        today,
        0,
        false,
    )?;
    task(
        "g",
        "home",
        "Home",
        0x7BC8A4,
        "Call the landlord",
        "tomo: est=1",
        today,
        0,
        false,
    )?;
    task(
        "g",
        "home",
        "Home",
        0x7BC8A4,
        "Groceries for the week",
        "tomo: est=1",
        today,
        1,
        true,
    )?;
    task(
        "nc",
        "worktasks",
        "Work",
        0xFFC83D,
        "Android alarm plugin",
        "tomo: est=3",
        today + Duration::days(4),
        0,
        false,
    )?;
    task(
        "g",
        "mytasks",
        "Thesis",
        0x8FA8FF,
        "Chapter 3 outline",
        "tomo: est=4",
        today + Duration::days(5),
        0,
        false,
    )?;
    task(
        "nc",
        "worktasks",
        "Work",
        0xFFC83D,
        "Review the merge rules",
        "tomo: est=2 block=\"Deep work\"",
        today + Duration::days(2),
        0,
        false,
    )?;
    store.add_notice(
        "1 conflict merged: server kept the title, pomodoro count combined from both devices.",
        now,
    )?;
    Ok(())
}
