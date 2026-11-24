use std::collections::BTreeMap;
use std::io;

use niri_ipc::socket::Socket;
use niri_ipc::{Action, Event, Reply, Request, Response, Window, Workspace};

use crate::modules::{Msg, Sender};

#[derive(Default)]
pub struct NiriState {
    pub workspaces: BTreeMap<u64, Workspace>,
    pub windows: BTreeMap<u64, Window>,
    pub ready: bool,
}

impl NiriState {
    pub fn apply(&mut self, ev: &Event) {
        match ev {
            Event::WorkspacesChanged { workspaces } => {
                self.workspaces = workspaces.iter().map(|w| (w.id, w.clone())).collect();
                self.ready = true;
            }
            Event::WorkspaceActivated { id, focused } => {
                let output = self.workspaces.get(id).and_then(|w| w.output.clone());
                for ws in self.workspaces.values_mut() {
                    if ws.output == output {
                        ws.is_active = ws.id == *id;
                    }
                    if *focused {
                        ws.is_focused = ws.id == *id;
                    }
                }
            }
            Event::WorkspaceActiveWindowChanged { workspace_id, active_window_id } => {
                if let Some(ws) = self.workspaces.get_mut(workspace_id) {
                    ws.active_window_id = *active_window_id;
                }
            }
            Event::WorkspaceUrgencyChanged { id, urgent } => {
                if let Some(ws) = self.workspaces.get_mut(id) {
                    ws.is_urgent = *urgent;
                }
            }
            Event::WindowsChanged { windows } => {
                self.windows = windows.iter().map(|w| (w.id, w.clone())).collect();
            }
            Event::WindowOpenedOrChanged { window } => {
                if window.is_focused {
                    for w in self.windows.values_mut() {
                        w.is_focused = false;
                    }
                }
                self.windows.insert(window.id, window.clone());
            }
            Event::WindowClosed { id } => {
                self.windows.remove(id);
            }
            Event::WindowFocusChanged { id } => {
                for w in self.windows.values_mut() {
                    w.is_focused = Some(w.id) == *id;
                }
            }
            Event::WindowUrgencyChanged { id, urgent } => {
                if let Some(w) = self.windows.get_mut(id) {
                    w.is_urgent = *urgent;
                }
            }
            Event::WindowLayoutsChanged { changes } => {
                for (id, layout) in changes {
                    if let Some(w) = self.windows.get_mut(id) {
                        w.layout = layout.clone();
                    }
                }
            }
            _ => {}
        }
    }

    pub fn resolve_workspace(&self, id: Option<u64>) -> Option<(u8, Option<String>)> {
        let ws = self.workspaces.get(&id?)?;
        Some((ws.idx, ws.name.clone()))
    }
}

pub fn request(req: Request) -> io::Result<Reply> {
    Socket::connect()?.send(req)
}

pub fn action(a: Action) -> Result<(), String> {
    match request(Request::Action(a)) {
        Ok(Ok(Response::Handled)) => Ok(()),
        Ok(Ok(other)) => Err(format!("unexpected response: {other:?}")),
        Ok(Err(e)) => Err(e),
        Err(e) => Err(e.to_string()),
    }
}

pub fn start(tx: Sender) {
    if std::env::var_os("NIRI_SOCKET").is_none() {
        tracing::info!("NIRI_SOCKET not set, niri modules stay empty");
        return;
    }
    std::thread::Builder::new()
        .name("niri-events".into())
        .spawn(move || {
            const MAX_BACKOFF: u64 = 30;
            let mut backoff = 1u64;
            loop {
                let started = std::time::Instant::now();
                match run(&tx) {
                    Ok(()) => return,
                    Err(e) => {
                        if tx.send(Msg::NiriDisconnected).is_err() {
                            return;
                        }
                        if started.elapsed().as_secs() >= MAX_BACKOFF {
                            backoff = 1;
                        }
                        tracing::warn!(%e, backoff, "niri event stream error, reconnecting");
                        std::thread::sleep(std::time::Duration::from_secs(backoff));
                        backoff = (backoff * 2).min(MAX_BACKOFF);
                    }
                }
            }
        })
        .ok();
}

fn run(tx: &Sender) -> io::Result<()> {
    let mut socket = Socket::connect()?;
    match socket.send(Request::EventStream)? {
        Ok(Response::Handled) => {}
        Ok(other) => return Err(io::Error::other(format!("unexpected response {other:?}"))),
        Err(e) => return Err(io::Error::other(e)),
    }
    tracing::info!("niri event stream connected");
    let mut next = socket.read_events();
    loop {
        match next() {
            Ok(ev) => {
                if tx.send(Msg::Niri(Box::new(ev))).is_err() {
                    return Ok(());
                }
            }
            // niri adds event variants over time; niri-ipc reports unknown ones as
            // InvalidData after consuming the whole line.
            Err(e) if e.kind() == io::ErrorKind::InvalidData => tracing::debug!(%e, "skipping unknown niri event"),
            Err(e) => return Err(e),
        }
    }
}
