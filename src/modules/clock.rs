use std::any::Any;

use jiff::tz::TimeZone;
use jiff::ZonedDateTime as Zoned;
use serde_json::Value;

use super::base::LabelBase;
use super::{Cx, Module, Msg, PEv, Sender};
use crate::markup::escape;
use crate::services::watch::{self, WallTimer, Waker};
use crate::ui::{NodeId, Ui};

/// `clock`: waybar-style `{:%strftime}` formats with an optional time zone. When
/// `active-app-id` is set, the label gets the `active` class while a window with that
/// app id is open (e.g. a calendar popup launched by `on-click`).
pub struct Clock {
    id: u64,
    base: LabelBase,
    tz: TimeZone,
    interval: u64,
    active_app_id: Option<String>,
    active: bool,
    tx: Sender,
    waker: Option<Waker>,
}

/// Expands `{:fmt}` (strftime) and `{}` (default `%H:%M`) in a waybar clock format.
pub fn render(format: &str, now: &Zoned) -> String {
    let mut out = String::new();
    let mut rest = format;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let spec = &after[..end];
        let fmt = match spec.strip_prefix(':') {
            Some(f) => f,
            None if spec.is_empty() => "%H:%M",
            None => {
                out.push('{');
                out.push_str(spec);
                out.push('}');
                rest = &after[end + 1..];
                continue;
            }
        };
        out.push_str(&escape(&now.strftime(fmt).to_string()));
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

impl Clock {
    pub fn new(name: &str, cfg: Value, tx: Sender) -> Clock {
        let base = LabelBase::new(name, "clock", cfg, "{:%H:%M}");
        let tz = base
            .cfg
            .get("timezone")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .and_then(|s| TimeZone::get(s).map_err(|e| tracing::warn!(%e, s, "clock: unknown time zone")).ok())
            .unwrap_or_else(TimeZone::system);
        let interval = base.cfg.get("interval").and_then(Value::as_u64).unwrap_or(60).max(1);
        let active_app_id = base.cfg.get("active-app-id").and_then(Value::as_str).map(str::to_string);
        Clock { id: super::next_id(), base, tz, interval, active_app_id, active: false, tx, waker: Waker::new().ok() }
    }

    fn update(&mut self, ui: &mut Ui, cx: &mut Cx) {
        let now = Zoned::now().with_time_zone(self.tz.clone());
        self.base.set_markup(ui, &render(&self.base.format, &now));
        let tip = self.base.cfg.get("tooltip-format").and_then(Value::as_str).map(|f| render(f, &now));
        self.base.set_tooltip(ui, tip);
        if let Some(app) = &self.active_app_id {
            let active = cx.shared.niri.windows.values().any(|w| w.app_id.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(app)));
            if active != self.active {
                self.active = active;
                if active {
                    ui.add_class(self.base.label, "active");
                } else {
                    ui.remove_class(self.base.label, "active");
                }
            }
        }
    }

    /// Sends a tick at every multiple of `interval`, after a resume and when the clock is set.
    fn start(&self) {
        let Some(waker) = self.waker.clone() else { return };
        let (tx, id, interval) = (self.tx.clone(), self.id, self.interval.min(i32::MAX as u64) as i64);
        std::thread::Builder::new()
            .name("clock".into())
            .spawn(move || {
                let timer = match WallTimer::new() {
                    Ok(t) => t,
                    Err(e) => {
                        tracing::warn!(%e, "clock: no timer");
                        return;
                    }
                };
                while !waker.is_stopped() {
                    timer.set((Zoned::now().timestamp().as_second().div_euclid(interval) + 1) * interval);
                    if watch::wait(&waker, Some(timer.fd()), -1).fd && tx.send(Msg::Module(id, Box::new(()))).is_err() {
                        return;
                    }
                }
            })
            .ok();
    }
}

impl Module for Clock {
    fn id(&self) -> u64 {
        self.id
    }

    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx) {
        self.base.build(ui, parent, cx.module as u32 + 1);
        self.update(ui, cx);
        self.start();
    }

    fn message(&mut self, ui: &mut Ui, _msg: Box<dyn Any + Send>, cx: &mut Cx) {
        self.update(ui, cx);
    }

    fn broadcast(&mut self, ui: &mut Ui, msg: &Msg, cx: &mut Cx) {
        if matches!(msg, Msg::Niri(_) | Msg::NiriDisconnected) && self.active_app_id.is_some() {
            let was = self.active;
            let active = self.active_app_id.as_ref().is_some_and(|app| {
                cx.shared.niri.windows.values().any(|w| w.app_id.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(app)))
            });
            if active != was {
                self.update(ui, cx);
            }
        }
    }

    fn pointer(&mut self, ui: &mut Ui, _hit: Option<NodeId>, ev: &PEv, cx: &mut Cx) {
        if self.base.handle_pointer(ui, ev, cx).is_some() {
            self.update(ui, cx);
        }
    }

    fn shutdown(&mut self) {
        if let Some(w) = &self.waker {
            w.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waybar_clock_format() {
        let tz = TimeZone::get("America/New_York").unwrap();
        let t: Zoned = "2026-11-24T11:55:03-05:00[America/New_York]".parse().unwrap();
        let t = t.with_time_zone(tz);
        assert_eq!(render("{:%a %m/%d · %R %Z}", &t), "Tue 11/24 · 11:55 EST");
        assert_eq!(render("<b>{}</b>", &t), "<b>11:55</b>");
    }
}
