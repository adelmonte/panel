use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Deref;

use niri_ipc::{Action, Event, Reply, Request, Workspace, socket::Socket};

#[derive(Debug, thiserror::Error)]
pub enum ModuleError {
    #[error("niri IPC: {0}")]
    CompositorIpc(#[from] std::io::Error),
    #[error("niri replied with an error: {0}")]
    CompositorReply(String),
    #[error("unexpected niri response, expected {0}")]
    UnexpectedResponse(&'static str),
}

impl ModuleError {
    fn unexpected_response(expected: &'static str, _got: niri_ipc::Response) -> Self {
        ModuleError::UnexpectedResponse(expected)
    }
}

#[derive(Debug, Clone)]
pub struct CompositorClient;

impl CompositorClient {
    pub fn focus_window(&self, window_id: u64) -> Result<(), ModuleError> {
        send_action(Action::FocusWindow { id: window_id })
    }

    pub fn close_window(&self, window_id: u64) -> Result<(), ModuleError> {
        send_action(Action::CloseWindow { id: Some(window_id) })
    }

    pub fn maximize_window_column(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MaximizeColumn {})
    }

    pub fn maximize_window_to_edges(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focus_window(window_id)?;
        send_action(Action::MaximizeWindowToEdges { id: Some(window_id) })
    }

    pub fn center_column(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::CenterColumn {})
    }

    pub fn fullscreen_window(&self, window_id: u64) -> Result<(), ModuleError> {
        send_action(Action::FullscreenWindow { id: Some(window_id) })
    }

    pub fn toggle_floating(&self, window_id: u64) -> Result<(), ModuleError> {
        send_action(Action::ToggleWindowFloating { id: Some(window_id) })
    }

    pub fn center_window(&self, window_id: u64) -> Result<(), ModuleError> {
        send_action(Action::CenterWindow { id: Some(window_id) })
    }

    pub fn center_visible_columns(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::CenterVisibleColumns {})
    }

    pub fn expand_column_to_available_width(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::ExpandColumnToAvailableWidth {})
    }

    pub fn toggle_windowed_fullscreen(&self, window_id: u64) -> Result<(), ModuleError> {
        send_action(Action::ToggleWindowedFullscreen { id: Some(window_id) })
    }

    pub fn consume_window_into_column(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::ConsumeWindowIntoColumn {})
    }

    pub fn expel_window_from_column(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::ExpelWindowFromColumn {})
    }

    pub fn reset_window_height(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::ResetWindowHeight { id: None })
    }

    pub fn switch_preset_column_width(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::SwitchPresetColumnWidth {})
    }

    pub fn switch_preset_window_height(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::SwitchPresetWindowHeight { id: None })
    }

    pub fn move_window_to_workspace_down(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveWindowToWorkspaceDown { focus: false })
    }

    pub fn move_window_to_workspace_up(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveWindowToWorkspaceUp { focus: false })
    }

    pub fn move_window_to_monitor_left(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveWindowToMonitorLeft {})
    }

    pub fn move_window_to_monitor_right(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveWindowToMonitorRight {})
    }

    pub fn move_window_to_monitor_up(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveWindowToMonitorUp {})
    }

    pub fn move_window_to_monitor_down(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveWindowToMonitorDown {})
    }

    pub fn toggle_column_tabbed_display(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::ToggleColumnTabbedDisplay {})
    }

    pub fn focus_workspace_previous(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::FocusWorkspacePrevious {})
    }

    pub fn move_column_left(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveColumnLeft {})
    }

    pub fn move_column_right(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveColumnRight {})
    }

    pub fn move_column_to_first(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveColumnToFirst {})
    }

    pub fn move_column_to_last(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveColumnToLast {})
    }

    pub fn move_window_down(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveWindowDown {})
    }

    pub fn move_window_up(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveWindowUp {})
    }

    pub fn move_window_down_or_to_workspace_down(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveWindowDownOrToWorkspaceDown {})
    }

    pub fn move_window_up_or_to_workspace_up(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveWindowUpOrToWorkspaceUp {})
    }

    pub fn move_column_left_or_to_monitor_left(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveColumnLeftOrToMonitorLeft {})
    }

    pub fn move_column_right_or_to_monitor_right(&self, window_id: u64) -> Result<(), ModuleError> {
        self.focused_action(window_id, Action::MoveColumnRightOrToMonitorRight {})
    }

    fn focused_action(&self, window_id: u64, action: Action) -> Result<(), ModuleError> {
        self.focus_window(window_id)?;
        send_action(action)
    }

    /// Moves each window's column right after the column of its paired window (to the
    /// first column for `None`), one after another, then restores the focus.
    pub fn place_windows(&self, plan: &[(u64, Option<u64>)], keep_stacked: bool) -> Result<(), ModuleError> {
        let original_focus = query_windows()?.iter().find(|w| w.is_focused).map(|w| w.id);
        let mut moved = false;
        for &(window_id, after) in plan {
            if let Err(e) = self.place_window(window_id, after, keep_stacked, &mut moved) {
                tracing::error!("moving window {} failed: {}", window_id, e);
            }
        }
        if let Some(focus) = original_focus.filter(|_| moved) {
            self.focus_window(focus)?;
        }
        Ok(())
    }

    fn place_window(&self, window_id: u64, after: Option<u64>, keep_stacked: bool, moved: &mut bool) -> Result<(), ModuleError> {
        fn find(windows: &[niri_ipc::Window], id: u64) -> Option<(Option<u64>, (usize, usize))> {
            windows.iter().find(|w| w.id == id).and_then(|w| Some((w.workspace_id, w.layout.pos_in_scrolling_layout?)))
        }
        let mut windows = query_windows()?;
        let Some((workspace, (_, tile))) = find(&windows, window_id) else { return Ok(()) };
        if tile > 1 && !keep_stacked {
            self.focus_window(window_id)?;
            *moved = true;
            send_action(Action::ExpelWindowFromColumn {})?;
            windows = query_windows()?;
        }
        let Some((_, (current, _))) = find(&windows, window_id) else { return Ok(()) };
        let target = match after {
            None => 1,
            Some(a) => match find(&windows, a) {
                Some((ws, (col, _))) if ws == workspace && col < current => col + 1,
                Some((ws, (col, _))) if ws == workspace && col > current => col,
                _ => return Ok(()),
            },
        };
        if target != current {
            self.focus_window(window_id)?;
            *moved = true;
            send_action(Action::MoveColumnToIndex { index: target })?;
        }
        Ok(())
    }
}

pub fn query_windows() -> Result<Vec<niri_ipc::Window>, ModuleError> {
    match send_request(Request::Windows)? {
        Ok(niri_ipc::Response::Windows(windows)) => Ok(windows),
        Ok(other) => Err(ModuleError::unexpected_response("Windows", other)),
        Err(msg) => Err(ModuleError::CompositorReply(msg)),
    }
}

fn send_action(action: Action) -> Result<(), ModuleError> {
    validate_handled(send_request(Request::Action(action))?)
}

fn send_request(request: Request) -> Result<Reply, ModuleError> {
    Socket::connect()
        .map_err(ModuleError::CompositorIpc)?
        .send(request)
        .map_err(ModuleError::CompositorIpc)
}

fn validate_handled(response: Reply) -> Result<(), ModuleError> {
    match response {
        Ok(niri_ipc::Response::Handled) => Ok(()),
        Ok(other) => Err(ModuleError::unexpected_response("Handled", other)),
        Err(msg) => Err(ModuleError::CompositorReply(msg)),
    }
}

#[derive(Debug)]
pub struct WindowTracker {
    state: Option<TrackerState>,
    floating_anchors: HashMap<u64, u64>,
}

#[derive(Debug)]
enum TrackerState {
    WindowsOnly(Vec<niri_ipc::Window>),
    WorkspacesOnly(Vec<Workspace>),
    Ready {
        windows: BTreeMap<u64, niri_ipc::Window>,
        workspaces: BTreeMap<u64, Workspace>,
        last_focused_per_workspace: BTreeMap<u64, u64>,
    },
}

/// Records `id` as the last focused tiled window of its workspace.
fn remember_focus(windows: &BTreeMap<u64, niri_ipc::Window>, last_focused: &mut BTreeMap<u64, u64>, id: u64) {
    if let Some(ws_id) = windows.get(&id).filter(|w| w.layout.pos_in_scrolling_layout.is_some()).and_then(|w| w.workspace_id) {
        last_focused.insert(ws_id, id);
    }
}

impl WindowTracker {
    pub fn new() -> Self {
        Self { state: None, floating_anchors: HashMap::new() }
    }

    /// Starts from an already known compositor state (module created mid-stream).
    pub fn from_state(windows: &BTreeMap<u64, niri_ipc::Window>, workspaces: &BTreeMap<u64, Workspace>) -> Self {
        let state = (!workspaces.is_empty() || !windows.is_empty()).then(|| TrackerState::Ready {
            windows: windows.clone(),
            workspaces: workspaces.clone(),
            last_focused_per_workspace: BTreeMap::new(),
        });
        Self { state, floating_anchors: HashMap::new() }
    }

    pub fn snapshot(&mut self, filter_workspace: bool) -> Option<WindowSnapshot> {
        if let Some(TrackerState::Ready { windows, workspaces, last_focused_per_workspace }) = &self.state {
            Some(Self::generate_snapshot(windows, workspaces, last_focused_per_workspace, &mut self.floating_anchors, filter_workspace))
        } else {
            None
        }
    }

    pub fn process_event(&mut self, event: &Event, filter_workspace: bool) -> Option<WindowSnapshot> {
        use TrackerState::*;

        let event = event.clone();
        match event {
            Event::WindowsChanged { windows } => {
                self.state = match self.state.take() {
                    Some(WorkspacesOnly(ws)) => Some(Ready {
                        windows: windows.iter().map(|w| (w.id, w.clone())).collect(),
                        workspaces: ws.into_iter().map(|w| (w.id, w)).collect(),
                        last_focused_per_workspace: BTreeMap::new(),
                    }),
                    Some(Ready { workspaces, last_focused_per_workspace, .. }) => Some(Ready {
                        windows: windows.iter().map(|w| (w.id, w.clone())).collect(),
                        workspaces,
                        last_focused_per_workspace,
                    }),
                    _ => Some(WindowsOnly(windows)),
                };
            }
            Event::WorkspacesChanged { workspaces } => {
                self.state = match self.state.take() {
                    Some(WindowsOnly(wins)) => Some(Ready {
                        windows: wins.iter().map(|w| (w.id, w.clone())).collect(),
                        workspaces: workspaces.into_iter().map(|w| (w.id, w)).collect(),
                        last_focused_per_workspace: BTreeMap::new(),
                    }),
                    Some(Ready { windows, last_focused_per_workspace, .. }) => Some(Ready {
                        windows,
                        workspaces: workspaces.into_iter().map(|w| (w.id, w)).collect(),
                        last_focused_per_workspace,
                    }),
                    _ => Some(WorkspacesOnly(workspaces)),
                };
            }
            Event::WindowClosed { id } => {
                if let Some(Ready { windows, last_focused_per_workspace, .. }) = &mut self.state {
                    windows.remove(&id);
                    last_focused_per_workspace.retain(|_, w| *w != id);
                }
                self.floating_anchors.remove(&id);
                self.floating_anchors.retain(|_, anchor_id| *anchor_id != id);
            }
            Event::WindowOpenedOrChanged { window } => {
                if let Some(Ready { windows, last_focused_per_workspace, .. }) = &mut self.state {
                    if window.is_focused {
                        if let Some(old_focused) = windows.values().find(|w| w.is_focused).map(|w| w.id) {
                            remember_focus(windows, last_focused_per_workspace, old_focused);
                        }
                        for w in windows.values_mut() {
                            w.is_focused = false;
                        }
                    }
                    windows.insert(window.id, window);
                }
            }
            Event::WindowFocusChanged { id } => {
                if let Some(Ready { windows, last_focused_per_workspace, .. }) = &mut self.state {
                    if let Some(old_focused) = windows.values().find(|w| w.is_focused).map(|w| w.id) {
                        remember_focus(windows, last_focused_per_workspace, old_focused);
                    }
                    for window in windows.values_mut() {
                        window.is_focused = Some(window.id) == id;
                    }
                    if let Some(focused_id) = id {
                        remember_focus(windows, last_focused_per_workspace, focused_id);
                    }
                }
            }
            Event::WorkspaceActivated { id, focused } => {
                if let Some(Ready { workspaces, .. }) = &mut self.state {
                    let activated_output = workspaces.get(&id).and_then(|ws| ws.output.clone());
                    for ws in workspaces.values_mut() {
                        if ws.output == activated_output {
                            ws.is_active = ws.id == id;
                        }
                        if focused {
                            ws.is_focused = ws.id == id;
                        }
                    }
                }
            }
            Event::WorkspaceActiveWindowChanged { workspace_id, active_window_id } => {
                if let Some(Ready { workspaces, .. }) = &mut self.state
                    && let Some(ws) = workspaces.get_mut(&workspace_id)
                {
                    ws.active_window_id = active_window_id;
                }
            }
            Event::WindowUrgencyChanged { id, urgent } => {
                if let Some(Ready { windows, .. }) = &mut self.state
                    && let Some(window) = windows.get_mut(&id)
                {
                    window.is_urgent = urgent;
                }
            }
            Event::WindowLayoutsChanged { changes } => {
                if let Some(Ready { windows, .. }) = &mut self.state {
                    for (win_id, layout) in changes {
                        if let Some(window) = windows.get_mut(&win_id) {
                            window.layout = layout;
                        } else {
                            tracing::warn!(win_id, ?layout, "layout update for unknown window");
                        }
                    }
                }
            }
            _ => {}
        }

        self.snapshot(filter_workspace)
    }

    fn generate_snapshot(
        windows: &BTreeMap<u64, niri_ipc::Window>,
        workspaces: &BTreeMap<u64, Workspace>,
        last_focused_per_workspace: &BTreeMap<u64, u64>,
        floating_anchors: &mut HashMap<u64, u64>,
        filter_workspace: bool,
    ) -> WindowSnapshot {
        struct WindowWithWorkspace<'a> {
            window: &'a niri_ipc::Window,
            workspace: &'a Workspace,
        }

        let active_workspace_per_output: HashMap<_, _> = workspaces
            .values()
            .filter(|ws| ws.is_active)
            .filter_map(|ws| ws.output.as_ref().map(|output| (output.clone(), ws.id)))
            .collect();

        let mut window_workspace_pairs: Vec<_> = windows
            .values()
            .filter_map(|window| {
                let ws = workspaces.get(&window.workspace_id?)?;
                if filter_workspace {
                    let is_active_on_output = ws.output.as_ref().and_then(|output| active_workspace_per_output.get(output)) == Some(&ws.id);
                    if !is_active_on_output {
                        return None;
                    }
                }
                Some(WindowWithWorkspace { window, workspace: ws })
            })
            .collect();

        let mut position_map: HashMap<u64, (usize, usize)> = HashMap::new();

        for ws_id in window_workspace_pairs.iter().map(|p| p.workspace.id).collect::<BTreeSet<_>>() {
            let fallback_anchor_win_id = last_focused_per_workspace.get(&ws_id).copied();
            let fallback_anchor_pos = fallback_anchor_win_id
                .and_then(|win_id| {
                    window_workspace_pairs.iter()
                        .find(|p| p.window.id == win_id)
                        .and_then(|p| p.window.layout.pos_in_scrolling_layout)
                })
                .unwrap_or_else(|| {
                    window_workspace_pairs.iter()
                        .filter(|p| p.workspace.id == ws_id)
                        .filter_map(|p| p.window.layout.pos_in_scrolling_layout)
                        .max()
                        .unwrap_or((0, 0))
                });

            let floating_ids: Vec<u64> = window_workspace_pairs.iter()
                .filter(|p| p.workspace.id == ws_id && p.window.layout.pos_in_scrolling_layout.is_none())
                .map(|p| p.window.id)
                .collect();

            for float_id in floating_ids {
                let stable_pos = floating_anchors.get(&float_id)
                    .and_then(|anchor_id| {
                        window_workspace_pairs.iter()
                            .find(|p| p.window.id == *anchor_id)
                            .and_then(|p| p.window.layout.pos_in_scrolling_layout)
                    });

                let pos = match stable_pos {
                    Some(p) => p,
                    None => {
                        if let Some(win_id) = fallback_anchor_win_id {
                            floating_anchors.insert(float_id, win_id);
                        }
                        fallback_anchor_pos
                    }
                };

                position_map.insert(float_id, (pos.0, pos.1 + 1));
            }
        }

        window_workspace_pairs.sort_by(|a, b| {
            a.workspace.idx
                .cmp(&b.workspace.idx)
                .then_with(|| {
                    let a_pos = a.window.layout.pos_in_scrolling_layout.or_else(|| position_map.get(&a.window.id).copied()).unwrap_or((usize::MAX, 0));
                    let b_pos = b.window.layout.pos_in_scrolling_layout.or_else(|| position_map.get(&b.window.id).copied()).unwrap_or((usize::MAX, 0));
                    a_pos.cmp(&b_pos)
                })
                .then_with(|| a.window.id.cmp(&b.window.id))
        });

        // With no window focused (e.g. an empty workspace or a layer-shell surface has focus),
        // highlight the window niri would focus on the focused workspace.
        let has_focused = window_workspace_pairs.iter().any(|pair| pair.window.is_focused);
        let highlight_window = if has_focused {
            None
        } else {
            workspaces.values().find(|ws| ws.is_focused).and_then(|ws| {
                ws.active_window_id
                    .or_else(|| last_focused_per_workspace.get(&ws.id).copied())
                    .or_else(|| window_workspace_pairs.iter().find(|pair| pair.workspace.id == ws.id).map(|pair| pair.window.id))
            })
        };

        window_workspace_pairs
            .into_iter()
            .map(|pair| {
                let mut window_copy = pair.window.clone();
                if !window_copy.is_focused && Some(window_copy.id) == highlight_window {
                    window_copy.is_focused = true;
                }
                WindowInfo {
                    inner: window_copy,
                    output_name: pair.workspace.output.clone(),
                }
            })
            .collect()
    }
}


pub type WindowSnapshot = Vec<WindowInfo>;

#[derive(Debug, Clone)]
pub struct WindowInfo {
    inner: niri_ipc::Window,
    output_name: Option<String>,
}

impl WindowInfo {
    pub fn get_output(&self) -> Option<&str> {
        self.output_name.as_deref()
    }
}

impl Deref for WindowInfo {
    type Target = niri_ipc::Window;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

