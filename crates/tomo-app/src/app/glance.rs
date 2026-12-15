//! The glance (tomo-core): what the mini window, the tray and the Android
//! home-screen widget show.

use chrono::{DateTime, Local, Utc};
use slint::{Color, ComponentHandle};
use tomo_core::glance::agenda_items;
use tomo_core::{Glance, GlanceAlarm, GlanceKind};

use super::{App, alert_text, model, s};
use crate::colors;
use crate::{MiniItem, MiniView, MiniWindow};

/// Items in the mini window list; the rest is summed up as "N more today".
pub const MINI_ITEMS: usize = 6;
/// The widget list scrolls; it gets the rest of the day, within reason.
pub const WIDGET_ITEMS: usize = 20;

fn hm(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local).format("%H:%M").to_string()
}

/// `09:00–11:00` for events, empty for tasks.
fn span(start: Option<DateTime<Utc>>, end: Option<DateTime<Utc>>) -> String {
    match (start, end) {
        (Some(a), Some(b)) => format!("{}–{}", hm(a), hm(b)),
        _ => String::new(),
    }
}

/// The colour drawn for an item: its calendar or list colour, else the
/// project's palette colour (same as the Day screen).
pub fn item_color(it: &tomo_core::GlanceItem) -> u32 {
    let c = colors::project(it.color, &it.project).accent;
    (u32::from(c.red()) << 16) | (u32::from(c.green()) << 8) | u32::from(c.blue())
}

fn rgb(c: u32) -> Color {
    Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// The mini window's view of a glance.
pub fn mini_view(g: &Glance, accent: Color) -> MiniView {
    let shown = g.items.len().min(MINI_ITEMS);
    let items: Vec<MiniItem> = g.items[..shown]
        .iter()
        .map(|it| MiniItem {
            time: s(span(it.start, it.end)),
            title: s(&it.title),
            detail: s(match it.kind {
                GlanceKind::Meeting => "Meeting".to_owned(),
                _ => it.detail.clone(),
            }),
            tint: rgb(item_color(it)),
            kind: match it.kind {
                GlanceKind::Block => 0,
                GlanceKind::Meeting => 1,
                GlanceKind::Task => 2,
            },
            now: it.now,
        })
        .collect();
    let rest = g.items.len() - shown;
    MiniView {
        phase_label: s(phase_label(g)),
        time: s(&g.time),
        running: g.running,
        held: g.held,
        context: s(g.task.clone().unwrap_or_else(|| g.context.clone())),
        accent,
        items: model(items),
        more: s(if rest > 0 {
            format!("{rest} more today")
        } else {
            String::new()
        }),
    }
}

/// `FOCUS`, `SHORT BREAK`… or `PAUSED · MEETING`.
pub fn phase_label(g: &Glance) -> String {
    if g.held {
        "PAUSED · MEETING".into()
    } else if g.running {
        g.phase.label().into()
    } else {
        format!("{} · PAUSED", g.phase.label())
    }
}

/// The glance as JSON, read by the Android home-screen widget. Times are
/// Unix milliseconds so the widget can count down on its own.
pub fn glance_json(g: &Glance, now: DateTime<Utc>) -> serde_json::Value {
    let items: Vec<serde_json::Value> = g
        .items
        .iter()
        .map(|it| {
            serde_json::json!({
                "kind": it.kind.as_str(),
                "title": it.title,
                "time": span(it.start, it.end),
                "detail": it.detail,
                "color": format!("#{:06X}", item_color(it)),
                "now": it.now,
            })
        })
        .collect();
    serde_json::json!({
        "version": 1,
        "updated": now.timestamp_millis(),
        "phase": phase_label(g),
        "running": g.running,
        "held": g.held,
        "ends_at": g.ends_at.map(|t| t.timestamp_millis()),
        "time": g.time,
        "context": g.task.clone().unwrap_or_else(|| g.context.clone()),
        "items": items,
        "alarms": g.alarms.iter().map(|a| serde_json::json!({
            "at": a.at.timestamp_millis(),
            "phase": a.next.label(),
            "title": a.title,
            "body": a.body,
        })).collect::<Vec<_>>(),
    })
}

/// What decides a rewrite of the widget file: everything but the write time
/// and, while running, the seconds (the widget counts down by itself).
pub fn widget_key(j: &serde_json::Value) -> String {
    let mut j = j.clone();
    if let Some(o) = j.as_object_mut() {
        o.remove("updated");
        if o.get("running") == Some(&serde_json::Value::Bool(true)) {
            o.remove("time");
        }
    }
    j.to_string()
}

/// Home-screen widget data, read by `android/…/GlanceWidget.kt`.
pub const WIDGET_FILE: &str = "glance.json";

impl App {
    /// Rewrites the widget file when what it shows has changed.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(crate) fn write_widget(&mut self, now: DateTime<Utc>) {
        let j = glance_json(&self.glance(now, WIDGET_ITEMS), now);
        let key = widget_key(&j);
        if self.widget_key.as_deref() == Some(key.as_str()) {
            return;
        }
        let dir = crate::platform::data_dir();
        let tmp = dir.join(format!("{WIDGET_FILE}.tmp"));
        // Write then rename, so the widget never reads half a file.
        if std::fs::write(&tmp, j.to_string()).is_ok()
            && std::fs::rename(&tmp, dir.join(WIDGET_FILE)).is_ok()
        {
            self.widget_key = Some(key);
        }
    }

    pub(crate) fn glance(&self, now: DateTime<Utc>, limit: usize) -> Glance {
        Glance {
            phase: self.timer.phase(),
            running: self.timer.is_running(),
            held: self.timer.is_held(),
            ends_at: self.timer.ends_at(),
            time: self.timer.display(now),
            task: self
                .current_task
                .as_deref()
                .and_then(|id| self.task_view(id))
                .map(|t| t.task.title),
            context: self.context_line(now),
            items: agenda_items(&self.agenda, now, limit),
            alarms: self.alarms(),
        }
    }

    /// The coming phase ends with their message. A cycle and a half is
    /// enough: the app rewrites the list whenever it runs again.
    fn alarms(&self) -> Vec<GlanceAlarm> {
        let task = self
            .current_task
            .as_deref()
            .and_then(|id| self.task_view(id))
            .map(|t| t.task.title);
        let rounds = self.timer.durations().rounds.max(1) as usize;
        self.timer
            .upcoming(rounds * 3)
            .into_iter()
            .map(|e| {
                let (title, body) =
                    alert_text(e.ended, e.next, e.next_length, e.finished, task.as_deref());
                GlanceAlarm {
                    at: e.at,
                    next: e.next,
                    title,
                    body,
                }
            })
            .collect()
    }

    pub fn set_mini(&mut self, mini: &MiniWindow) {
        self.mini = Some(mini.as_weak());
    }

    /// Swaps the mini window between today's agenda and the mascot, until
    /// a focus session next starts or ends.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub fn mini_swap(&mut self) {
        self.mini_swapped = !self.mini_swapped;
        self.refresh_mini(Utc::now());
    }

    /// The mascot while a focus session runs; the agenda when paused,
    /// stopped or on a break. A manual swap holds until that changes.
    fn mini_mascot(&mut self, g: &Glance) -> bool {
        let running = g.running && g.phase == tomo_core::Phase::Focus;
        if self.mini_running != Some(running) {
            self.mini_running = Some(running);
            self.mini_swapped = false;
        }
        running != self.mini_swapped
    }

    /// Whether the mini window is on screen with the mascot in it.
    pub(crate) fn mini_shows_mascot(&self) -> bool {
        self.mini()
            .is_some_and(|m| m.get_show_mascot() && m.window().is_visible())
    }

    fn mini(&self) -> Option<MiniWindow> {
        self.mini.as_ref().and_then(|m| m.upgrade())
    }

    pub(crate) fn refresh_mini(&mut self, now: DateTime<Utc>) {
        if let Some(m) = self.mini()
            && m.window().is_visible()
        {
            self.fill_mini(&m, now);
        }
    }

    fn fill_mini(&mut self, m: &MiniWindow, now: DateTime<Utc>) {
        let g = self.glance(now, usize::MAX);
        m.set_show_mascot(self.mini_mascot(&g));
        m.set_view(mini_view(&g, self.accent()));
        m.set_mascot_alt(self.player.alt().into());
    }

    /// Swaps the main window for the mini window.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub fn open_mini(&mut self) {
        let Some(m) = self.mini() else { return };
        self.fill_mini(&m, Utc::now());
        let _ = m.show();
        if let Some(ui) = self.ui() {
            let _ = ui.hide();
        }
    }

    /// Back to the main window.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub fn open_main(&mut self) {
        if let Some(ui) = self.ui() {
            let _ = ui.show();
            ui.window().set_minimized(false);
        }
        if let Some(m) = self.mini() {
            let _ = m.hide();
        }
    }
}

#[cfg(not(target_os = "android"))]
impl App {
    /// Moves the borderless mini window (same as the main title bar).
    pub fn mini_drag(&mut self) {
        use slint::winit_030::WinitWindowAccessor;
        if let Some(m) = self.mini() {
            m.window().with_winit_window(|w| {
                let _ = w.drag_window();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use slint::Model;
    use tomo_core::{GlanceItem, Phase};

    fn item(kind: GlanceKind, title: &str, now: bool) -> GlanceItem {
        let at = |h| Utc.with_ymd_and_hms(2026, 12, 14, h, 0, 0).unwrap();
        let timed = kind != GlanceKind::Task;
        GlanceItem {
            kind,
            title: title.into(),
            start: timed.then(|| at(9)),
            end: timed.then(|| at(10)),
            color: Some(0x8FA8FF),
            project: "Thesis".into(),
            now,
            detail: if kind == GlanceKind::Task {
                "1/3".into()
            } else {
                String::new()
            },
        }
    }

    fn glance(n: usize) -> Glance {
        let mut items = vec![
            item(GlanceKind::Block, "Deep work", true),
            item(GlanceKind::Meeting, "Standup", false),
        ];
        items.extend((0..n).map(|i| item(GlanceKind::Task, &format!("Task {i}"), false)));
        Glance {
            phase: Phase::Focus,
            running: true,
            held: false,
            ends_at: Some(Utc.with_ymd_and_hms(2026, 12, 14, 9, 25, 0).unwrap()),
            time: "18:42".into(),
            task: Some("Write intro".into()),
            context: "Deep work block · until 10:00".into(),
            items,
            alarms: vec![GlanceAlarm {
                at: Utc.with_ymd_and_hms(2026, 12, 14, 9, 25, 0).unwrap(),
                next: Phase::Short,
                title: "Focus done".into(),
                body: "Short break: 5 min.".into(),
            }],
        }
    }

    #[test]
    fn mini_view_cuts_the_list() {
        let v = mini_view(&glance(6), Color::default());
        assert_eq!(v.items.row_count(), MINI_ITEMS);
        assert_eq!(v.more, "2 more today");
        assert_eq!(v.context, "Write intro");
        assert_eq!(v.phase_label, "FOCUS");
        let meeting = v.items.row_data(1).unwrap();
        assert_eq!((meeting.kind, meeting.detail.as_str()), (1, "Meeting"));
        let task = v.items.row_data(2).unwrap();
        assert_eq!((task.time.as_str(), task.detail.as_str()), ("", "1/3"));
        assert_eq!(mini_view(&glance(0), Color::default()).more, "");
    }

    #[test]
    fn alert_wording() {
        let m = chrono::Duration::minutes;
        let t = |e, n, l, f, task| alert_text(e, n, l, f, task);
        assert_eq!(
            t(Phase::Focus, Phase::Short, m(5), false, None),
            ("Focus done".into(), "Short break: 5 min.".into())
        );
        assert_eq!(
            t(Phase::Focus, Phase::Long, m(15), false, None).0,
            "Cycle complete"
        );
        assert_eq!(
            t(
                Phase::Short,
                Phase::Focus,
                m(25),
                false,
                Some("Write intro")
            )
            .1,
            "Back to “Write intro”."
        );
        assert_eq!(
            t(Phase::Focus, Phase::Short, m(5), true, None).0,
            "Block finished"
        );
    }

    #[test]
    fn widget_rewrites_only_on_change() {
        let now = Utc.with_ymd_and_hms(2026, 12, 14, 9, 6, 18).unwrap();
        let mut g = glance(1);
        let a = widget_key(&glance_json(&g, now));
        // Running: a new second or write time is not a change.
        g.time = "18:41".into();
        let later = now + chrono::Duration::seconds(1);
        assert_eq!(widget_key(&glance_json(&g, later)), a);
        // Paused: the shown time matters.
        g.running = false;
        let paused = widget_key(&glance_json(&g, later));
        assert_ne!(paused, a);
        g.time = "18:40".into();
        assert_ne!(widget_key(&glance_json(&g, later)), paused);
    }

    #[test]
    fn json_for_the_widget() {
        let now = Utc.with_ymd_and_hms(2026, 12, 14, 9, 6, 18).unwrap();
        let mut g = glance(1);
        let j = glance_json(&g, now);
        assert_eq!(j["version"], 1);
        assert_eq!(j["ends_at"], 1_797_240_300_000_i64);
        assert_eq!(j["running"], true);
        assert_eq!(j["items"].as_array().unwrap().len(), 3);
        assert_eq!(j["items"][0]["color"], "#8FA8FF");
        assert_eq!(j["items"][1]["kind"], "meeting");
        assert_eq!(j["items"][2]["time"], "");
        assert_eq!(j["alarms"][0]["at"], 1_797_240_300_000_i64);
        assert_eq!(j["alarms"][0]["title"], "Focus done");
        assert_eq!(j["alarms"][0]["phase"], "SHORT BREAK");
        g.running = false;
        g.held = true;
        g.ends_at = None;
        let j = glance_json(&g, now);
        assert_eq!(j["phase"], "PAUSED · MEETING");
        assert!(j["ends_at"].is_null());
    }
}
