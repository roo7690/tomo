//! Tomo: a Pomodoro timer built around your agenda.

mod app;
mod colors;
mod mascot;
mod platform;
mod screenshot;
mod tray;
mod worker;

use std::cell::RefCell;
use std::time::Duration;

use slint::{ComponentHandle, Timer, TimerMode};
use tomo_store::Store;

slint::include_modules!();

thread_local! {
    pub(crate) static APP: RefCell<Option<app::App>> = const { RefCell::new(None) };
}

/// Runs `f` with the controller (UI thread only).
pub(crate) fn with_app<R>(f: impl FnOnce(&mut app::App) -> R) -> Option<R> {
    APP.with(|a| a.borrow_mut().as_mut().map(f))
}

/// Android entry point (NativeActivity, see `android/`).
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    if let Some(dir) = app.internal_data_path() {
        platform::set_data_dir(dir);
    }
    if slint::android::init(app).is_ok() {
        // Without it, accounts can't be added; the app still runs.
        let _ = platform::init_android_keyring();
        let _ = run(Vec::new());
    }
}

/// Runs Tomo; `args` as from the command line (desktop).
pub fn run(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    if args.get(1).map(String::as_str) == Some("--screenshot") {
        let dir = args.get(2).map(String::as_str).unwrap_or("screenshots");
        return screenshot::run(std::path::Path::new(dir));
    }
    let db = platform::db_path();
    let store = Store::open(&db)?;
    let apps = platform::oauth_apps();
    let oauth_ready = (apps.google.is_some(), apps.microsoft.is_some());

    let ui = MainWindow::new()?;
    // Wayland compositors pick the window icon from the .desktop file with
    // this id (packaging/linux/io.github.roo7690.Tomo.desktop).
    #[cfg(target_os = "linux")]
    let _ = slint::set_xdg_app_id("io.github.roo7690.Tomo");
    let weak = ui.as_weak();
    let worker = worker::spawn(db, apps, move |event| {
        let _ = weak.upgrade_in_event_loop(move |_| {
            with_app(|a| a.on_worker(event));
        });
    });
    APP.with(|a| *a.borrow_mut() = Some(app::App::new(&ui, store, worker, oauth_ready)));

    macro_rules! on {
        ($setter:ident, |$($arg:ident),*| $method:ident) => {
            ui.$setter(move |$($arg),*| {
                with_app(|a| a.$method($(&$arg),*));
            });
        };
        ($setter:ident, $method:ident) => {
            ui.$setter(move || {
                with_app(|a| a.$method());
            });
        };
    }
    on!(on_toggle_timer, toggle);
    on!(on_reset_timer, reset);
    on!(on_skip_phase, skip);
    on!(on_extend_break, extend);
    on!(on_accept_offer, accept_offer);
    on!(on_dismiss_offer, dismiss_offer);
    on!(on_copy_instruction, copy_instruction);
    on!(on_open_support, open_support);
    on!(on_dismiss_notice, dismiss_notice);
    on!(on_cancel_sign_in, cancel_sign_in);
    ui.on_pick_task(|id| {
        with_app(|a| a.pick_task(&id));
    });
    ui.on_month_step(|d| {
        with_app(|a| a.month_step(d));
    });
    ui.on_select_day(|k| {
        with_app(|a| a.select_day(&k));
    });
    ui.on_set_flag(|v| {
        with_app(|a| a.set_flag(v));
    });
    ui.on_set_count(|v| {
        with_app(|a| a.set_count(v));
    });
    ui.on_set_log(|v| {
        with_app(|a| a.set_log(v));
    });
    ui.on_set_collection(|id, v| {
        with_app(|a| a.set_collection(&id, v));
    });
    ui.on_set_timer_defaults(|w, s, l, r| {
        with_app(|a| a.set_timer_defaults(w, s, l, r));
    });
    ui.on_sync_now(|id| {
        with_app(|a| a.sync_now(&id));
    });
    ui.on_remove_account(|id| {
        with_app(|a| a.remove_account(&id));
    });
    ui.on_add_account_choose(|i| {
        with_app(|a| a.add_account_choose(i));
    });
    ui.on_add_account_preset(|id| {
        with_app(|a| a.add_account_preset(&id));
    });
    ui.on_connect_caldav(|u, n, p| {
        with_app(|a| a.connect_caldav(&u, &n, &p));
    });
    ui.on_new_item(|kind, day| {
        with_app(|a| a.new_item(kind, &day));
    });
    ui.on_edit_block(|id| {
        with_app(|a| a.edit_block(&id));
    });
    ui.on_edit_task(|id| {
        with_app(|a| a.edit_task(&id));
    });
    on!(on_edit_current_task, edit_current_task);
    on!(on_edit_current_block, edit_current_block);
    ui.on_editor_step(|f, d| {
        with_app(|a| a.editor_step(&f, d));
    });
    ui.on_editor_pick(|f, i| {
        with_app(|a| a.editor_pick(&f, i));
    });
    ui.on_editor_set(|f, v| {
        with_app(|a| a.editor_set(&f, v));
    });
    ui.on_editor_toggle(|f, v| {
        with_app(|a| a.editor_toggle(&f, v));
    });
    on!(on_editor_save, editor_save);
    on!(on_editor_delete, editor_delete);
    on!(on_editor_close, editor_close);
    ui.on_set_theme(|id| {
        with_app(|a| a.set_theme(&id));
    });
    #[cfg(not(target_os = "android"))]
    {
        ui.on_start_drag(|x, y| {
            with_app(|a| a.start_drag(x, y));
        });
        on!(on_toggle_maximize, toggle_maximize);
        on!(on_minimize, minimize);
        on!(on_close_window, close);
        ui.on_start_resize(|d, x, y| {
            with_app(|a| a.start_resize(d, x, y));
        });
    }
    // Mini window: same controller, its own small always-on-top window.
    #[cfg(not(target_os = "android"))]
    let mini = {
        let mini = MiniWindow::new()?;
        with_app(|a| a.set_mini(&mini));
        mini.on_toggle(|| {
            with_app(|a| a.toggle());
        });
        mini.on_swap(|| {
            with_app(|a| a.mini_swap());
        });
        mini.on_skip(|| {
            with_app(|a| a.skip());
        });
        mini.on_open_main(|| {
            with_app(|a| a.open_main());
        });
        mini.on_start_drag(|_, _| {
            with_app(|a| a.mini_drag());
        });
        on!(on_open_mini, open_mini);
        // Closing the mini window from the system brings the main one back.
        mini.window().on_close_requested(|| {
            with_app(|a| a.open_main());
            slint::CloseRequestResponse::KeepWindowShown
        });
        mini
    };
    // The loop runs until quit (see below), so closing the main window from
    // the system must end it explicitly.
    ui.window().on_close_requested(|| {
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });
    #[cfg(target_os = "android")]
    ui.set_custom_titlebar(false);
    ui.on_tab_changed(|_| {
        with_app(|a| a.tick());
    });

    // The tray needs the event loop running (macOS), so it starts on the
    // first turn of the loop.
    #[cfg(not(target_os = "android"))]
    Timer::single_shot(Duration::ZERO, || {
        let t = tray::Tray::new();
        with_app(|a| a.tray = t);
    });

    let clock = Timer::default();
    clock.start(TimerMode::Repeated, Duration::from_millis(250), || {
        with_app(|a| a.tick());
    });
    let frames = Timer::default();
    frames.start(TimerMode::Repeated, mascot::FRAME, || {
        with_app(|a| a.mascot_frame());
    });

    // Runs until quit: hiding the main window for the mini one, or into the
    // tray, must not end the app.
    ui.show()?;
    slint::run_event_loop_until_quit()?;
    #[cfg(not(target_os = "android"))]
    drop(mini);
    APP.with(|a| a.borrow_mut().take());
    Ok(())
}
