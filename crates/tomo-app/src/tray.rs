//! Tray icon (desktop): status in the tooltip and menu (and next to the icon
//! in the macOS menu bar), with start or pause, skip, mini window, open and
//! quit. Built on Slint's `SystemTrayIcon` (ui/tray.slint).

use crate::with_app;

/// What the tray shows; rebuilt from the glance on every tick.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayState {
    /// `18:42` while a phase runs or is held, else empty.
    pub label: String,
    /// `Focus · 18:42 left · Deep work` (menu header and tooltip).
    pub status: String,
    pub running: bool,
}

impl TrayState {
    pub fn from_glance(g: &tomo_core::Glance) -> Self {
        let phase = match g.phase {
            tomo_core::Phase::Focus => "Focus",
            tomo_core::Phase::Short => "Short break",
            tomo_core::Phase::Long => "Long break",
        };
        let what = g.task.as_deref().unwrap_or(&g.context);
        let status = if g.held {
            format!("Paused for a meeting · {what}")
        } else if g.running {
            format!("{phase} · {} left · {what}", g.time)
        } else {
            format!("{phase} · paused at {}", g.time)
        };
        Self {
            label: if g.running || g.held {
                g.time.clone()
            } else {
                String::new()
            },
            status,
            running: g.running,
        }
    }
}

/// The tray icon and its menu (Slint `SystemTrayIcon`). Desktop only.
#[cfg_attr(target_os = "android", allow(dead_code))]
pub struct Tray {
    ui: crate::TomoTray,
    last: TrayState,
}

#[cfg_attr(target_os = "android", allow(dead_code))]
impl Tray {
    /// `None` when the platform has no tray.
    pub fn new() -> Option<Self> {
        let ui = crate::TomoTray::new().ok()?;
        ui.on_toggle(|| {
            with_app(|a| a.toggle());
        });
        ui.on_skip(|| {
            with_app(|a| a.skip());
        });
        ui.on_open_mini(|| {
            with_app(|a| a.open_mini());
        });
        ui.on_open_main(|| {
            with_app(|a| a.open_main());
        });
        ui.on_quit(|| {
            let _ = slint::quit_event_loop();
        });
        ui.show().ok()?;
        Some(Self {
            ui,
            last: TrayState::default(),
        })
    }

    pub fn update(&mut self, state: TrayState) {
        if state == self.last {
            return;
        }
        self.ui.set_status(state.status.as_str().into());
        self.ui.set_label(state.label.as_str().into());
        self.ui.set_running(state.running);
        self.last = state;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use tomo_core::{Glance, Phase};

    fn glance(running: bool, held: bool) -> Glance {
        Glance {
            phase: Phase::Focus,
            running,
            held,
            ends_at: running.then(Utc::now),
            time: "18:42".into(),
            task: None,
            context: "Deep work block · until 11:00".into(),
            items: Vec::new(),
            alarms: Vec::new(),
        }
    }

    #[test]
    fn state_follows_the_timer() {
        let s = TrayState::from_glance(&glance(true, false));
        assert_eq!(s.label, "18:42");
        assert_eq!(
            s.status,
            "Focus · 18:42 left · Deep work block · until 11:00"
        );
        assert!(s.running);
        let s = TrayState::from_glance(&glance(false, false));
        assert_eq!(
            (s.label.as_str(), s.status.as_str()),
            ("", "Focus · paused at 18:42")
        );
        let s = TrayState::from_glance(&glance(false, true));
        assert_eq!(s.label, "18:42");
        assert!(s.status.starts_with("Paused for a meeting"));
    }
}
