mod compositor;
mod settings;

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tiny_skia::Pixmap;

use self::compositor::{CompositorClient, WindowSnapshot, WindowTracker};
use self::settings::{ButtonAlignment, ClickAction, ModifierKey, MultiSelectAction, Settings, TitleFade, WindowAction};
use super::{Button, Cx, MenuItem, Module, Msg, PEv, Request};
use crate::services::pulse::{PulseState, SinkInput};
use crate::text::Overflow;
use crate::ui::{NodeId, Ui};

pub const STYLES: &str = include_str!("styles.css");
/// CSS scope of `STYLES`: GTK applies the module's provider to the button and
/// audio indicator widgets only.
pub const SCOPE: u32 = 1;

/// Unknown keys (at any depth) and invalid values in the module's settings.
pub fn config_problems(cfg: &Value) -> Vec<String> {
    let mut unknown = Vec::new();
    let res: Result<Settings, _> = serde_ignored::deserialize(cfg, |path| {
        let path = path.to_string();
        if path != "module_path" && !path.starts_with("cursor") {
            unknown.push(format!("unknown setting \"{path}\""));
        }
    });
    match res {
        Ok(_) => unknown,
        Err(e) => vec![format!("{e}; all of its settings are ignored")],
    }
}

const T_TOOLTIP: u64 = 1 << 60;
const T_DND: u64 = 2 << 60;
const T_SMOOTH: u64 = 4 << 60;
const ID_MASK: u64 = (1 << 60) - 1;

/// Sent by the reposition thread once niri has handled a drag.
struct DragDone;

struct Btn {
    app_id: Option<String>,
    node: NodeId,
    image: NodeId,
    audio_box: NodeId,
    audio_label: NodeId,
    title_label: NodeId,
    audio_inputs: Vec<(u32, bool)>,
    display_titles: bool,
    full_width: i32,
    icon_dim: i32,
    workspace_id: Option<u64>,
    tiled: bool,
    title: Option<String>,
    notification_urgent: bool,
    compositor_urgent: bool,
    icon_path: Option<PathBuf>,
    rendered: Option<(u32, i32)>,
    focused: bool,
}

struct DragGroup {
    members: Vec<(u64, NodeId)>,
    anchor_index: usize,
}

struct Press {
    wid: u64,
    /// Pointer x in container coordinates, slot at press, offset of the pointer inside the button.
    start: (f32, i32, f32),
    group: Option<DragGroup>,
    dragging: bool,
    committed_offset: i32,
    ghost: Option<Rc<Pixmap>>,
}

enum MenuCtx {
    Window { wid: u64, app_id: Option<String>, title: Option<String> },
    Multi { windows: Vec<u64> },
}

pub struct WindowButtons {
    id: u64,
    settings: Settings,
    cursor: Option<bool>,
    main: NodeId,
    left_arrow: NodeId,
    right_arrow: NodeId,
    scrolled: NodeId,
    container: NodeId,
    spacer: NodeId,
    tracker: Option<WindowTracker>,
    buttons: BTreeMap<u64, Btn>,
    previous_snapshot: Option<WindowSnapshot>,
    deferred_snapshot: Option<WindowSnapshot>,
    previous_focused: Option<u64>,
    selection: BTreeSet<u64>,
    audio: PulseState,
    window_pids: HashMap<u64, u32>,
    window_app_ids: HashMap<u64, String>,
    audio_window_state: HashSet<u64>,
    output_widths: HashMap<String, i32>,
    press: Option<Press>,
    skip_clicked: bool,
    last_click: Instant,
    menu: Option<MenuCtx>,
    dnd_target: Option<u64>,
    dnd_timer: Option<u64>,
    hovered: Option<u64>,
    tooltip_timer: Option<u64>,
    scroll_to: Option<u64>,
    scroll_acc: f64,
    viewport: i32,
    smooth: Option<(f32, f32, Instant)>,
    arrow_press: Option<NodeId>,
}

fn single_line(s: &str, allow_breaks: bool) -> String {
    if allow_breaks { s.to_string() } else { s.replace(['\n', '\r'], " ") }
}

fn check_modifier(modifier: ModifierKey) -> bool {
    use evdev::Key;
    let keys: &[Key] = match modifier {
        ModifierKey::Ctrl => &[Key::KEY_LEFTCTRL, Key::KEY_RIGHTCTRL],
        ModifierKey::Shift => &[Key::KEY_LEFTSHIFT, Key::KEY_RIGHTSHIFT],
        ModifierKey::Alt => &[Key::KEY_LEFTALT, Key::KEY_RIGHTALT],
        ModifierKey::Super => &[Key::KEY_LEFTMETA, Key::KEY_RIGHTMETA],
    };
    evdev::enumerate()
        .filter(|(_, d)| d.supported_keys().is_some_and(|k| k.contains(Key::KEY_LEFTCTRL)))
        .any(|(_, d)| d.get_key_state().is_ok_and(|st| keys.iter().any(|k| st.contains(*k))))
}

fn spawn_command(cmd: String) {
    std::thread::spawn(move || {
        if let Err(e) = std::process::Command::new("sh").arg("-c").arg(&cmd).spawn() {
            tracing::error!(%e, "failed to execute command: {}", cmd);
        }
    });
}

fn execute_command(command: &str, window_id: u64, app_id: Option<&str>, title: Option<&str>) {
    spawn_command(
        command
            .replace("{window_id}", &window_id.to_string())
            .replace("{app_id}", app_id.unwrap_or(""))
            .replace("{title}", title.unwrap_or("")),
    );
}

fn run_window_action(window_id: u64, action: WindowAction) {
    std::thread::spawn(move || {
        let c = CompositorClient;
        let r = match &action {
            WindowAction::None | WindowAction::Menu | WindowAction::ToggleTitle => return,
            WindowAction::FocusWindow => c.focus_window(window_id),
            WindowAction::CloseWindow => c.close_window(window_id),
            WindowAction::MaximizeColumn => c.maximize_window_column(window_id),
            WindowAction::MaximizeWindowToEdges => c.maximize_window_to_edges(window_id),
            WindowAction::CenterColumn => c.center_column(window_id),
            WindowAction::CenterWindow => c.center_window(window_id),
            WindowAction::CenterVisibleColumns => c.center_visible_columns(window_id),
            WindowAction::ExpandColumnToAvailableWidth => c.expand_column_to_available_width(window_id),
            WindowAction::FullscreenWindow => c.fullscreen_window(window_id),
            WindowAction::ToggleWindowedFullscreen => c.toggle_windowed_fullscreen(window_id),
            WindowAction::ToggleWindowFloating => c.toggle_floating(window_id),
            WindowAction::ConsumeWindowIntoColumn => c.consume_window_into_column(window_id),
            WindowAction::ExpelWindowFromColumn => c.expel_window_from_column(window_id),
            WindowAction::ResetWindowHeight => c.reset_window_height(window_id),
            WindowAction::SwitchPresetColumnWidth => c.switch_preset_column_width(window_id),
            WindowAction::SwitchPresetWindowHeight => c.switch_preset_window_height(window_id),
            WindowAction::MoveWindowToWorkspaceDown => c.move_window_to_workspace_down(window_id),
            WindowAction::MoveWindowToWorkspaceUp => c.move_window_to_workspace_up(window_id),
            WindowAction::MoveWindowToMonitorLeft => c.move_window_to_monitor_left(window_id),
            WindowAction::MoveWindowToMonitorRight => c.move_window_to_monitor_right(window_id),
            WindowAction::ToggleColumnTabbedDisplay => c.toggle_column_tabbed_display(window_id),
            WindowAction::FocusWorkspacePrevious => c.focus_workspace_previous(window_id),
            WindowAction::MoveColumnLeft => c.move_column_left(window_id),
            WindowAction::MoveColumnRight => c.move_column_right(window_id),
            WindowAction::MoveColumnToFirst => c.move_column_to_first(window_id),
            WindowAction::MoveColumnToLast => c.move_column_to_last(window_id),
            WindowAction::MoveWindowDown => c.move_window_down(window_id),
            WindowAction::MoveWindowUp => c.move_window_up(window_id),
            WindowAction::MoveWindowDownOrToWorkspaceDown => c.move_window_down_or_to_workspace_down(window_id),
            WindowAction::MoveWindowUpOrToWorkspaceUp => c.move_window_up_or_to_workspace_up(window_id),
            WindowAction::MoveColumnLeftOrToMonitorLeft => c.move_column_left_or_to_monitor_left(window_id),
            WindowAction::MoveColumnRightOrToMonitorRight => c.move_column_right_or_to_monitor_right(window_id),
        };
        if let Err(e) = r {
            tracing::warn!(%e, id = window_id, ?action, "window action failed");
        }
    });
}

fn run_multi_select_action(window_ids: Vec<u64>, action: MultiSelectAction) {
    std::thread::spawn(move || {
        let c = CompositorClient;
        for window_id in window_ids {
            let r = match action {
                MultiSelectAction::CloseWindows => c.close_window(window_id),
                MultiSelectAction::MoveToWorkspaceUp => c.move_window_to_workspace_up(window_id),
                MultiSelectAction::MoveToWorkspaceDown => c.move_window_to_workspace_down(window_id),
                MultiSelectAction::MoveToMonitorLeft => c.move_window_to_monitor_left(window_id),
                MultiSelectAction::MoveToMonitorRight => c.move_window_to_monitor_right(window_id),
                MultiSelectAction::MoveToMonitorUp => c.move_window_to_monitor_up(window_id),
                MultiSelectAction::MoveToMonitorDown => c.move_window_to_monitor_down(window_id),
                MultiSelectAction::MoveColumnLeft => c.move_column_left(window_id),
                MultiSelectAction::MoveColumnRight => c.move_column_right(window_id),
                MultiSelectAction::ToggleFloating => c.toggle_floating(window_id),
                MultiSelectAction::FullscreenWindows => c.fullscreen_window(window_id),
                MultiSelectAction::MaximizeColumns => c.maximize_window_column(window_id),
                MultiSelectAction::CenterColumns => c.center_column(window_id),
                MultiSelectAction::ConsumeIntoColumn => c.consume_window_into_column(window_id),
                MultiSelectAction::ToggleTabbedDisplay => c.toggle_column_tabbed_display(window_id),
            };
            if let Err(e) = r {
                tracing::warn!(%e, id = window_id, "multi-select action failed");
            }
        }
    });
}

fn parent_pid(pid: i64) -> Option<i64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 1..];
    let ppid: i64 = rest.split_whitespace().nth(1)?.parse().ok()?;
    (ppid != 0).then_some(ppid)
}

impl WindowButtons {
    pub fn new(cfg: Value) -> WindowButtons {
        let settings: Settings = match serde_json::from_value(cfg.clone()) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(%e, "invalid niri_window_buttons config, using defaults");
                serde_json::from_value(Value::Object(Default::default())).unwrap_or_default()
            }
        };
        let cursor = match cfg.get("cursor") {
            Some(Value::Bool(b)) => Some(*b),
            Some(Value::String(s)) => Some(s == "pointer" || s == "hand" || s == "hand2"),
            _ => None,
        };
        WindowButtons {
            id: super::next_id(),
            settings,
            cursor,
            main: 0,
            left_arrow: 0,
            right_arrow: 0,
            scrolled: 0,
            container: 0,
            spacer: 0,
            tracker: None,
            buttons: BTreeMap::new(),
            previous_snapshot: None,
            deferred_snapshot: None,
            previous_focused: None,
            selection: BTreeSet::new(),
            audio: PulseState::default(),
            window_pids: HashMap::new(),
            window_app_ids: HashMap::new(),
            audio_window_state: HashSet::new(),
            output_widths: HashMap::new(),
            press: None,
            skip_clicked: false,
            last_click: Instant::now() - Duration::from_secs(1),
            menu: None,
            dnd_target: None,
            dnd_timer: None,
            hovered: None,
            tooltip_timer: None,
            scroll_to: None,
            scroll_acc: 0.0,
            viewport: 0,
            smooth: None,
            arrow_press: None,
        }
    }

    fn apply_taskbar_sizing(&self, ui: &mut Ui, output: &str) {
        let max_width = self.settings.max_taskbar_width_for_output(Some(output)) as f32;
        let fill = self.settings.fill_available_width(Some(output));
        if let crate::ui::Kind::Scroll { max_content, fill: f, .. } = &mut ui.node_mut(self.scrolled).kind {
            *max_content = max_width;
            *f = fill;
        }
        if fill {
            ui.set_size_request(self.main, -1.0, -1.0);
        } else {
            ui.set_size_request(self.main, max_width, -1.0);
        }
        ui.relayout();
    }

    fn calculate_button_width(&self, count: i32, output: &str) -> i32 {
        let min_width = self.settings.min_button_width(Some(output));
        let max_width = self.settings.max_button_width(Some(output));
        let mut limit = self.settings.max_taskbar_width_for_output(Some(output));
        if self.viewport > 0 && !self.settings.fill_available_width(Some(output)) {
            limit = limit.min(self.viewport);
        }
        if max_width * count > limit { (limit / count.max(1)).max(min_width).max(1) } else { max_width }
    }

    fn create_button(&self, ui: &mut Ui, window: &niri_ipc::Window, owner: u32) -> Btn {
        let s = &self.settings;
        let show_titles = s.show_window_titles() && !s.should_toggle_title(window.app_id.as_deref(), window.title.as_deref());
        let node = ui.add_box(self.container, "button", false);
        ui.add_class(node, "flat");
        ui.node_mut(node).scopes.push(SCOPE);
        ui.node_mut(node).owner = owner;
        if !s.cursor_configured() {
            ui.node_mut(node).cursor_pointer = Some(true);
        }
        let layout_box = ui.add_box(node, "box", false);
        if let crate::ui::Kind::Box { spacing, .. } = &mut ui.node_mut(layout_box).kind {
            *spacing = s.icon_spacing() as f32;
        }
        let image = ui.add_image(layout_box, s.icon_size() as f32);
        let audio_box = ui.add_box(layout_box, "widget", false);
        ui.add_class(audio_box, "audio-indicator");
        ui.node_mut(audio_box).scopes.push(SCOPE);
        ui.set_visible(audio_box, false);
        let audio_label = ui.add_label(audio_box, "", false);
        let title_label = ui.add_label(layout_box, "", false);
        ui.node_mut(title_label).expand = true;
        let fade = s.title_fade();
        if let Some(l) = ui.label_mut(title_label) {
            l.xalign = 0.0;
            if s.truncate_titles() {
                l.overflow = if fade == TitleFade::Left { Overflow::EllipsizeStart } else { Overflow::EllipsizeEnd };
                if fade != TitleFade::None {
                    l.fade = Some((fade == TitleFade::Right, s.title_fade_width() as f32));
                }
            } else {
                l.overflow = Overflow::None;
            }
        }
        ui.set_visible(title_label, false);
        if s.audio_indicator().enabled && s.audio_indicator().clickable {
            ui.node_mut(audio_box).tooltip = Some("Toggle mute".into());
        }
        let icon_path = window.app_id.as_deref().and_then(|id| crate::icons::with_icons(|t| t.resolve_app(id, 512)));
        Btn {
            app_id: window.app_id.clone(),
            node,
            image,
            audio_box,
            audio_label,
            title_label,
            audio_inputs: Vec::new(),
            display_titles: show_titles,
            full_width: 0,
            icon_dim: s.icon_size(),
            workspace_id: window.workspace_id,
            tiled: window.layout.pos_in_scrolling_layout.is_some(),
            title: window.title.clone(),
            notification_urgent: false,
            compositor_urgent: false,
            icon_path,
            rendered: None,
            focused: false,
        }
    }

    fn sync_urgent(ui: &mut Ui, b: &Btn) {
        ui.set_class(b.node, "urgent", b.notification_urgent || b.compositor_urgent);
    }

    fn mark_urgent(&mut self, ui: &mut Ui, wid: u64) {
        if let Some(b) = self.buttons.get_mut(&wid) {
            b.notification_urgent = true;
            Self::sync_urgent(ui, b);
        }
    }

    fn update_title(&mut self, ui: &mut Ui, wid: u64, title: Option<&str>, cx: &Cx) {
        let allow = self.settings.allow_title_linebreaks();
        let Some(b) = self.buttons.get_mut(&wid) else { return };
        if let Some(t) = title {
            if b.title.as_deref() != Some(t) && ui.node(b.node).tooltip.is_some() {
                ui.node_mut(b.node).tooltip = Some(crate::markup::escape(t));
            }
            b.title = Some(t.to_string());
        }
        if b.display_titles {
            match title {
                Some(t) => {
                    ui.set_text(b.title_label, &single_line(t, allow));
                    ui.set_visible(b.title_label, true);
                }
                None => {
                    ui.set_text(b.title_label, "");
                    ui.set_visible(b.title_label, false);
                }
            }
        }
        if let (Some(app_id), Some(t)) = (b.app_id.as_deref(), title) {
            let (idx, name) = cx.shared.niri.resolve_workspace(b.workspace_id).map_or((None, None), |(i, n)| (Some(i), n));
            let wanted: Vec<&str> = self.settings.match_app_rules(app_id, t, idx, name).collect();
            for class in self.settings.get_app_classes(app_id) {
                ui.set_class(b.node, class, wanted.contains(&class));
            }
        }
    }

    fn resize_for_width(&mut self, ui: &mut Ui, wid: u64, width: i32) {
        let s = &self.settings;
        let Some(b) = self.buttons.get_mut(&wid) else { return };
        b.full_width = width;
        if b.display_titles {
            ui.set_size_request(b.node, width as f32, -1.0);
            if s.truncate_titles() {
                let max_chars = ((width - s.icon_size() - s.icon_spacing() - 16) / 8).max(0);
                if let Some(l) = ui.label_mut(b.title_label) {
                    l.max_width_chars = Some(max_chars);
                }
                ui.relayout();
                ui.set_visible(b.title_label, max_chars != 0);
            } else {
                ui.set_visible(b.title_label, true);
            }
        } else {
            ui.set_size_request(b.node, -1.0, -1.0);
        }
    }

    fn toggle_title(&mut self, ui: &mut Ui, wid: u64) {
        let allow = self.settings.allow_title_linebreaks();
        let Some(b) = self.buttons.get_mut(&wid) else { return };
        b.display_titles = !b.display_titles;
        if b.display_titles {
            let text = b.title.as_deref().map(|t| single_line(t, allow)).unwrap_or_default();
            ui.set_text(b.title_label, &text);
        } else {
            ui.set_visible(b.title_label, false);
            if let Some(l) = ui.label_mut(b.title_label) {
                l.max_width_chars = None;
            }
        }
        let w = if b.full_width > 0 { b.full_width } else { ui.alloc(b.node).w as i32 };
        self.resize_for_width(ui, wid, w);
    }

    fn render_icon(&mut self, ui: &mut Ui, wid: u64, scale: f32) {
        let Some(b) = self.buttons.get_mut(&wid) else { return };
        let scale_i = scale.ceil().max(1.0) as u32;
        if b.rendered == Some((scale_i, b.icon_dim)) {
            return;
        }
        b.rendered = Some((scale_i, b.icon_dim));
        let px = (b.icon_dim.max(1) as u32) * scale_i;
        let pm = crate::icons::with_icons(|t| {
            b.icon_path
                .as_ref()
                .and_then(|p| t.load(p, px))
                .or_else(|| t.lookup("application-x-executable", px).and_then(|p| t.load(&p, px)))
        });
        ui.set_image(b.image, pm, b.icon_dim as f32);
    }

    fn display_filter(&self, cx: &Cx) -> Option<String> {
        if self.settings.show_all_outputs() {
            return None;
        }
        let outputs: BTreeSet<&str> = cx.shared.niri.workspaces.values().filter_map(|w| w.output.as_deref()).collect();
        if outputs.len() <= 1 { None } else { Some(cx.output.to_string()) }
    }

    fn handle_window_update(&mut self, ui: &mut Ui, snapshot: WindowSnapshot, cx: &mut Cx) {
        let output = cx.output.to_string();
        self.apply_taskbar_sizing(ui, &output);
        let current_focused = snapshot.iter().find(|w| w.is_focused).map(|w| w.id);
        let focus_changed = current_focused != self.previous_focused;
        if focus_changed {
            self.clear_selection(ui);
            self.previous_focused = current_focused;
        }
        let added = self.sync_buttons(ui, &snapshot, cx);
        if self.settings.proportional_button_width() {
            self.apply_proportional_widths(ui, &snapshot, &output, cx.scale);
        } else {
            self.apply_uniform_widths(ui, &output);
        }
        if focus_changed || current_focused.is_some_and(|f| added.contains(&f)) {
            self.scroll_to = current_focused;
        } else if let Some(&last) = added.last() {
            self.scroll_to = Some(last);
        }
        self.previous_snapshot = Some(snapshot);
        self.update_button_audio_states(ui);
    }

    /// Creates, updates and orders the buttons for `snapshot`. Returns the windows that got a new button.
    fn sync_buttons(&mut self, ui: &mut Ui, snapshot: &WindowSnapshot, cx: &mut Cx) -> Vec<u64> {
        let filter = self.display_filter(cx);
        let owner = cx.module as u32 + 1;
        let initial_width = self.calculate_button_width(self.buttons.len() as i32 + 1, cx.output);
        let mut removed: BTreeSet<u64> = self.buttons.keys().copied().collect();
        let mut added = Vec::new();
        let mut slot = 1;
        for window in snapshot.iter() {
            if filter.as_deref().is_some_and(|f| window.get_output() != Some(f))
                || self.settings.should_ignore(window.app_id.as_deref(), window.title.as_deref(), window.workspace_id)
            {
                continue;
            }
            if let Some(pid) = window.pid.and_then(|p| u32::try_from(p).ok()) {
                self.window_pids.insert(window.id, pid);
            }
            if let Some(app_id) = &window.app_id {
                self.window_app_ids.insert(window.id, app_id.to_lowercase());
            }
            if !self.buttons.contains_key(&window.id) {
                added.push(window.id);
                let b = self.create_button(ui, window, owner);
                self.buttons.insert(window.id, b);
                self.resize_for_width(ui, window.id, initial_width);
                self.render_icon(ui, window.id, cx.scale);
            }
            let Some(b) = self.buttons.get_mut(&window.id) else { continue };
            if b.compositor_urgent != window.is_urgent {
                b.compositor_urgent = window.is_urgent;
                Self::sync_urgent(ui, b);
            }
            b.focused = window.is_focused;
            ui.set_class(b.node, "focused", window.is_focused);
            if window.is_focused {
                b.notification_urgent = false;
                b.compositor_urgent = false;
                Self::sync_urgent(ui, b);
            }
            b.workspace_id = window.workspace_id;
            b.tiled = window.layout.pos_in_scrolling_layout.is_some();
            let node = b.node;
            self.update_title(ui, window.id, window.title.as_deref(), cx);
            removed.remove(&window.id);
            if ui.child_index(self.container, node) != Some(slot) {
                ui.reorder(self.container, node, slot);
            }
            slot += 1;
        }
        for wid in removed {
            self.remove_button(ui, wid, cx);
        }
        added
    }

    fn remove_button(&mut self, ui: &mut Ui, wid: u64, cx: &mut Cx) {
        let pressed = self.press.as_ref().is_some_and(|p| p.wid == wid || p.group.as_ref().is_some_and(|g| g.members.iter().any(|m| m.0 == wid)));
        if pressed && let Some(p) = self.press.take() {
            if let Some(b) = self.buttons.get(&p.wid) {
                ui.set_active(b.node, false);
            }
            if p.dragging {
                self.end_drag_visuals(ui, &p);
            }
        }
        if self.hovered == Some(wid) {
            self.set_hovered(ui, None, cx);
        }
        if self.dnd_target == Some(wid) {
            self.set_dnd_target(ui, None, cx);
        }
        if let Some(b) = self.buttons.remove(&wid) {
            ui.remove(b.node);
        }
        self.selection.remove(&wid);
        self.window_pids.remove(&wid);
        self.window_app_ids.remove(&wid);
        self.audio_window_state.remove(&wid);
    }

    fn apply_uniform_widths(&mut self, ui: &mut Ui, output: &str) {
        let w = self.calculate_button_width(self.buttons.len() as i32, output);
        let ids: Vec<u64> = self.buttons.keys().copied().collect();
        for id in ids {
            self.resize_for_width(ui, id, w);
        }
    }

    fn apply_proportional_widths(&mut self, ui: &mut Ui, snapshot: &WindowSnapshot, output: &str, scale: f32) {
        if snapshot.iter().filter_map(|w| w.get_output()).any(|o| !self.output_widths.contains_key(o))
            && let Ok(Ok(niri_ipc::Response::Outputs(outs))) = crate::services::niri::request(niri_ipc::Request::Outputs)
        {
            self.output_widths = outs.into_iter().filter_map(|(n, o)| o.logical.map(|l| (n, l.width as i32))).collect();
        }
        let min_width = self.settings.min_button_width(Some(output));
        let max_width = self.settings.max_button_width(Some(output));
        let icon_size = self.settings.icon_size();
        let scale_icons = self.settings.proportional_icon_size();
        let min_icon = (icon_size / 3).max(6);
        for w in snapshot.iter() {
            let fraction = w
                .get_output()
                .and_then(|o| self.output_widths.get(o))
                .filter(|v| **v > 0)
                .map(|v| (w.layout.tile_size.0 / *v as f64).clamp(0.0, 1.0))
                .unwrap_or(1.0);
            let width = ((fraction * max_width as f64).round() as i32).clamp(min_width, max_width);
            let icon_dim = if scale_icons { ((fraction * icon_size as f64).round() as i32).clamp(min_icon, icon_size) } else { icon_size };
            let Some(b) = self.buttons.get_mut(&w.id) else { continue };
            if b.icon_dim != icon_dim {
                b.icon_dim = icon_dim;
                self.render_icon(ui, w.id, scale);
            }
            self.resize_for_width(ui, w.id, width);
        }
    }

    /// Sizes the leading spacer from the laid-out buttons so they sit per `button_alignment`.
    fn update_spacer(&mut self, ui: &mut Ui, output: &str) {
        let mut width = 0.0;
        if !self.buttons.is_empty() && !self.settings.fill_available_width(Some(output)) {
            let page = ui.scroll_metrics(self.scrolled).1;
            let (mut left, mut right) = (f32::MAX, f32::MIN);
            for b in self.buttons.values() {
                let a = ui.alloc(b.node);
                left = left.min(a.x);
                right = right.max(a.x + a.w);
            }
            let free = (page - (right - left).max(0.0)).max(0.0);
            width = match self.settings.button_alignment() {
                ButtonAlignment::Left => 0.0,
                ButtonAlignment::Center => (free / 2.0).floor(),
                ButtonAlignment::Right => free.floor(),
            };
        }
        if (ui.node(self.spacer).size_request.0 - width).abs() >= 1.0 {
            ui.set_size_request(self.spacer, width, 0.0);
        }
    }

    fn update_button_audio_states(&mut self, ui: &mut Ui) {
        if !self.settings.audio_indicator().enabled {
            return;
        }
        let mut pid_to_windows: HashMap<u32, Vec<u64>> = HashMap::new();
        for (&wid, &pid) in &self.window_pids {
            pid_to_windows.entry(pid).or_default().push(wid);
        }
        let pid_claimed: HashSet<u32> = self.window_pids.values().filter_map(|p| self.audio.by_pid.get(p)).flatten().map(|s| s.index).collect();
        let mut showing = HashSet::new();
        let mut updates: Vec<(u64, Vec<SinkInput>)> = Vec::new();
        for wid in self.buttons.keys() {
            let Some(&pid) = self.window_pids.get(wid) else {
                updates.push((*wid, Vec::new()));
                continue;
            };
            let inputs = self.audio.by_pid.get(&pid).or_else(|| {
                let name = self.window_app_ids.get(wid)?;
                let by_name = self.audio.by_name.get(name)?;
                if by_name.iter().any(|i| pid_claimed.contains(&i.index)) { None } else { Some(by_name) }
            });
            let Some(inputs) = inputs else {
                updates.push((*wid, Vec::new()));
                continue;
            };
            let siblings: &[u64] = pid_to_windows.get(&pid).map(Vec::as_slice).unwrap_or(&[]);
            let show = if siblings.len() <= 1 || self.audio_window_state.contains(wid) {
                true
            } else if siblings.iter().any(|w| self.audio_window_state.contains(w)) {
                false
            } else {
                let chosen = self.previous_focused.filter(|f| siblings.contains(f)).or_else(|| siblings.iter().copied().min());
                chosen == Some(*wid)
            };
            if show {
                updates.push((*wid, inputs.clone()));
                showing.insert(*wid);
            } else {
                updates.push((*wid, Vec::new()));
            }
        }
        self.audio_window_state = showing;
        let cfg = self.settings.audio_indicator();
        for (wid, inputs) in updates {
            let Some(b) = self.buttons.get_mut(&wid) else { continue };
            if inputs.is_empty() {
                ui.set_visible(b.audio_box, false);
                b.audio_inputs.clear();
                continue;
            }
            let all_muted = inputs.iter().all(|s| s.muted);
            ui.set_text(b.audio_label, if all_muted { &cfg.muted_icon } else { &cfg.playing_icon });
            ui.set_visible(b.audio_box, true);
            b.audio_inputs = inputs.iter().map(|s| (s.index, s.muted)).collect();
        }
    }

    fn handle_notification(&mut self, ui: &mut Ui, n: &crate::services::notify::NotificationData, cx: &Cx) {
        if !self.settings.notifications_enabled() {
            return;
        }
        let Some(windows) = &self.previous_snapshot else { return };
        if let Some(mut pid) = n.process_id {
            let by_pid: HashMap<i64, (u64, bool)> =
                cx.shared.niri.windows.values().filter_map(|w| w.pid.map(|p| (i64::from(p), (w.id, w.is_focused)))).collect();
            let mut matched = None;
            loop {
                if let Some(&(wid, focused)) = by_pid.get(&pid) {
                    matched = Some((wid, focused));
                    break;
                }
                match parent_pid(pid) {
                    Some(p) => pid = p,
                    None => break,
                }
            }
            if let Some((wid, focused)) = matched {
                if !focused {
                    self.mark_urgent(ui, wid);
                }
                return;
            }
        }
        if !self.settings.notifications_use_desktop_entry() {
            return;
        }
        let Some(entry) = &n.desktop_entry else { return };
        let fuzzy = self.settings.notifications_use_fuzzy_matching();
        let mapped = self.settings.notifications_app_map(entry).unwrap_or(entry).to_string();
        let lower = mapped.to_lowercase();
        let suffix = mapped.split('.').next_back().unwrap_or_default().to_lowercase();
        let mut fuzzy_matches = Vec::new();
        let mut exact_ids = Vec::new();
        for w in windows.iter() {
            let Some(app) = w.app_id.as_deref() else { continue };
            if app == mapped {
                if self.buttons.contains_key(&w.id) {
                    exact_ids.push(w.id);
                }
            } else if fuzzy
                && (app.to_lowercase() == lower || (app.contains('.') && app.split('.').next_back().is_some_and(|s| s.to_lowercase() == suffix)))
            {
                fuzzy_matches.push(w.id);
            }
        }
        let ids = if exact_ids.is_empty() { fuzzy_matches } else { exact_ids };
        for id in ids {
            self.mark_urgent(ui, id);
        }
    }

    fn clear_selection(&mut self, ui: &mut Ui) {
        for wid in std::mem::take(&mut self.selection) {
            if let Some(b) = self.buttons.get(&wid) {
                ui.remove_class(b.node, "selected");
            }
        }
    }

    fn button_at(&self, ui: &Ui, hit: Option<NodeId>) -> Option<u64> {
        let hit = hit?;
        let chain = ui.ancestors(hit);
        self.buttons.iter().find(|(_, b)| b.node == hit || chain.contains(&b.node)).map(|(id, _)| *id)
    }

    fn arrow_at(&self, ui: &Ui, hit: Option<NodeId>) -> Option<NodeId> {
        let hit = hit?;
        let chain = ui.ancestors(hit);
        [self.left_arrow, self.right_arrow].into_iter().find(|n| hit == *n || chain.contains(n))
    }

    fn in_audio_box(&self, ui: &Ui, hit: Option<NodeId>, wid: u64) -> bool {
        let (Some(hit), Some(b)) = (hit, self.buttons.get(&wid)) else { return false };
        ui.node(b.audio_box).visible && (hit == b.audio_box || ui.ancestors(hit).contains(&b.audio_box))
    }

    fn click_actions(&self, wid: u64, cx: &Cx) -> settings::ClickActions {
        let b = &self.buttons[&wid];
        let (idx, name) = cx.shared.niri.resolve_workspace(b.workspace_id).map_or((None, None), |(i, n)| (Some(i), n));
        self.settings.get_click_actions(b.app_id.as_deref(), b.title.as_deref(), idx, name.as_deref())
    }

    fn perform_window_action(&mut self, ui: &mut Ui, wid: u64, action: &WindowAction) {
        if matches!(action, WindowAction::ToggleTitle) {
            self.toggle_title(ui, wid);
        } else {
            run_window_action(wid, action.clone());
        }
    }

    fn execute_click_action(&mut self, ui: &mut Ui, wid: u64, action: &ClickAction) {
        match action {
            ClickAction::Action(a) => self.perform_window_action(ui, wid, a),
            ClickAction::Command { command } => {
                let b = &self.buttons[&wid];
                execute_command(command, wid, b.app_id.as_deref(), b.title.as_deref());
            }
        }
    }

    fn display_context_menu(&mut self, wid: u64, serial: u32, cx: &mut Cx) {
        let b = &self.buttons[&wid];
        self.menu = Some(MenuCtx::Window { wid, app_id: b.app_id.clone(), title: b.title.clone() });
        let items = self.settings.context_menu().iter().enumerate().map(|(i, m)| MenuItem { label: m.label.clone(), id: i as u64 }).collect();
        cx.menu(items, serial);
    }

    fn display_multi_select_menu(&mut self, serial: u32, cx: &mut Cx) {
        self.menu = Some(MenuCtx::Multi { windows: self.selection.iter().copied().collect() });
        let items = self.settings.multi_select_menu().iter().enumerate().map(|(i, m)| MenuItem { label: m.label.clone(), id: i as u64 }).collect();
        cx.menu(items, serial);
    }

    fn on_clicked(&mut self, ui: &mut Ui, wid: u64, cx: &mut Cx) {
        if self.skip_clicked {
            self.skip_clicked = false;
            return;
        }
        let focused = ui.has_class(self.buttons[&wid].node, "focused");
        let actions = self.click_actions(wid, cx);
        self.clear_selection(ui);
        if focused {
            let now = Instant::now();
            if now.duration_since(self.last_click) < Duration::from_millis(300) {
                self.execute_click_action(ui, wid, &actions.double_click);
                self.last_click = Instant::now() - Duration::from_secs(1);
            } else {
                self.execute_click_action(ui, wid, &actions.left_click_focused);
                self.last_click = now;
            }
        } else {
            self.execute_click_action(ui, wid, &actions.left_click_unfocused);
        }
    }

    fn press_left(&mut self, ui: &mut Ui, wid: u64, focused: bool, x: f32, cx: &mut Cx) {
        self.skip_clicked = false;
        let modifier = check_modifier(self.settings.multi_select_modifier());
        let node = self.buttons[&wid].node;
        if modifier {
            self.skip_clicked = true;
            if self.selection.remove(&wid) {
                ui.remove_class(node, "selected");
            } else {
                self.selection.insert(wid);
                ui.add_class(node, "selected");
            }
        } else if self.settings.left_click_focus_on_press() && !focused {
            self.skip_clicked = true;
            self.clear_selection(ui);
            let actions = self.click_actions(wid, cx);
            self.execute_click_action(ui, wid, &actions.left_click_unfocused);
        }
        let Some(node) = self.buttons.get(&wid).map(|b| b.node) else { return };
        ui.set_active(node, true);
        let slot = ui.child_index(self.container, node).unwrap_or(0) as i32;
        let offset = if modifier { 0.0 } else { x - ui.alloc(node).x };
        let mut p = Press { wid, start: (self.container_x(ui, x), slot, offset), group: None, dragging: false, committed_offset: 0, ghost: None };
        if !modifier {
            p.group = self.build_drag_group(ui, wid);
            if p.group.is_none() && !self.selection.is_empty() && !self.selection.contains(&wid) {
                self.clear_selection(ui);
            }
        }
        self.press = Some(p);
    }

    fn press_other(&mut self, ui: &mut Ui, button: Button, wid: u64, focused: bool, serial: u32, cx: &mut Cx) {
        if button == Button::Right && !self.selection.is_empty() {
            self.display_multi_select_menu(serial, cx);
            return;
        }
        let actions = self.click_actions(wid, cx);
        let action = match (button, focused) {
            (Button::Middle, true) => actions.middle_click_focused,
            (Button::Middle, false) => actions.middle_click_unfocused,
            (_, true) => actions.right_click_focused,
            (_, false) => actions.right_click_unfocused,
        };
        if action.is_menu() {
            self.display_context_menu(wid, serial, cx);
        } else {
            self.execute_click_action(ui, wid, &action);
        }
    }

    fn release_left(&mut self, ui: &mut Ui, hit: Option<NodeId>, over: Option<u64>, cx: &mut Cx) {
        if let Some(arrow) = self.arrow_press.take() {
            ui.set_active(arrow, false);
            if self.arrow_at(ui, hit) == Some(arrow) {
                let (value, page, upper) = ui.scroll_metrics(self.scrolled);
                let target = if arrow == self.left_arrow { (value - page).max(0.0) } else { (value + page).min(upper - page) };
                self.smooth_scroll_to(ui, target, cx);
            }
            return;
        }
        let Some(wid) = self.press.as_ref().map(|p| p.wid) else { return };
        self.finish_drag(ui, true, cx);
        if over == Some(wid) && self.buttons.contains_key(&wid) {
            self.on_clicked(ui, wid, cx);
        }
    }

    fn on_scroll(&mut self, ui: &mut Ui, hit: Option<NodeId>, over: Option<u64>, delta: f64, discrete: bool, cx: &mut Cx) {
        let Some(wid) = over else {
            if hit.is_some_and(|h| h == self.container || ui.ancestors(h).contains(&self.container)) {
                self.scroll_by(ui, delta as f32);
            }
            return;
        };
        let actions = self.click_actions(wid, cx);
        let action = if delta < -0.01 {
            actions.scroll_up
        } else if delta > 0.01 {
            actions.scroll_down
        } else {
            return;
        };
        if action.is_none() {
            self.scroll_by(ui, delta as f32);
            return;
        }
        if !discrete {
            self.scroll_acc += delta;
            if self.scroll_acc.abs() < 1.0 {
                return;
            }
            self.scroll_acc = 0.0;
        }
        self.execute_click_action(ui, wid, &action);
    }

    fn build_drag_group(&self, ui: &Ui, wid: u64) -> Option<DragGroup> {
        if self.selection.len() < 2 || !self.selection.contains(&wid) {
            return None;
        }
        let mut members: Vec<(u64, NodeId, usize)> = self
            .selection
            .iter()
            .filter_map(|w| {
                let b = self.buttons.get(w)?;
                Some((*w, b.node, ui.child_index(self.container, b.node)?))
            })
            .collect();
        if members.len() < 2 {
            return None;
        }
        members.sort_by_key(|m| m.2);
        let anchor_index = members.iter().position(|m| m.0 == wid)?;
        Some(DragGroup { members: members.into_iter().map(|(w, n, _)| (w, n)).collect(), anchor_index })
    }

    fn reorder_group(ui: &mut Ui, container: NodeId, group: &DragGroup, first_slot: i32) {
        if group.members.is_empty() {
            return;
        }
        let current_first = ui.child_index(container, group.members[0].1).unwrap_or(0) as i32;
        let indices: Vec<usize> =
            if first_slot >= current_first { (0..group.members.len()).rev().collect() } else { (0..group.members.len()).collect() };
        for i in indices {
            let node = group.members[i].1;
            let target = (first_slot + i as i32).max(0) as usize;
            if ui.child_index(container, node) != Some(target) {
                ui.reorder(container, node, target);
            }
        }
    }

    fn container_x(&self, ui: &Ui, x: f32) -> f32 {
        x - ui.alloc(self.container).x
    }

    fn update_ghost(&self, ui: &mut Ui, p: &Press, btn_w: f32, cx_pos: f32) {
        let Some(ghost) = &p.ghost else { return };
        let anchor = p.group.as_ref().map_or(0, |g| g.anchor_index) as f32;
        let gx = (cx_pos - p.start.2 - anchor * btn_w).max(0.0);
        let ca = ui.alloc(self.container);
        let clip = ui.alloc(self.scrolled);
        ui.overlay = Some((ghost.clone(), ca.x + gx, ca.y, clip));
        ui.needs_redraw = true;
    }

    fn drag_motion(&mut self, ui: &mut Ui, x: f32, cx: &mut Cx) {
        let cpos = self.container_x(ui, x);
        let Some(mut p) = self.press.take() else { return };
        let Some(node) = self.buttons.get(&p.wid).map(|b| b.node) else { return };
        if !p.dragging && (cpos - p.start.0).abs() > 5.0 {
            self.start_drag(ui, &mut p, node, cx);
        }
        if p.dragging {
            self.move_drag(ui, &mut p, node, cpos);
        }
        self.press = Some(p);
    }

    fn start_drag(&mut self, ui: &mut Ui, p: &mut Press, node: NodeId, cx: &mut Cx) {
        p.dragging = true;
        self.skip_clicked = true;
        ui.set_active(node, false);
        // Buttons may have been reordered by window updates since the press.
        p.start.1 = ui.child_index(self.container, node).unwrap_or(0) as i32;
        if p.group.is_some() {
            p.group = self.build_drag_group(ui, p.wid);
        }
        let n = ui.node(self.container).children.len() as i32;
        let group_len = p.group.as_ref().map_or(1, |g| g.members.len() as i32);
        let anchor = p.group.as_ref().map_or(0, |g| g.anchor_index as i32);
        if let Some(g) = &p.group {
            let first = (p.start.1 - anchor).clamp(1, (n - group_len).max(1));
            Self::reorder_group(ui, self.container, g, first);
            p.start.1 = first + anchor;
        }
        ui.layout(cx.te, cx.now);
        let a = ui.alloc(node);
        let s = ui.scale;
        let members: Vec<NodeId> = match &p.group {
            Some(g) => g.members.iter().map(|m| m.1).collect(),
            None => vec![node],
        };
        if let Some(mut composite) = Pixmap::new(((a.w * group_len as f32) * s).ceil().max(1.0) as u32, (a.h * s).ceil().max(1.0) as u32) {
            for (i, m) in members.iter().enumerate() {
                if let Some(pm) = ui.snapshot(*m, cx.te, cx.now) {
                    composite.draw_pixmap(
                        ((i as f32 * a.w) * s).round() as i32,
                        0,
                        pm.as_ref(),
                        &tiny_skia::PixmapPaint::default(),
                        tiny_skia::Transform::identity(),
                        None,
                    );
                }
            }
            p.ghost = Some(Rc::new(composite));
        }
        for m in members {
            ui.set_opacity_override(m, 0.0);
        }
    }

    fn move_drag(&mut self, ui: &mut Ui, p: &mut Press, node: NodeId, cpos: f32) {
        let btn_w = ui.alloc(node).w;
        if btn_w <= 0.0 {
            return;
        }
        self.update_ghost(ui, p, btn_w, cpos);
        let group_len = p.group.as_ref().map_or(1, |g| g.members.len() as i32);
        let anchor = p.group.as_ref().map_or(0, |g| g.anchor_index as i32);
        let raw = (cpos - p.start.0) / btn_w;
        let current = p.committed_offset;
        let hysteresis = 5.0 / btn_w;
        let slot = if raw > current as f32 + 0.5 {
            (raw + 0.5).floor() as i32
        } else if raw < current as f32 - 0.5 {
            (raw - 0.5).ceil() as i32
        } else {
            current
        };
        if slot == current {
            return;
        }
        let threshold = if slot > current { current as f32 + 0.5 + hysteresis } else { current as f32 - 0.5 - hysteresis };
        let crossed = if slot > current { raw >= threshold } else { raw <= threshold };
        if !crossed {
            return;
        }
        p.committed_offset = slot;
        let n = ui.node(self.container).children.len() as i32;
        if let Some(g) = &p.group {
            let first = (p.start.1 + slot - anchor).clamp(1, (n - group_len).max(1));
            Self::reorder_group(ui, self.container, g, first);
        } else {
            let target = (p.start.1 + slot).clamp(1, (n - 1).max(1));
            if ui.child_index(self.container, node) != Some(target as usize) {
                ui.reorder(self.container, node, target as usize);
            }
        }
    }

    fn end_drag_visuals(&self, ui: &mut Ui, p: &Press) {
        ui.overlay = None;
        ui.needs_redraw = true;
        let nodes: Vec<NodeId> = match &p.group {
            Some(g) => g.members.iter().map(|m| m.1).collect(),
            None => self.buttons.get(&p.wid).map(|b| b.node).into_iter().collect(),
        };
        for n in nodes {
            if ui.exists(n) {
                ui.set_opacity_override(n, 1.0);
            }
        }
    }

    /// For each of `movers` (tiled windows), in button order: the window whose column it should
    /// follow, i.e. the nearest tiled button before it on the same workspace (`None`: first column).
    fn placement_plan(&self, ui: &Ui, movers: &[u64]) -> Vec<(u64, Option<u64>)> {
        let by_node: HashMap<NodeId, u64> = self.buttons.iter().map(|(w, b)| (b.node, *w)).collect();
        let order: Vec<u64> = ui.node(self.container).children.iter().filter_map(|n| by_node.get(n).copied()).collect();
        let mut plan = Vec::new();
        for (i, wid) in order.iter().enumerate() {
            let b = &self.buttons[wid];
            if !movers.contains(wid) || !b.tiled {
                continue;
            }
            let after = order[..i].iter().rev().find(|w| {
                let o = &self.buttons[*w];
                o.tiled && o.workspace_id == b.workspace_id
            });
            plan.push((*wid, after.copied()));
        }
        plan
    }

    fn finish_drag(&mut self, ui: &mut Ui, commit: bool, cx: &mut Cx) {
        let Some(p) = self.press.take() else { return };
        if let Some(b) = self.buttons.get(&p.wid) {
            ui.set_active(b.node, false);
        }
        if !p.dragging {
            return;
        }
        self.end_drag_visuals(ui, &p);
        let mut pending = false;
        if commit {
            let movers: Vec<u64> = match &p.group {
                Some(g) => g.members.iter().map(|m| m.0).collect(),
                None => self
                    .buttons
                    .get(&p.wid)
                    .filter(|b| ui.child_index(self.container, b.node) != Some(p.start.1 as usize))
                    .map(|_| p.wid)
                    .into_iter()
                    .collect(),
            };
            let plan = self.placement_plan(ui, &movers);
            if p.group.is_some() {
                self.clear_selection(ui);
            }
            if !plan.is_empty() {
                pending = true;
                let keep_stacked = check_modifier(self.settings.multi_select_modifier());
                let (tx, id) = (cx.tx.clone(), self.id);
                std::thread::spawn(move || {
                    if let Err(e) = CompositorClient.place_windows(&plan, keep_stacked) {
                        tracing::error!("reposition failed: {}", e);
                    }
                    let _ = tx.send(Msg::Module(id, Box::new(DragDone)));
                });
            }
        }
        // Restore the compositor's order unless niri is about to report the new one.
        let snapshot = match self.deferred_snapshot.take() {
            Some(s) => Some(s),
            None if !pending => self.previous_snapshot.clone(),
            None => None,
        };
        if let Some(s) = snapshot {
            self.handle_window_update(ui, s, cx);
        }
    }

    fn set_hovered(&mut self, ui: &mut Ui, wid: Option<u64>, cx: &mut Cx) {
        if self.hovered == wid {
            return;
        }
        self.scroll_acc = 0.0;
        if let Some(old) = self.hovered.take() {
            if let Some(t) = self.tooltip_timer.take() {
                cx.cancel_timer(T_TOOLTIP | t);
            }
            if let Some(b) = self.buttons.get(&old) {
                ui.node_mut(b.node).tooltip = None;
                cx.requests.push(Request::HideTooltip);
            }
        }
        if let Some(new) = wid
            && self.settings.show_tooltip()
        {
            self.tooltip_timer = Some(new);
            cx.timer(T_TOOLTIP | new, Duration::from_millis(self.settings.tooltip_delay() as u64));
        }
        self.hovered = wid;
    }

    fn set_dnd_target(&mut self, ui: &mut Ui, wid: Option<u64>, cx: &mut Cx) {
        if self.dnd_target == wid {
            return;
        }
        if let Some(old) = self.dnd_target.take() {
            if let Some(b) = self.buttons.get(&old) {
                ui.remove_class(b.node, "drag-over");
                ui.set_drop(b.node, false);
            }
            if let Some(t) = self.dnd_timer.take() {
                cx.cancel_timer(T_DND | t);
            }
        }
        if let Some(b) = wid.and_then(|w| self.buttons.get(&w)) {
            ui.set_drop(b.node, true);
        }
        self.dnd_target = wid;
    }

    fn scroll_by(&self, ui: &mut Ui, delta: f32) {
        let (value, page, upper) = ui.scroll_metrics(self.scrolled);
        let step = page / 4.0;
        let max = (upper - page).max(0.0);
        ui.set_scroll(self.scrolled, (value + delta * step).clamp(0.0, max));
    }

    fn smooth_scroll_to(&mut self, ui: &mut Ui, target: f32, cx: &mut Cx) {
        let start = ui.scroll_metrics(self.scrolled).0;
        if (target - start).abs() < 0.1 {
            ui.set_scroll(self.scrolled, target);
            return;
        }
        self.smooth = Some((start, target, Instant::now()));
        cx.timer(T_SMOOTH, Duration::from_millis(16));
    }

    fn scroll_into_view(&mut self, ui: &mut Ui, wid: u64) {
        let Some(b) = self.buttons.get(&wid) else { return };
        let a = ui.alloc(b.node);
        let ca = ui.alloc(self.container);
        let (value, page, _) = ui.scroll_metrics(self.scrolled);
        let bx = a.x - ca.x;
        let right = bx + a.w;
        if bx < value {
            self.smooth = None;
            ui.set_scroll(self.scrolled, bx);
        } else if right > value + page {
            self.smooth = None;
            ui.set_scroll(self.scrolled, right - page);
        }
    }
}

impl Module for WindowButtons {
    fn id(&self) -> u64 {
        self.id
    }

    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx) {
        let owner = cx.module as u32 + 1;
        let root = ui.add_box(parent, "widget", false);
        ui.node_mut(root).owner = owner;
        ui.node_mut(root).cursor_pointer = self.cursor;
        let main = ui.add_box(root, "box", false);
        let make_arrow = |ui: &mut Ui, text: &str, side: &str, cursor: bool| {
            let b = ui.add_box(main, "button", false);
            ui.add_class(b, "flat");
            ui.add_class(b, "scroll-arrow");
            ui.add_class(b, side);
            ui.add_label(b, text, false);
            ui.set_disabled(b, true);
            ui.set_visible(b, false);
            if cursor {
                ui.node_mut(b).cursor_pointer = Some(true);
            }
            b
        };
        let cursor = !self.settings.cursor_configured();
        self.left_arrow = make_arrow(ui, self.settings.scroll_arrow_left(), "scroll-arrow-left", cursor);
        self.scrolled = ui.add(
            main,
            "scrolledwindow",
            crate::ui::Kind::Scroll { offset: 0.0, max_content: self.settings.max_taskbar_width_for_output(None) as f32, fill: false },
        );
        ui.node_mut(self.scrolled).expand = true;
        if cursor {
            ui.node_mut(self.scrolled).cursor_pointer = Some(false);
        }
        self.container = ui.add_box(self.scrolled, "box", false);
        ui.add_class(self.container, "niri-window-buttons");
        self.spacer = ui.add_box(self.container, "box", false);
        ui.set_size_request(self.spacer, 0.0, 0.0);
        self.right_arrow = make_arrow(ui, self.settings.scroll_arrow_right(), "scroll-arrow-right", cursor);
        self.main = main;
        let output = cx.output.to_string();
        self.apply_taskbar_sizing(ui, &output);
        self.audio = cx.shared.pulse.clone();
        let niri = &cx.shared.niri;
        let mut tracker = WindowTracker::from_state(&niri.windows, &niri.workspaces);
        let snap = tracker.snapshot(self.settings.only_current_workspace());
        self.tracker = Some(tracker);
        if let Some(s) = snap {
            self.handle_window_update(ui, s, cx);
        }
    }

    fn message(&mut self, ui: &mut Ui, msg: Box<dyn Any + Send>, cx: &mut Cx) {
        if msg.is::<DragDone>()
            && self.press.as_ref().is_none_or(|p| !p.dragging)
            && let Some(s) = self.previous_snapshot.clone()
        {
            self.handle_window_update(ui, s, cx);
        }
    }

    fn broadcast(&mut self, ui: &mut Ui, msg: &Msg, cx: &mut Cx) {
        match msg {
            Msg::Niri(ev) => {
                let filter = self.settings.only_current_workspace();
                let Some(snap) = self.tracker.get_or_insert_with(WindowTracker::new).process_event(ev, filter) else { return };
                if self.press.as_ref().is_some_and(|p| p.dragging) {
                    self.deferred_snapshot = Some(snap);
                    return;
                }
                self.handle_window_update(ui, snap, cx);
            }
            Msg::NiriDisconnected => {
                self.tracker = Some(WindowTracker::new());
            }
            Msg::Pulse(st) => {
                if self.settings.audio_indicator().enabled {
                    self.audio = st.clone();
                    self.update_button_audio_states(ui);
                }
            }
            Msg::Notification(n) => self.handle_notification(ui, n, cx),
            _ => {}
        }
    }

    fn pointer(&mut self, ui: &mut Ui, hit: Option<NodeId>, ev: &PEv, cx: &mut Cx) {
        let over = self.button_at(ui, hit);
        match ev {
            PEv::Motion { x, .. } => {
                if self.press.is_some() {
                    self.drag_motion(ui, *x, cx);
                }
                match &self.press {
                    Some(p) if p.dragging => {}
                    Some(p) => {
                        if let Some(b) = self.buttons.get(&p.wid) {
                            ui.set_active(b.node, over == Some(p.wid));
                        }
                        self.set_hovered(ui, over, cx);
                    }
                    None => self.set_hovered(ui, over, cx),
                }
            }
            PEv::Leave => {
                if self.press.is_some() {
                    self.finish_drag(ui, false, cx);
                }
                if let Some(arrow) = self.arrow_press.take() {
                    ui.set_active(arrow, false);
                }
                self.set_hovered(ui, None, cx);
                self.set_dnd_target(ui, None, cx);
            }
            PEv::Press { button, x, serial, .. } => {
                if *button == Button::Left
                    && let Some(arrow) = self.arrow_at(ui, hit)
                {
                    if crate::css::style::Dom::state(ui, arrow) & crate::css::style::ST_DISABLED == 0 {
                        ui.set_active(arrow, true);
                        self.arrow_press = Some(arrow);
                    }
                    return;
                }
                let Some(wid) = over else { return };
                if *button == Button::Left && self.in_audio_box(ui, hit, wid) {
                    let cfg = self.settings.audio_indicator();
                    if cfg.enabled && cfg.clickable {
                        let inputs = &self.buttons[&wid].audio_inputs;
                        if !inputs.is_empty() {
                            crate::services::pulse::toggle_sink_inputs(inputs);
                        }
                        return;
                    }
                }
                let focused = ui.has_class(self.buttons[&wid].node, "focused");
                match button {
                    Button::Left => self.press_left(ui, wid, focused, *x, cx),
                    Button::Middle | Button::Right => self.press_other(ui, *button, wid, focused, *serial, cx),
                    _ => {}
                }
            }
            PEv::Release { button: Button::Left, .. } => self.release_left(ui, hit, over, cx),
            PEv::Scroll { dx, dy, discrete } => {
                let delta = if dx.abs() > dy.abs() { *dx } else { *dy };
                self.on_scroll(ui, hit, over, delta, *discrete, cx);
            }
            PEv::DndMotion => {
                self.set_dnd_target(ui, over, cx);
                if let Some(wid) = over
                    && self.settings.drag_hover_focus()
                    && self.dnd_timer.is_none()
                {
                    if let Some(b) = self.buttons.get(&wid) {
                        ui.add_class(b.node, "drag-over");
                    }
                    self.dnd_timer = Some(wid);
                    cx.timer(T_DND | wid, Duration::from_millis(self.settings.drag_hover_focus_delay() as u64));
                }
            }
            PEv::DndLeave => self.set_dnd_target(ui, None, cx),
            _ => {}
        }
    }

    fn timer(&mut self, ui: &mut Ui, token: u64, cx: &mut Cx) {
        let wid = token & ID_MASK;
        match token & !ID_MASK {
            T_TOOLTIP => {
                if self.tooltip_timer == Some(wid) {
                    self.tooltip_timer = None;
                    if let Some(b) = self.buttons.get(&wid)
                        && let Some(t) = &b.title
                    {
                        ui.node_mut(b.node).tooltip = Some(crate::markup::escape(t));
                        cx.requests.push(Request::TooltipNow);
                    }
                }
            }
            T_DND => {
                // `dnd_timer` stays set so hovering on doesn't refocus until the target changes.
                if self.dnd_timer == Some(wid) {
                    run_window_action(wid, WindowAction::FocusWindow);
                }
            }
            T_SMOOTH => {
                if let Some((start, target, t0)) = self.smooth {
                    let progress = (t0.elapsed().as_secs_f32() * 1000.0 / 150.0).min(1.0);
                    ui.set_scroll(self.scrolled, start + (target - start) * crate::ui::ease_out_cubic(progress));
                    if progress >= 1.0 {
                        self.smooth = None;
                    } else {
                        cx.timer(T_SMOOTH, Duration::from_millis(16));
                    }
                }
            }
            _ => {}
        }
    }

    fn menu_activate(&mut self, ui: &mut Ui, item: u64, _cx: &mut Cx) {
        match self.menu.take() {
            Some(MenuCtx::Window { wid, app_id, title }) => {
                let Some(m) = self.settings.context_menu().get(item as usize).cloned() else { return };
                if let Some(cmd) = &m.command {
                    execute_command(cmd, wid, app_id.as_deref(), title.as_deref());
                } else if let Some(a) = &m.action {
                    self.perform_window_action(ui, wid, a);
                }
            }
            Some(MenuCtx::Multi { windows }) => {
                let Some(m) = self.settings.multi_select_menu().get(item as usize).cloned() else { return };
                if let Some(cmd) = &m.command {
                    let ids = windows.iter().map(|w| w.to_string()).collect::<Vec<_>>().join(",");
                    spawn_command(cmd.replace("{window_ids}", &ids));
                } else if let Some(a) = m.action {
                    run_multi_select_action(windows, a);
                }
                self.clear_selection(ui);
            }
            None => {}
        }
    }

    fn menu_closed(&mut self, _ui: &mut Ui, _cx: &mut Cx) {
        self.menu = None;
    }

    fn after_layout(&mut self, ui: &mut Ui, cx: &mut Cx) {
        let ids: Vec<u64> = self.buttons.keys().copied().collect();
        for id in ids {
            self.render_icon(ui, id, cx.scale);
        }
        let output = cx.output.to_string();
        let viewport = ui.alloc(self.main).w.round() as i32;
        if viewport != self.viewport {
            self.viewport = viewport;
            if !self.settings.proportional_button_width() && !self.settings.fill_available_width(Some(&output)) {
                self.apply_uniform_widths(ui, &output);
            }
        }
        self.update_spacer(ui, &output);
        if ui.is_layout_dirty() {
            return;
        }
        if let Some(wid) = self.scroll_to.take() {
            self.scroll_into_view(ui, wid);
        }
        let (mut value, page, upper) = ui.scroll_metrics(self.scrolled);
        let max = (upper - page).max(0.0);
        if value > max + 0.5 && self.smooth.is_none() {
            ui.set_scroll(self.scrolled, max);
            value = max;
        }
        let overflow = upper > page + 0.5;
        ui.set_visible(self.left_arrow, overflow);
        ui.set_visible(self.right_arrow, overflow);
        if overflow {
            ui.set_disabled(self.left_arrow, value < 0.5);
            ui.set_disabled(self.right_arrow, value >= upper - page - 0.5);
        }
    }
}
