use std::any::Any;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::text::TextEngine;
use crate::ui::{NodeId, Ui};

pub mod base;
pub mod battery;
pub mod bluetooth;
pub mod clock;
pub mod custom;
pub mod launcher;
pub mod mpris;
pub mod network;
pub mod notifications;
pub mod weather;
pub mod window_buttons;
pub mod wireplumber;
pub mod workspaces;

pub type Sender = calloop::channel::Sender<Msg>;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

pub enum Msg {
    /// Payload for one module instance.
    Module(u64, Box<dyn Any + Send>),
    Niri(Box<niri_ipc::Event>),
    NiriDisconnected,
    Pulse(crate::services::pulse::PulseState),
    Bluetooth(crate::services::bluez::BtState),
    Notification(Box<crate::services::notify::NotificationData>),
    Signal(i32),
    Reload,
    StyleChanged,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Button {
    Left,
    Middle,
    Right,
    Back,
    Forward,
    Other(u32),
}

impl Button {
    pub fn from_linux(code: u32) -> Button {
        match code {
            0x110 => Button::Left,
            0x111 => Button::Right,
            0x112 => Button::Middle,
            0x113 => Button::Back,
            0x114 => Button::Forward,
            c => Button::Other(c),
        }
    }
    /// GDK button number.
    pub fn number(&self) -> u32 {
        match self {
            Button::Left => 1,
            Button::Middle => 2,
            Button::Right => 3,
            Button::Back => 8,
            Button::Forward => 9,
            Button::Other(c) => *c,
        }
    }
}

#[derive(Debug, Clone)]
pub enum PEv {
    /// Pointer moved; `node` is the deepest hit node (if over this module).
    Motion { x: f32, y: f32 },
    Leave,
    Press { button: Button, x: f32, y: f32, serial: u32 },
    Release { button: Button, x: f32, y: f32 },
    /// Delta in GDK smooth-scroll units (a wheel notch is 1.0). `discrete` is set for wheels.
    Scroll { dx: f64, dy: f64, discrete: bool },
    /// An external drag-and-drop offer is hovering.
    DndMotion,
    DndLeave,
}

pub struct MenuItem {
    pub label: String,
    pub id: u64,
}

pub enum Request {
    Timer { module: usize, token: u64, after: Duration },
    CancelTimer { module: usize, token: u64 },
    Menu { module: usize, items: Vec<MenuItem>, serial: u32 },
    /// Show the tooltip for the hovered node right away (trigger_tooltip_query).
    TooltipNow,
    HideTooltip,
}

pub struct Shared {
    pub niri: crate::services::niri::NiriState,
    pub pulse: crate::services::pulse::PulseState,
    pub bt: crate::services::bluez::BtState,
}

pub struct Cx<'a> {
    pub te: &'a mut TextEngine,
    pub output: &'a str,
    pub module: usize,
    pub tx: &'a Sender,
    pub requests: &'a mut Vec<Request>,
    pub shared: &'a mut Shared,
    pub now: Instant,
    pub scale: f32,
}

impl Cx<'_> {
    pub fn timer(&mut self, token: u64, after: Duration) {
        let module = self.module;
        self.requests.push(Request::Timer { module, token, after });
    }
    pub fn cancel_timer(&mut self, token: u64) {
        let module = self.module;
        self.requests.push(Request::CancelTimer { module, token });
    }
    pub fn menu(&mut self, items: Vec<MenuItem>, serial: u32) {
        let module = self.module;
        self.requests.push(Request::Menu { module, items, serial });
    }
}

pub trait Module {
    /// Builds the module's nodes under `parent` (the modules-left/center/right box).
    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx);
    fn id(&self) -> u64;
    fn message(&mut self, _ui: &mut Ui, _msg: Box<dyn Any + Send>, _cx: &mut Cx) {}
    fn broadcast(&mut self, _ui: &mut Ui, _msg: &Msg, _cx: &mut Cx) {}
    /// Pointer event. `hit` is the deepest node under the pointer when it belongs to this module.
    fn pointer(&mut self, _ui: &mut Ui, _hit: Option<NodeId>, _ev: &PEv, _cx: &mut Cx) {}
    fn timer(&mut self, _ui: &mut Ui, _token: u64, _cx: &mut Cx) {}
    fn menu_activate(&mut self, _ui: &mut Ui, _item: u64, _cx: &mut Cx) {}
    fn menu_closed(&mut self, _ui: &mut Ui, _cx: &mut Cx) {}
    /// Called after every layout pass so modules can react to allocations.
    fn after_layout(&mut self, _ui: &mut Ui, _cx: &mut Cx) {}
    fn shutdown(&mut self) {}
}

/// Stop flag for a module's D-Bus worker. Setting it also closes the worker's connection,
/// so threads blocked on its message iterators return.
#[derive(Default)]
pub struct DbusStop(std::sync::Mutex<(bool, Option<zbus::blocking::Connection>)>);

impl DbusStop {
    fn lock(&self) -> std::sync::MutexGuard<'_, (bool, Option<zbus::blocking::Connection>)> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_set(&self) -> bool {
        self.lock().0
    }

    /// Registers the worker's connection; false when already stopped.
    pub fn attach(&self, conn: &zbus::blocking::Connection) -> bool {
        let mut g = self.lock();
        if g.0 {
            return false;
        }
        g.1 = Some(conn.clone());
        true
    }

    pub fn set(&self) {
        let conn = {
            let mut g = self.lock();
            g.0 = true;
            g.1.take()
        };
        if let Some(c) = conn {
            let _ = c.close();
        }
    }
}

pub fn create(name: &str, cfg: &Value, tx: &Sender) -> Option<Box<dyn Module>> {
    let (kind, _) = name.split_once('#').unwrap_or((name, ""));
    let cfg = cfg.get(name).cloned().unwrap_or(Value::Null);
    Some(match kind {
        k if k.starts_with("custom/") => Box::new(custom::Custom::new(name, cfg, tx.clone())),
        "niri/workspaces" | "cffi/niri_workspaces" => Box::new(workspaces::Workspaces::new(cfg)),
        "niri/window-buttons" | "cffi/niri_window_buttons" => Box::new(window_buttons::WindowButtons::new(cfg)),
        "clock" => Box::new(clock::Clock::new(name, cfg, tx.clone())),
        "battery" => Box::new(battery::Battery::new(name, cfg, tx.clone())),
        "weather" => Box::new(weather::Weather::new(name, cfg, tx.clone())),
        "mpris" => Box::new(mpris::Mpris::new(name, cfg, tx.clone())),
        "notifications" => Box::new(notifications::Notifications::new(name, cfg, tx.clone())),
        "launcher" => Box::new(launcher::Launcher::new(name, cfg, tx.clone())),
        "bluetooth" => Box::new(bluetooth::Bluetooth::new(name, cfg)),
        "network" => Box::new(network::Network::new(name, cfg, tx.clone())),
        "wireplumber" | "pulseaudio" => Box::new(wireplumber::Wireplumber::new(name, cfg)),
        _ => {
            tracing::warn!(module = name, "unknown module");
            return None;
        }
    })
}
