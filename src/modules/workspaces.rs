use std::collections::HashMap;
use std::time::Duration;

use niri_ipc::{Action, Workspace, WorkspaceReferenceArg};
use serde_json::Value;

use super::{Button, Cx, Module, Msg, PEv};
use crate::markup::escape;
use crate::services::niri;
use crate::ui::{NodeId, Ui};

const DRAG_THRESHOLD: f32 = 8.0;
const TIMER_HOVER: u64 = 1;

struct IgnoreRule {
    app_id: Option<String>,
    title: Option<String>,
}

struct Config {
    ignore_rules: Vec<IgnoreRule>,
    show_empty_workspace: bool,
    icon_size: Option<String>,
    all_outputs: bool,
    format: Option<String>,
    format_icons: Option<serde_json::Map<String, Value>>,
    disable_click: bool,
    current_only: bool,
    drag_hover_focus: bool,
    drag_hover_focus_delay: u64,
    cursor: Option<bool>,
}

impl Config {
    fn parse(v: &Value) -> Config {
        let b = |k: &str, d: bool| v.get(k).and_then(Value::as_bool).unwrap_or(d);
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        let ignore_rules = v
            .get("ignore_rules")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .map(|r| IgnoreRule {
                        app_id: r.get("app_id").and_then(Value::as_str).map(str::to_string),
                        title: r.get("title").and_then(Value::as_str).map(str::to_string),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Config {
            ignore_rules,
            show_empty_workspace: b("show_empty_workspace", true),
            icon_size: s("icon_size"),
            all_outputs: b("all_outputs", false),
            format: s("format"),
            format_icons: v.get("format-icons").and_then(Value::as_object).cloned(),
            disable_click: b("disable_click", false),
            current_only: b("current_only", false),
            drag_hover_focus: b("drag_hover_focus", true),
            drag_hover_focus_delay: v.get("drag_hover_focus_delay").and_then(Value::as_u64).unwrap_or(500),
            cursor: match v.get("cursor") {
                Some(Value::Bool(b)) => Some(*b),
                Some(Value::String(s)) => Some(s == "pointer" || s == "hand" || s == "hand2"),
                _ => None,
            },
        }
    }
}

struct Btn {
    node: NodeId,
    label: NodeId,
    ws_id: u64,
}

struct Drag {
    ws: u64,
    start: (f32, f32),
    start_index: usize,
    active: bool,
}

pub struct Workspaces {
    id: u64,
    cfg: Config,
    container: NodeId,
    buttons: Vec<Btn>,
    press: Option<Drag>,
    pending_refresh: bool,
    dnd_target: Option<u64>,
    hover_timer_ws: Option<u64>,
}

impl Workspaces {
    pub fn new(cfg: Value) -> Workspaces {
        Workspaces {
            id: super::next_id(),
            cfg: Config::parse(&cfg),
            container: 0,
            buttons: Vec::new(),
            press: None,
            pending_refresh: false,
            dnd_target: None,
            hover_timer_ws: None,
        }
    }

    fn window_counts(&self, cx: &Cx) -> HashMap<u64, usize> {
        let mut counts = HashMap::new();
        for w in cx.shared.niri.windows.values() {
            let ignored = self.cfg.ignore_rules.iter().any(|r| {
                let a = r.app_id.as_deref().is_none_or(|id| w.app_id.as_deref() == Some(id));
                let t = r.title.as_deref().is_none_or(|t| w.title.as_deref() == Some(t));
                a && t
            });
            if !ignored && let Some(ws) = w.workspace_id {
                *counts.entry(ws).or_insert(0) += 1;
            }
        }
        counts
    }

    fn refresh(&mut self, ui: &mut Ui, cx: &mut Cx) {
        if self.press.as_ref().is_some_and(|d| d.active) {
            self.pending_refresh = true;
            return;
        }
        let niri = &cx.shared.niri;
        if !niri.ready {
            return;
        }
        let counts = self.window_counts(cx);
        let output_name: Option<String> = if self.cfg.all_outputs {
            None
        } else if niri.workspaces.values().any(|w| w.output.as_deref() == Some(cx.output)) {
            Some(cx.output.to_string())
        } else {
            niri.workspaces.values().next().and_then(|w| w.output.clone())
        };
        let on_output = |w: &Workspace| self.cfg.all_outputs || w.output == output_name;
        let has = |w: &Workspace| counts.get(&w.id).copied().unwrap_or(0) > 0;
        let max_idx = niri.workspaces.values().filter(|w| on_output(w) && has(w)).map(|w| w.idx).max().unwrap_or(0);
        let mut ours: Vec<Workspace> = niri
            .workspaces
            .values()
            .filter(|w| {
                if !on_output(w) {
                    return false;
                }
                if has(w) {
                    true
                } else if self.cfg.show_empty_workspace {
                    w.idx as u32 == max_idx as u32 + 1
                } else {
                    w.idx as u32 == max_idx as u32 + 1 && w.is_active
                }
            })
            .cloned()
            .collect();
        ours.sort_by_key(|w| w.idx);

        let need_rebuild = self.buttons.len() != ours.len() || self.buttons.iter().zip(&ours).any(|(b, w)| b.ws_id != w.id);
        if need_rebuild {
            self.set_dnd_target(ui, None, cx);
            ui.clear_children(self.container);
            self.buttons.clear();
            if self.press.as_ref().is_some_and(|d| !ours.iter().any(|w| w.id == d.ws)) {
                self.press = None;
            }
            let owner = cx.module as u32 + 1;
            for w in &ours {
                let node = ui.add_box(self.container, "button", false);
                ui.add_class(node, "workspace-button");
                ui.node_mut(node).owner = owner;
                ui.node_mut(node).cursor_pointer = self.cfg.cursor;
                let label = ui.add_label(node, "", true);
                if let Some(l) = ui.label_mut(label) {
                    l.xalign = 0.5;
                }
                ui.node_mut(label).valign = crate::ui::Align::Center;
                self.buttons.push(Btn { node, label, ws_id: w.id });
            }
        }

        for (b, w) in self.buttons.iter().zip(&ours) {
            let count = counts.get(&w.id).copied().unwrap_or(0);
            let value = w.name.clone().unwrap_or_else(|| w.idx.to_string());
            let icon = if self.cfg.format_icons.is_some() {
                self.format_icon(w, &value)
            } else {
                pie_icon(count, self.cfg.icon_size.as_deref())
            };
            let text = match &self.cfg.format {
                Some(f) => f
                    .replace("{icon}", &icon)
                    .replace("{value}", &escape(&value))
                    .replace("{name}", &escape(w.name.as_deref().unwrap_or("")))
                    .replace("{index}", &escape(&w.idx.to_string()))
                    .replace("{output}", &escape(w.output.as_deref().unwrap_or(""))),
                None => icon,
            };
            ui.set_text(b.label, &text);
            ui.set_name(b.node, &format!("niri-workspace-{value}"));
            ui.set_class(b.node, "focused", w.is_focused);
            ui.set_class(b.node, "active", w.is_active);
            ui.set_class(b.node, "urgent", w.is_urgent);
            ui.set_class(b.node, "empty", w.active_window_id.is_none());
            if let Some(out) = &output_name {
                ui.set_class(b.node, "current_output", w.output.as_ref() == Some(out));
            }
            let visible = if self.cfg.current_only {
                if self.cfg.all_outputs { w.is_focused } else { w.is_active }
            } else {
                true
            };
            ui.set_visible(b.node, visible);
        }
    }

    fn format_icon(&self, w: &Workspace, value: &str) -> String {
        let Some(icons) = &self.cfg.format_icons else { return value.to_string() };
        let get = |k: &str| icons.get(k).and_then(Value::as_str).map(str::to_string);
        let keys = [
            w.is_urgent.then_some("urgent".to_string()),
            w.active_window_id.is_none().then_some("empty".to_string()),
            w.is_focused.then_some("focused".to_string()),
            w.is_active.then_some("active".to_string()),
            w.name.clone(),
            Some(w.idx.to_string()),
        ];
        if let Some(i) = keys.iter().flatten().find_map(|k| get(k)) {
            return i;
        }
        get("default").unwrap_or_else(|| value.to_string())
    }

    fn button_at(&self, ui: &Ui, hit: Option<NodeId>) -> Option<usize> {
        let hit = hit?;
        let chain = ui.ancestors(hit);
        self.buttons.iter().position(|b| b.node == hit || chain.contains(&b.node))
    }

    fn set_dnd_target(&mut self, ui: &mut Ui, target: Option<u64>, cx: &mut Cx) {
        if self.dnd_target == target {
            return;
        }
        if let Some(old) = self.dnd_target.take() {
            if let Some(b) = self.buttons.iter().find(|b| b.ws_id == old) {
                ui.remove_class(b.node, "drag-over");
                ui.set_drop(b.node, false);
            }
            if self.hover_timer_ws.take().is_some() {
                cx.cancel_timer(TIMER_HOVER);
            }
        }
        if let Some(b) = target.and_then(|new| self.buttons.iter().find(|b| b.ws_id == new)) {
            ui.set_drop(b.node, true);
        }
        self.dnd_target = target;
    }

    fn index_of(&self, ws: u64) -> Option<usize> {
        self.buttons.iter().position(|b| b.ws_id == ws)
    }

    /// niri index to move the workspace whose button was dragged from `start` to `pos`: that of
    /// the nearest workspace on the same output it was dropped past.
    fn move_target(&self, cx: &Cx, pos: usize, start: usize) -> Option<usize> {
        let niri = &cx.shared.niri;
        let ws = niri.workspaces.get(&self.buttons[pos].ws_id)?;
        let same_output = |b: &Btn| niri.workspaces.get(&b.ws_id).filter(|w| w.output == ws.output);
        let neighbor = if pos > start {
            self.buttons[..pos].iter().rev().find_map(same_output).filter(|n| n.idx > ws.idx)
        } else {
            self.buttons[pos + 1..].iter().find_map(same_output).filter(|n| n.idx < ws.idx)
        }?;
        Some(neighbor.idx as usize)
    }

    fn end_drag(&mut self, ui: &mut Ui, commit: bool, cx: &mut Cx) {
        let Some(d) = self.press.take() else { return };
        if let Some(b) = self.index_of(d.ws).map(|i| &self.buttons[i]) {
            ui.set_active(b.node, false);
        }
        if d.active {
            for b in &self.buttons {
                ui.remove_class(b.node, "dragging");
                ui.set_drop(b.node, false);
            }
            let order: Vec<usize> = {
                let children = &ui.node(self.container).children;
                children.iter().filter_map(|c| self.buttons.iter().position(|b| b.node == *c)).collect()
            };
            let mut old = std::mem::take(&mut self.buttons).into_iter().map(Some).collect::<Vec<_>>();
            self.buttons = order.into_iter().filter_map(|i| old[i].take()).collect();
            let target = self.index_of(d.ws).filter(|_| commit).and_then(|pos| self.move_target(cx, pos, d.start_index));
            match target {
                Some(index) => {
                    let ws_id = d.ws;
                    let focused = cx.shared.niri.workspaces.values().find(|w| w.is_focused).map(|w| w.id);
                    std::thread::spawn(move || {
                        let r = niri::action(Action::MoveWorkspaceToIndex { index, reference: Some(WorkspaceReferenceArg::Id(ws_id)) });
                        if let Some(f) = focused.filter(|f| *f != ws_id && r.is_ok()) {
                            let _ = niri::action(Action::FocusWorkspace { reference: WorkspaceReferenceArg::Id(f) });
                        }
                    });
                }
                // Nothing moves in niri, so put the buttons back in its order.
                None => self.pending_refresh = true,
            }
        }
        if std::mem::take(&mut self.pending_refresh) {
            self.refresh(ui, cx);
        }
    }
}

fn focus_workspace(id: u64) {
    std::thread::spawn(move || {
        let _ = niri::action(Action::FocusWorkspace { reference: WorkspaceReferenceArg::Id(id) });
    });
}

fn pie_icon(count: usize, size: Option<&str>) -> String {
    let size_attr = size.map(|s| format!(" size='{s}'")).unwrap_or_default();
    let glyph = match count {
        0 => "󰋙",
        1 => "󰫃",
        2 => "󰫄",
        3 => "󰫅",
        4 => "󰫆",
        5 => "󰫇",
        _ => "󰫈",
    };
    let color = match count {
        0..=6 => None,
        7 => Some("#bf616a"),
        8 => Some("#d08770"),
        9 => Some("#ebcb8b"),
        10 => Some("#a3be8c"),
        11 => Some("#81a1c1"),
        12 => Some("#b48ead"),
        13 => Some("#8b7355"),
        14 => Some("#808080"),
        _ => Some("#000000"),
    };
    match color {
        Some(c) => format!("<span foreground='{c}'{size_attr}>{glyph}\u{2009}</span>"),
        None => format!("<span{size_attr}>{glyph}\u{2009}</span>"),
    }
}

impl Module for Workspaces {
    fn id(&self) -> u64 {
        self.id
    }

    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx) {
        let eb = ui.add_box(parent, "widget", false);
        ui.node_mut(eb).owner = cx.module as u32 + 1;
        ui.node_mut(eb).cursor_pointer = self.cfg.cursor;
        self.container = ui.add_box(eb, "box", false);
        self.refresh(ui, cx);
    }

    fn broadcast(&mut self, ui: &mut Ui, msg: &Msg, cx: &mut Cx) {
        if matches!(msg, Msg::Niri(_)) {
            self.refresh(ui, cx);
        }
    }

    fn pointer(&mut self, ui: &mut Ui, hit: Option<NodeId>, ev: &PEv, cx: &mut Cx) {
        match ev {
            PEv::Press { button: Button::Left, x, y, .. } => {
                if let Some(i) = self.button_at(ui, hit) {
                    ui.set_active(self.buttons[i].node, true);
                    let start_index = ui.child_index(self.container, self.buttons[i].node).unwrap_or(i);
                    self.press = Some(Drag { ws: self.buttons[i].ws_id, start: (*x, *y), start_index, active: false });
                }
            }
            PEv::Motion { x, y } => {
                let over = self.button_at(ui, hit);
                let Some(d) = &self.press else { return };
                let Some(i) = self.index_of(d.ws) else {
                    self.press = None;
                    return;
                };
                let src = self.buttons[i].node;
                let Some(d) = &mut self.press else { return };
                if !d.active {
                    let dist = ((x - d.start.0).powi(2) + (y - d.start.1).powi(2)).sqrt();
                    ui.set_active(src, over == Some(i));
                    if dist >= DRAG_THRESHOLD {
                        d.active = true;
                        d.start_index = ui.child_index(self.container, src).unwrap_or(i);
                        ui.set_active(src, false);
                        ui.add_class(src, "dragging");
                    } else {
                        return;
                    }
                }
                for (i, b) in self.buttons.iter().enumerate() {
                    ui.set_drop(b.node, Some(i) == over);
                }
                if let Some(target) = over.map(|o| self.buttons[o].node).filter(|t| *t != src)
                    && let Some(tp) = ui.child_index(self.container, target)
                    && ui.child_index(self.container, src) != Some(tp)
                {
                    ui.reorder(self.container, src, tp);
                }
            }
            PEv::Release { button: Button::Left, .. } => {
                let clicked = match &self.press {
                    Some(d) if !d.active => self.button_at(ui, hit).map(|i| self.buttons[i].ws_id).filter(|ws| *ws == d.ws),
                    _ => None,
                };
                self.end_drag(ui, true, cx);
                if let Some(ws) = clicked.filter(|_| !self.cfg.disable_click) {
                    focus_workspace(ws);
                }
            }
            PEv::DndMotion => {
                let target = self.button_at(ui, hit).map(|i| self.buttons[i].ws_id);
                self.set_dnd_target(ui, target, cx);
                let Some(ws) = target else { return };
                if !self.cfg.drag_hover_focus {
                    return;
                }
                if self.hover_timer_ws.is_none() {
                    if let Some(b) = self.buttons.iter().find(|b| b.ws_id == ws) {
                        ui.add_class(b.node, "drag-over");
                    }
                    self.hover_timer_ws = Some(ws);
                    cx.timer(TIMER_HOVER, Duration::from_millis(self.cfg.drag_hover_focus_delay));
                }
            }
            PEv::Leave => {
                // The pointer left the bar, so no release will follow.
                self.end_drag(ui, false, cx);
                self.set_dnd_target(ui, None, cx);
            }
            PEv::DndLeave => self.set_dnd_target(ui, None, cx),
            _ => {}
        }
    }

    fn timer(&mut self, _ui: &mut Ui, token: u64, _cx: &mut Cx) {
        // `hover_timer_ws` stays set so hovering on doesn't refocus until the target changes.
        if let Some(ws) = self.hover_timer_ws.filter(|_| token == TIMER_HOVER) {
            focus_workspace(ws);
        }
    }
}
