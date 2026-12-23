use serde_json::Value;

use super::{Cx, PEv};
use crate::ui::{NodeId, Ui};

/// Shared behaviour of waybar's AModule/ALabel: an event box holding a label,
/// user click/scroll commands, smooth scroll thresholds, cursor and tooltip.
pub struct LabelBase {
    pub css_name: String,
    pub id_class: Option<String>,
    pub cfg: Value,
    pub event_box: NodeId,
    pub label: NodeId,
    pub format: String,
    pub alt: bool,
    pub tooltip_enabled: bool,
    scroll_x: f64,
    scroll_y: f64,
    extra_classes: Vec<String>,
}

pub const EVENTS: &[(u32, &str)] = &[
    (1, "on-click"),
    (2, "on-click-middle"),
    (3, "on-click-right"),
    (8, "on-click-backward"),
    (9, "on-click-forward"),
    (10, "on-click-copy"),
];

pub const RELEASE_EVENTS: &[(u32, &str)] = &[
    (1, "on-click-release"),
    (2, "on-click-middle-release"),
    (3, "on-click-right-release"),
    (8, "on-click-backward-release"),
    (9, "on-click-forward-release"),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScrollDir {
    Up,
    Down,
    Left,
    Right,
}

impl LabelBase {
    /// `name` is the config key ("bluetooth", "custom/clock", "wireplumber#microphone"),
    /// `css_name` the widget name ("bluetooth", "custom-clock").
    pub fn new(name: &str, css_name: &str, cfg: Value, default_format: &str) -> LabelBase {
        let id_class = name.split_once('#').map(|(_, id)| id.to_string());
        let format = cfg.get("format").and_then(Value::as_str).unwrap_or(default_format).to_string();
        let tooltip_enabled = cfg.get("tooltip").and_then(Value::as_bool).unwrap_or(true);
        LabelBase {
            css_name: css_name.to_string(),
            id_class,
            cfg,
            event_box: 0,
            label: 0,
            format,
            alt: false,
            tooltip_enabled,
            scroll_x: 0.0,
            scroll_y: 0.0,
            extra_classes: Vec::new(),
        }
    }

    pub fn has_user_events(&self) -> bool {
        EVENTS.iter().any(|(_, k)| self.cfg.get(*k).is_some_and(|v| v.is_string() || v.is_boolean()))
            || ["on-double-click", "on-triple-click"].iter().any(|k| self.cfg.get(*k).is_some_and(Value::is_string))
            || self.cfg.get("format-alt").is_some_and(Value::is_string)
    }

    pub fn has_scroll_events(&self) -> bool {
        ["on-scroll-up", "on-scroll-down", "on-scroll-left", "on-scroll-right"].iter().any(|k| self.cfg.get(*k).is_some_and(Value::is_string))
    }

    /// Creates `widget > label#name.module[.id]` under `parent`.
    pub fn build(&mut self, ui: &mut Ui, parent: NodeId, owner: u32) {
        let eb = ui.add_box(parent, "widget", false);
        ui.node_mut(eb).owner = owner;
        let label = ui.add_label(eb, "", true);
        ui.set_name(label, &self.css_name);
        if let Some(id) = &self.id_class {
            ui.add_class(label, id);
        }
        ui.add_class(label, "module");
        self.event_box = eb;
        self.label = label;
        self.apply_cursor(ui, self.has_user_events());
    }

    pub fn apply_cursor(&self, ui: &mut Ui, has_events: bool) {
        let ptr = match self.cfg.get("cursor") {
            Some(Value::Bool(b)) => Some(*b),
            Some(Value::String(s)) => Some(s == "pointer" || s == "hand" || s == "hand2"),
            Some(_) => None,
            None => has_events.then_some(true),
        };
        ui.node_mut(self.event_box).cursor_pointer = ptr;
    }

    pub fn set_markup(&self, ui: &mut Ui, markup: &str) {
        ui.set_text(self.label, markup);
    }

    pub fn set_tooltip(&self, ui: &mut Ui, markup: Option<String>) {
        let t = if self.tooltip_enabled { markup.filter(|s| !s.is_empty()) } else { None };
        // An open tooltip picks this up on the next pass of the main loop; the bar itself
        // looks the same, so it isn't repainted.
        ui.node_mut(self.label).tooltip = t;
    }

    pub fn set_visible(&self, ui: &mut Ui, v: bool) {
        ui.set_visible(self.event_box, v);
    }

    /// Replaces the dynamic classes on the label.
    pub fn set_classes(&mut self, ui: &mut Ui, classes: &[String]) {
        if self.extra_classes == classes && classes.iter().all(|c| ui.has_class(self.label, c)) {
            return;
        }
        for c in std::mem::take(&mut self.extra_classes) {
            if Some(&c) != self.id_class.as_ref() && c != "module" {
                ui.remove_class(self.label, &c);
            }
        }
        for c in classes {
            ui.add_class(self.label, c);
        }
        self.extra_classes = classes.to_vec();
    }

    pub fn config_str(&self, key: &str) -> Option<&str> {
        self.cfg.get(key).and_then(Value::as_str)
    }

    pub fn cfg_str(&self, key: &str) -> Option<String> {
        self.config_str(key).map(str::to_string)
    }

    /// Whether `sig` is `SIGRTMIN` plus the configured `signal`.
    pub fn matches_signal(&self, sig: i32) -> bool {
        self.cfg.get("signal").and_then(Value::as_i64).is_some_and(|n| sig == libc::SIGRTMIN() + n as i32)
    }

    /// Whether `ev` presses GDK button `button` while no user command is bound to it,
    /// so the module's built-in action applies.
    pub fn unbound_press(&self, ev: &PEv, button: u32) -> bool {
        let PEv::Press { button: b, .. } = ev else { return false };
        b.number() == button && EVENTS.iter().find(|(n, _)| *n == button).is_none_or(|(_, k)| self.cfg.get(*k).is_none())
    }

    /// Handles a pointer event like AModule. Returns the user event that should
    /// trigger a module update (dp.emit()), if any.
    pub fn handle_pointer(&mut self, ui: &mut Ui, ev: &PEv, _cx: &mut Cx) -> Option<UserEvent> {
        match ev {
            PEv::Press { button, x, y, .. } => {
                if !self.has_user_events() {
                    return None;
                }
                let n = button.number();
                if n == 1 && self.cfg.get("format-alt").is_some_and(Value::is_string) {
                    self.alt = !self.alt;
                    let fmt = if self.alt {
                        self.config_str("format-alt").unwrap_or("").to_string()
                    } else {
                        self.config_str("format").unwrap_or("{}").to_string()
                    };
                    self.format = fmt;
                }
                if let Some((_, key)) = EVENTS.iter().find(|(b, _)| *b == n)
                    && let Some(cmd) = self.config_str(key)
                {
                    let a = ui.alloc(self.event_box);
                    let cmd = substitute_xy(cmd, x - a.x, y - a.y, a.w, a.h);
                    crate::exec::spawn(&cmd);
                }
                Some(UserEvent::Click)
            }
            PEv::Release { button, x, y } => {
                let n = button.number();
                let key = RELEASE_EVENTS.iter().find(|(b, _)| *b == n).map(|(_, k)| *k)?;
                let cmd = self.config_str(key)?;
                let a = ui.alloc(self.event_box);
                crate::exec::spawn(&substitute_xy(cmd, x - a.x, y - a.y, a.w, a.h));
                Some(UserEvent::Release)
            }
            PEv::Scroll { dx, dy, .. } => {
                let dir = self.scroll_dir(*dx, *dy)?;
                let key = match dir {
                    ScrollDir::Up => "on-scroll-up",
                    ScrollDir::Down => "on-scroll-down",
                    ScrollDir::Left => "on-scroll-left",
                    ScrollDir::Right => "on-scroll-right",
                };
                if let Some(cmd) = self.config_str(key) {
                    crate::exec::spawn(cmd);
                }
                Some(UserEvent::Scroll)
            }
            _ => None,
        }
    }

    /// AModule::getScrollDir for smooth scroll events.
    pub fn scroll_dir(&mut self, dx: f64, dy: f64) -> Option<ScrollDir> {
        let reverse = self.cfg.get("reverse-scrolling").and_then(Value::as_bool).unwrap_or(false);
        self.scroll_y += dy;
        self.scroll_x += dx;
        let threshold = self.cfg.get("smooth-scrolling-threshold").and_then(Value::as_f64).unwrap_or(0.0);
        let dir = if self.scroll_y < -threshold {
            Some(if reverse { ScrollDir::Down } else { ScrollDir::Up })
        } else if self.scroll_y > threshold {
            Some(if reverse { ScrollDir::Up } else { ScrollDir::Down })
        } else if self.scroll_x > threshold {
            Some(ScrollDir::Right)
        } else if self.scroll_x < -threshold {
            Some(ScrollDir::Left)
        } else {
            None
        };
        match dir {
            Some(ScrollDir::Up | ScrollDir::Down) => self.scroll_y = 0.0,
            Some(ScrollDir::Left | ScrollDir::Right) => self.scroll_x = 0.0,
            None => {}
        }
        dir
    }
}

#[derive(Debug, Clone, Copy)]
pub enum UserEvent {
    Click,
    Release,
    Scroll,
}

fn substitute_xy(cmd: &str, x: f32, y: f32, w: f32, h: f32) -> String {
    if !cmd.contains("{x}") && !cmd.contains("{y}") {
        return cmd.to_string();
    }
    let px = (100.0 * x / w.max(1.0)).round() as i64;
    let py = (100.0 * y / h.max(1.0)).round() as i64;
    cmd.replace("{x}", &px.to_string()).replace("{y}", &py.to_string())
}

/// Folds newlines to spaces (waybar's toSingleLine).
pub fn single_line(s: &str) -> String {
    s.replace(['\n', '\r'], " ")
}

impl LabelBase {
    /// ALabel::getState: picks the matching "states" entry and toggles its class.
    pub fn get_state(&self, ui: &mut Ui, value: u8, lesser: bool) -> String {
        let Some(Value::Object(map)) = self.cfg.get("states") else { return String::new() };
        let mut states: Vec<(String, u64)> = map.iter().filter_map(|(k, v)| v.as_u64().map(|n| (k.clone(), n))).collect();
        states.sort_by(|a, b| if lesser { a.1.cmp(&b.1) } else { b.1.cmp(&a.1) });
        let mut valid = String::new();
        for (name, th) in states {
            let ok = if lesser { (value as u64) <= th } else { (value as u64) >= th };
            if ok && valid.is_empty() {
                ui.add_class(self.label, &name);
                valid = name;
            } else {
                ui.remove_class(self.label, &name);
            }
        }
        valid
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::style::Engine;
    use std::rc::Rc;

    #[test]
    fn only_visible_changes_repaint() {
        let mut ui = Ui::new(Rc::new(Engine::default()), "window");
        let mut base = LabelBase::new("network", "network", Value::Null, "{}");
        let root = ui.root;
        base.build(&mut ui, root, 1);
        base.set_classes(&mut ui, &["wifi".into()]);
        ui.needs_redraw = false;
        base.set_classes(&mut ui, &["wifi".into()]);
        base.set_tooltip(&mut ui, Some("61%".into()));
        assert!(!ui.needs_redraw);
        base.set_classes(&mut ui, &["ethernet".into()]);
        assert!(ui.needs_redraw);
    }
}
