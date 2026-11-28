use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Deref;

use niri_ipc::{Action, Event, Request, Response};

use super::settings::{MultiSelectAction, WindowAction};
use crate::services::niri::{self, NiriState};

impl WindowAction {
    /// The niri action for this window action, and whether the window must be focused first
    /// because the action works on the focused window or column.
    fn niri(&self, id: u64) -> Option<(bool, Action)> {
        use WindowAction as W;
        Some(match self {
            W::None | W::Menu | W::ToggleTitle => return None,
            W::FocusWindow => (false, Action::FocusWindow { id }),
            W::CloseWindow => (false, Action::CloseWindow { id: Some(id) }),
            W::FullscreenWindow => (false, Action::FullscreenWindow { id: Some(id) }),
            W::ToggleWindowedFullscreen => (false, Action::ToggleWindowedFullscreen { id: Some(id) }),
            W::ToggleWindowFloating => (false, Action::ToggleWindowFloating { id: Some(id) }),
            W::CenterWindow => (false, Action::CenterWindow { id: Some(id) }),
            W::MaximizeWindowToEdges => (true, Action::MaximizeWindowToEdges { id: Some(id) }),
            W::MaximizeColumn => (true, Action::MaximizeColumn {}),
            W::CenterColumn => (true, Action::CenterColumn {}),
            W::CenterVisibleColumns => (true, Action::CenterVisibleColumns {}),
            W::ExpandColumnToAvailableWidth => (true, Action::ExpandColumnToAvailableWidth {}),
            W::ConsumeWindowIntoColumn => (true, Action::ConsumeWindowIntoColumn {}),
            W::ExpelWindowFromColumn => (true, Action::ExpelWindowFromColumn {}),
            W::ResetWindowHeight => (true, Action::ResetWindowHeight { id: None }),
            W::SwitchPresetColumnWidth => (true, Action::SwitchPresetColumnWidth {}),
            W::SwitchPresetWindowHeight => (true, Action::SwitchPresetWindowHeight { id: None }),
            W::MoveWindowToWorkspaceDown => (true, Action::MoveWindowToWorkspaceDown { focus: false }),
            W::MoveWindowToWorkspaceUp => (true, Action::MoveWindowToWorkspaceUp { focus: false }),
            W::MoveWindowToMonitorLeft => (true, Action::MoveWindowToMonitorLeft {}),
            W::MoveWindowToMonitorRight => (true, Action::MoveWindowToMonitorRight {}),
            W::MoveWindowToMonitorUp => (true, Action::MoveWindowToMonitorUp {}),
            W::MoveWindowToMonitorDown => (true, Action::MoveWindowToMonitorDown {}),
            W::ToggleColumnTabbedDisplay => (true, Action::ToggleColumnTabbedDisplay {}),
            W::FocusWorkspacePrevious => (true, Action::FocusWorkspacePrevious {}),
            W::MoveColumnLeft => (true, Action::MoveColumnLeft {}),
            W::MoveColumnRight => (true, Action::MoveColumnRight {}),
            W::MoveColumnToFirst => (true, Action::MoveColumnToFirst {}),
            W::MoveColumnToLast => (true, Action::MoveColumnToLast {}),
            W::MoveWindowDown => (true, Action::MoveWindowDown {}),
            W::MoveWindowUp => (true, Action::MoveWindowUp {}),
            W::MoveWindowDownOrToWorkspaceDown => (true, Action::MoveWindowDownOrToWorkspaceDown {}),
            W::MoveWindowUpOrToWorkspaceUp => (true, Action::MoveWindowUpOrToWorkspaceUp {}),
            W::MoveColumnLeftOrToMonitorLeft => (true, Action::MoveColumnLeftOrToMonitorLeft {}),
            W::MoveColumnRightOrToMonitorRight => (true, Action::MoveColumnRightOrToMonitorRight {}),
        })
    }

    /// Runs the action on window `id`. Blocks on niri IPC, so call it off the UI thread.
    pub fn run(&self, id: u64) -> Result<(), String> {
        let Some((focus_first, action)) = self.niri(id) else { return Ok(()) };
        if focus_first {
            niri::action(Action::FocusWindow { id })?;
        }
        niri::action(action)
    }
}

impl MultiSelectAction {
    pub fn window_action(&self) -> WindowAction {
        use MultiSelectAction as M;
        use WindowAction as W;
        match self {
            M::CloseWindows => W::CloseWindow,
            M::MoveToWorkspaceUp => W::MoveWindowToWorkspaceUp,
            M::MoveToWorkspaceDown => W::MoveWindowToWorkspaceDown,
            M::MoveToMonitorLeft => W::MoveWindowToMonitorLeft,
            M::MoveToMonitorRight => W::MoveWindowToMonitorRight,
            M::MoveToMonitorUp => W::MoveWindowToMonitorUp,
            M::MoveToMonitorDown => W::MoveWindowToMonitorDown,
            M::MoveColumnLeft => W::MoveColumnLeft,
            M::MoveColumnRight => W::MoveColumnRight,
            M::ToggleFloating => W::ToggleWindowFloating,
            M::FullscreenWindows => W::FullscreenWindow,
            M::MaximizeColumns => W::MaximizeColumn,
            M::CenterColumns => W::CenterColumn,
            M::ConsumeIntoColumn => W::ConsumeWindowIntoColumn,
            M::ToggleTabbedDisplay => W::ToggleColumnTabbedDisplay,
        }
    }
}

fn query_windows() -> Result<Vec<niri_ipc::Window>, String> {
    match niri::request(Request::Windows).map_err(|e| e.to_string())? {
        Ok(Response::Windows(windows)) => Ok(windows),
        Ok(other) => Err(format!("unexpected response: {other:?}")),
        Err(e) => Err(e),
    }
}

/// Moves each window's column right after the column of its paired window (to the first
/// column for `None`), one after another, then restores the focus. Blocks on niri IPC.
pub fn place_windows(plan: &[(u64, Option<u64>)], keep_stacked: bool) -> Result<(), String> {
    let original_focus = query_windows()?.iter().find(|w| w.is_focused).map(|w| w.id);
    let mut moved = false;
    for &(window_id, after) in plan {
        if let Err(e) = place_window(window_id, after, keep_stacked, &mut moved) {
            tracing::error!("moving window {} failed: {}", window_id, e);
        }
    }
    if let Some(focus) = original_focus.filter(|_| moved) {
        niri::action(Action::FocusWindow { id: focus })?;
    }
    Ok(())
}

fn place_window(window_id: u64, after: Option<u64>, keep_stacked: bool, moved: &mut bool) -> Result<(), String> {
    fn find(windows: &[niri_ipc::Window], id: u64) -> Option<(Option<u64>, (usize, usize))> {
        windows.iter().find(|w| w.id == id).and_then(|w| Some((w.workspace_id, w.layout.pos_in_scrolling_layout?)))
    }
    let mut windows = query_windows()?;
    let Some((workspace, (_, tile))) = find(&windows, window_id) else { return Ok(()) };
    if tile > 1 && !keep_stacked {
        niri::action(Action::FocusWindow { id: window_id })?;
        *moved = true;
        niri::action(Action::ExpelWindowFromColumn {})?;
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
        niri::action(Action::FocusWindow { id: window_id })?;
        *moved = true;
        niri::action(Action::MoveColumnToIndex { index: target })?;
    }
    Ok(())
}

/// What the taskbar remembers on top of niri's state: the last focused tiled window of each
/// workspace, and which tiled window each floating window is listed next to.
#[derive(Debug, Default)]
pub struct FocusHistory {
    focused: Option<u64>,
    last_focused: BTreeMap<u64, u64>,
    floating_anchors: HashMap<u64, u64>,
}

impl FocusHistory {
    /// Updates the history after `ev` has been applied to `niri`.
    pub fn update(&mut self, niri: &NiriState, ev: &Event) {
        if let Event::WindowClosed { id } = ev {
            self.last_focused.retain(|_, w| w != id);
            self.floating_anchors.remove(id);
            self.floating_anchors.retain(|_, anchor| anchor != id);
        }
        let focused = niri.windows.values().find(|w| w.is_focused).map(|w| w.id);
        if focused != self.focused {
            for id in [self.focused, focused].into_iter().flatten() {
                if let Some(w) = niri.windows.get(&id).filter(|w| w.layout.pos_in_scrolling_layout.is_some())
                    && let Some(ws) = w.workspace_id
                {
                    self.last_focused.insert(ws, id);
                }
            }
            self.focused = focused;
        }
    }

    /// The windows to show, ordered by output, workspace, column and tile, with floating
    /// windows placed after their anchor.
    pub fn snapshot(&mut self, niri: &NiriState, filter_workspace: bool) -> Option<WindowSnapshot> {
        if !niri.ready {
            return None;
        }
        let workspaces = &niri.workspaces;
        let mut pairs: Vec<(&niri_ipc::Window, &niri_ipc::Workspace)> = niri
            .windows
            .values()
            .filter_map(|w| {
                let ws = workspaces.get(&w.workspace_id?)?;
                (!filter_workspace || ws.is_active).then_some((w, ws))
            })
            .collect();
        let pos_of = |pairs: &[(&niri_ipc::Window, &niri_ipc::Workspace)], id: u64| {
            pairs.iter().find(|(w, _)| w.id == id).and_then(|(w, _)| w.layout.pos_in_scrolling_layout)
        };

        let mut floating_pos: HashMap<u64, (usize, usize)> = HashMap::new();
        for ws_id in pairs.iter().map(|(_, ws)| ws.id).collect::<BTreeSet<_>>() {
            let fallback_id = self.last_focused.get(&ws_id).copied();
            let fallback_pos = fallback_id.and_then(|id| pos_of(&pairs, id)).unwrap_or_else(|| {
                pairs.iter().filter(|(_, ws)| ws.id == ws_id).filter_map(|(w, _)| w.layout.pos_in_scrolling_layout).max().unwrap_or((0, 0))
            });
            for (w, _) in pairs.iter().filter(|(w, ws)| ws.id == ws_id && w.layout.pos_in_scrolling_layout.is_none()) {
                let anchored = self.floating_anchors.get(&w.id).and_then(|a| pos_of(&pairs, *a));
                let pos = match anchored {
                    Some(p) => p,
                    None => {
                        if let Some(a) = fallback_id {
                            self.floating_anchors.insert(w.id, a);
                        }
                        fallback_pos
                    }
                };
                floating_pos.insert(w.id, (pos.0, pos.1 + 1));
            }
        }

        let key = |w: &niri_ipc::Window| w.layout.pos_in_scrolling_layout.or_else(|| floating_pos.get(&w.id).copied()).unwrap_or((usize::MAX, 0));
        pairs.sort_by(|(a, aws), (b, bws)| (&aws.output, aws.idx).cmp(&(&bws.output, bws.idx)).then_with(|| key(a).cmp(&key(b))).then_with(|| a.id.cmp(&b.id)));

        // With no window focused (an empty workspace, or a layer-shell surface has focus),
        // highlight the window niri would focus on the focused workspace.
        let highlight = if pairs.iter().any(|(w, _)| w.is_focused) {
            None
        } else {
            workspaces.values().find(|ws| ws.is_focused).and_then(|ws| {
                ws.active_window_id
                    .or_else(|| self.last_focused.get(&ws.id).copied())
                    .or_else(|| pairs.iter().find(|(_, pws)| pws.id == ws.id).map(|(w, _)| w.id))
            })
        };

        Some(
            pairs
                .into_iter()
                .map(|(w, ws)| {
                    let mut inner = w.clone();
                    inner.is_focused |= Some(w.id) == highlight;
                    WindowInfo { inner, output_name: ws.output.clone() }
                })
                .collect(),
        )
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

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn ws(id: u64, idx: u8, output: &str, active: bool, focused: bool) -> Value {
        json!({"id": id, "idx": idx, "name": null, "output": output, "is_urgent": false, "is_active": active, "is_focused": focused, "active_window_id": null})
    }

    fn win(id: u64, ws: u64, pos: Option<(usize, usize)>, focused: bool) -> Value {
        json!({"id": id, "title": "t", "app_id": "a", "pid": null, "workspace_id": ws, "is_focused": focused, "is_floating": pos.is_none(),
               "is_urgent": false, "layout": {"pos_in_scrolling_layout": pos, "tile_size": [100.0, 100.0], "window_size": [100, 100],
               "tile_pos_in_workspace_view": null, "window_offset_in_tile": [0.0, 0.0]}, "focus_timestamp": null})
    }

    fn apply(niri: &mut NiriState, history: &mut FocusHistory, ev: Value) {
        let ev: Event = serde_json::from_value(ev).unwrap();
        niri.apply(&ev);
        history.update(niri, &ev);
    }

    fn ids(snap: &WindowSnapshot) -> Vec<u64> {
        snap.iter().map(|w| w.id).collect()
    }

    fn setup() -> (NiriState, FocusHistory) {
        let (mut niri, mut history) = (NiriState::default(), FocusHistory::default());
        apply(&mut niri, &mut history, json!({"WorkspacesChanged": {"workspaces": [
            ws(1, 1, "A", true, true), ws(2, 2, "A", false, false), ws(3, 1, "B", true, false)]}}));
        apply(&mut niri, &mut history, json!({"WindowsChanged": {"windows": [
            win(12, 1, Some((2, 1)), false), win(11, 1, Some((1, 1)), true), win(13, 1, Some((1, 2)), false),
            win(20, 2, Some((1, 1)), false), win(30, 3, Some((1, 1)), false)]}}));
        (niri, history)
    }

    #[test]
    fn orders_by_workspace_then_column_and_filters() {
        let (niri, mut history) = setup();
        assert_eq!(ids(&history.snapshot(&niri, false).unwrap()), vec![11, 13, 12, 20, 30]);
        assert_eq!(ids(&history.snapshot(&niri, true).unwrap()), vec![11, 13, 12, 30]);
    }

    #[test]
    fn floating_window_follows_last_focused_tiled_window() {
        let (mut niri, mut history) = setup();
        apply(&mut niri, &mut history, json!({"WindowFocusChanged": {"id": 12}}));
        apply(&mut niri, &mut history, json!({"WindowOpenedOrChanged": {"window": win(14, 1, None, true)}}));
        let snap = history.snapshot(&niri, true).unwrap();
        assert_eq!(ids(&snap), vec![11, 13, 12, 14, 30]);
        apply(&mut niri, &mut history, json!({"WindowFocusChanged": {"id": 11}}));
        assert_eq!(ids(&history.snapshot(&niri, true).unwrap()), vec![11, 13, 12, 14, 30]);
    }

    #[test]
    fn highlights_last_focused_window_of_focused_workspace() {
        let (mut niri, mut history) = setup();
        apply(&mut niri, &mut history, json!({"WindowFocusChanged": {"id": 12}}));
        apply(&mut niri, &mut history, json!({"WindowFocusChanged": {"id": null}}));
        let snap = history.snapshot(&niri, true).unwrap();
        assert_eq!(snap.iter().filter(|w| w.is_focused).map(|w| w.id).collect::<Vec<_>>(), vec![12]);
        apply(&mut niri, &mut history, json!({"WindowClosed": {"id": 12}}));
        let snap = history.snapshot(&niri, true).unwrap();
        assert_eq!(snap.iter().filter(|w| w.is_focused).map(|w| w.id).collect::<Vec<_>>(), vec![11]);
    }
}
