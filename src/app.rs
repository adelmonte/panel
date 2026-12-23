use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, LoopHandle, RegistrationToken};
use serde_json::Value;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::data_device_manager::data_device::{DataDevice, DataDeviceHandler};
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::data_source::DataSourceHandler;
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::{registry_queue_init, GlobalList};
use smithay_client_toolkit::reexports::client::protocol::{
    wl_data_device, wl_data_device_manager, wl_data_source, wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface,
};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, Proxy, QueueHandle};
use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1};
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_positioner;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers};
use smithay_client_toolkit::seat::pointer::cursor_shape::CursorShapeManager;
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::xdg::popup::{Popup, PopupConfigure, PopupHandler};
use smithay_client_toolkit::shell::xdg::{XdgPositioner, XdgShell};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_data_device, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm, delegate_xdg_popup, registry_handlers,
};
use smithay_client_toolkit::reexports::protocols::xdg::decoration::zv1::client::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1;
use tiny_skia::Pixmap;

use crate::css::style::{Engine, ST_HOVER};
use crate::draw::PxRect;
use crate::modules::{self, Button, Cx, MenuItem, Module, Msg, PEv, Request, Sender, Shared};
use crate::services::watch::{self, DirWatch, Waker};
use crate::text::TextEngine;
use crate::ui::{NodeId, Ui};

pub struct Options {
    pub config_path: PathBuf,
    pub style_path: PathBuf,
}

/// Wayland surface plumbing shared by bars and popups.
struct Surf {
    width: u32,
    height: u32,
    scale: f32,
    int_scale: i32,
    frac: Option<WpFractionalScaleV1>,
    viewport: Option<WpViewport>,
    configured: bool,
    frame_pending: bool,
    dirty: bool,
}

impl Surf {
    fn new(app: &AppGlobals, surface: &wl_surface::WlSurface, qh: &QueueHandle<App>) -> Surf {
        let frac = app.frac_mgr.as_ref().map(|m| m.get_fractional_scale(surface, qh, surface.clone()));
        let viewport = app.viewporter.as_ref().map(|v| v.get_viewport(surface, qh, ()));
        Surf { width: 0, height: 0, scale: 1.0, int_scale: 1, frac, viewport, configured: false, frame_pending: false, dirty: true }
    }

    /// Buffer size in pixels; fractional-scale clients round, not ceil.
    fn buffer_size(&self) -> (u32, u32) {
        let px = |v: u32| (v as f32 * self.scale).round().max(1.0) as u32;
        (px(self.width), px(self.height))
    }
}

impl Drop for Surf {
    fn drop(&mut self) {
        if let Some(f) = self.frac.take() {
            f.destroy();
        }
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
    }
}

struct Bar {
    id: u64,
    output: wl_output::WlOutput,
    output_name: String,
    cfg: Value,
    surf: Option<Surf>,
    layer: Option<LayerSurface>,
    ui: Ui,
    modules: Vec<Box<dyn Module>>,
    min_height: u32,
    pointer: Option<(f32, f32)>,
    hover_module: Option<usize>,
    grab: Option<usize>,
    buttons_down: u32,
    swallowed: u32,
    dnd_module: Option<usize>,
    dnd_pos: Option<(f32, f32)>,
}

struct PopupSurf {
    surf: Surf,
    popup: Popup,
    ui: Ui,
}

struct Tooltip {
    bar: u64,
    node: NodeId,
    text: String,
    popup: PopupSurf,
}

struct Menu {
    bar: u64,
    module: usize,
    items: Vec<(NodeId, u64)>,
    selected: Option<usize>,
    armed: bool,
    pointer: Option<(f32, f32)>,
    popup: PopupSurf,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum TimerKey {
    Module { bar: u64, module: usize, token: u64 },
    Tooltip,
    BrowseEnd,
}

struct AppGlobals {
    compositor: CompositorState,
    layer_shell: LayerShell,
    xdg_shell: XdgShell,
    frac_mgr: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,
}

pub struct App {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    globals: AppGlobals,
    cursor_shape: Option<CursorShapeManager>,
    data_device_mgr: Option<DataDeviceManagerState>,
    data_device: Option<DataDevice>,
    pool: SlotPool,
    qh: QueueHandle<App>,
    handle: LoopHandle<'static, App>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    cursor_device: Option<WpCursorShapeDeviceV1>,
    cursor_shape_current: Option<Shape>,
    enter_serial: u32,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    te: TextEngine,
    engine: Rc<Engine>,
    shared: Shared,
    tx: Sender,
    opts: Options,
    config: Value,
    bars: Vec<Bar>,
    next_bar_id: u64,
    timers: HashMap<TimerKey, RegistrationToken>,
    tooltip: Option<Tooltip>,
    tooltip_browse: bool,
    tooltip_pending: bool,
    menu: Option<Menu>,
    visible: bool,
    pub exit: bool,
    /// Files the watcher thread polls: (path, is the config).
    watch_files: Arc<Mutex<Vec<(PathBuf, bool)>>>,
    watch_waker: Option<Waker>,
    config_problems: Vec<String>,
    style_problems: Vec<String>,
}

fn bar_configs(config: &Value) -> Vec<Value> {
    match config {
        Value::Array(a) => a.clone(),
        Value::Object(_) => vec![config.clone()],
        _ => vec![Value::Object(Default::default())],
    }
}

fn output_matches(cfg: &Value, name: &str, desc: Option<&str>) -> bool {
    let check = |pat: &str| -> Option<bool> {
        if let Some(neg) = pat.strip_prefix('!') {
            return (neg == name || Some(neg) == desc).then_some(false);
        }
        (pat == "*" || pat == name || Some(pat) == desc).then_some(true)
    };
    match cfg.get("output") {
        None => true,
        Some(Value::String(s)) => check(s).unwrap_or(false) || (s.starts_with('!') && check(s).is_none()),
        Some(Value::Array(a)) => {
            let mut res = false;
            for p in a.iter().filter_map(Value::as_str) {
                match check(p) {
                    Some(false) => return false,
                    Some(true) => res = true,
                    None => {
                        if p.starts_with('!') {
                            res = true;
                        }
                    }
                }
            }
            res
        }
        _ => true,
    }
}

/// The bar's edge: only horizontal bars are supported.
fn bar_on_bottom(cfg: &Value) -> bool {
    cfg.get("position").and_then(Value::as_str) == Some("bottom")
}

fn exclusive(cfg: &Value) -> bool {
    cfg.get("exclusive").and_then(Value::as_bool).unwrap_or(true)
}

impl App {
    pub fn run(opts: Options) -> Result<(), String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("wayland: {e}"))?;
        let (globals, queue) = registry_queue_init::<App>(&conn).map_err(|e| format!("registry: {e}"))?;
        let qh = queue.handle();
        let mut event_loop: EventLoop<'static, App> = EventLoop::try_new().map_err(|e| e.to_string())?;
        let handle = event_loop.handle();
        WaylandSource::new(conn.clone(), queue).insert(handle.clone()).map_err(|e| e.to_string())?;

        let (tx, rx) = calloop::channel::channel::<Msg>();
        handle
            .insert_source(rx, |ev, _, app: &mut App| {
                if let calloop::channel::Event::Msg(m) = ev {
                    app.handle_msg(m);
                }
            })
            .map_err(|e| e.to_string())?;

        let app_globals = bind_globals(&globals, &qh)?;
        let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;
        let pool = SlotPool::new(1920 * 60 * 4, &shm).map_err(|e| e.to_string())?;
        let (config, config_problems) = crate::config::load(&opts.config_path).unwrap_or_else(|e| {
            tracing::error!(e, "config");
            let default = crate::config::parse_jsonc(crate::config::DEFAULT_CONFIG).expect("built-in config");
            (default, vec![format!("{e} (using the built-in default config)")])
        });
        let theme = crate::theme::build(&opts.style_path);

        let mut app = App {
            registry_state: RegistryState::new(&globals),
            seat_state: SeatState::new(&globals, &qh),
            output_state: OutputState::new(&globals, &qh),
            shm,
            globals: app_globals,
            cursor_shape: CursorShapeManager::bind(&globals, &qh).ok(),
            data_device_mgr: DataDeviceManagerState::bind(&globals, &qh).ok(),
            data_device: None,
            pool,
            qh: qh.clone(),
            handle: handle.clone(),
            seat: None,
            pointer: None,
            cursor_device: None,
            cursor_shape_current: None,
            enter_serial: 0,
            keyboard: None,
            te: TextEngine::new(),
            engine: Rc::new(theme.engine),
            shared: Shared {
                niri: Default::default(),
                pulse: Default::default(),
                bt: Default::default(),
            },
            tx: tx.clone(),
            opts,
            config,
            bars: Vec::new(),
            next_bar_id: 1,
            timers: HashMap::new(),
            tooltip: None,
            tooltip_browse: false,
            tooltip_pending: false,
            menu: None,
            visible: true,
            exit: false,
            watch_files: Default::default(),
            watch_waker: Waker::new().ok(),
            config_problems,
            style_problems: theme.problems,
        };
        app.report_problems();
        app.set_watched(theme.watched);

        crate::services::niri::start(tx.clone());
        crate::services::pulse::start(tx.clone());
        crate::services::bluez::start(tx.clone());
        crate::services::notify::start(tx.clone());
        start_signals(tx.clone());
        app.start_file_watcher();

        while !app.exit {
            app.render_all();
            let _ = conn.flush();
            if let Err(e) = event_loop.dispatch(None, &mut app) {
                tracing::error!(%e, "event loop");
                break;
            }
        }
        app.shutdown_modules();
        Ok(())
    }

    /// Points the watcher at the config and, with `reload_style_on_change`, the style files.
    fn set_watched(&self, style_files: Vec<PathBuf>) {
        let reload_style = self.config_for_any_bar("reload_style_on_change").and_then(|v| v.as_bool()).unwrap_or(false);
        let mut files: Vec<(PathBuf, bool)> = vec![(self.opts.config_path.clone(), true)];
        if reload_style {
            files.extend(style_files.into_iter().map(|p| (p, false)));
        }
        if let Ok(mut w) = self.watch_files.lock() {
            if *w == files {
                return;
            }
            *w = files;
        }
        if let Some(w) = &self.watch_waker {
            w.wake();
        }
    }

    fn start_file_watcher(&self) {
        let Some(waker) = self.watch_waker.clone() else { return };
        let shared = self.watch_files.clone();
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("file-watch".into())
            .spawn(move || {
                loop {
                    let files = shared.lock().map(|f| f.clone()).unwrap_or_default();
                    // Watch the files behind symlinks too, since those are what gets written.
                    let real: Vec<_> = files.iter().map(|(p, _)| p.canonicalize().unwrap_or_else(|_| p.clone())).collect();
                    let stamp = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
                    let stamps = || files.iter().map(|(p, _)| stamp(p)).collect::<Vec<_>>();
                    let dirs = match DirWatch::new(files.iter().map(|(p, _)| p.as_path()).chain(real.iter().map(PathBuf::as_path))) {
                        Ok(d) => d,
                        Err(e) => {
                            tracing::warn!(%e, "config changes are not noticed");
                            return;
                        }
                    };
                    let mut last = stamps();
                    loop {
                        let woken = watch::wait(&waker, Some(dirs.fd()), -1);
                        if woken.waker {
                            break;
                        }
                        dirs.read();
                        if stamps() == last {
                            continue;
                        }
                        // Let an editor finish writing.
                        std::thread::sleep(Duration::from_millis(100));
                        dirs.read();
                        let now = stamps();
                        let config_changed =
                            files.iter().zip(now.iter().zip(&last)).any(|((_, is_cfg), (n, l))| *is_cfg && n != l);
                        last = now;
                        let msg = if config_changed { Msg::Reload } else { Msg::StyleChanged };
                        if tx.send(msg).is_err() {
                            return;
                        }
                    }
                }
            })
            .ok();
    }

    fn config_for_any_bar(&self, key: &str) -> Option<Value> {
        bar_configs(&self.config).iter().find_map(|c| c.get(key).cloned())
    }

    fn shutdown_modules(&mut self) {
        for b in &mut self.bars {
            for m in &mut b.modules {
                m.shutdown();
            }
        }
    }

    // ------------------------------------------------------------ bars

    fn bar_index(&self, id: u64) -> Option<usize> {
        self.bars.iter().position(|b| b.id == id)
    }

    fn create_bars_for_output(&mut self, output: wl_output::WlOutput) {
        let Some(info) = self.output_state.info(&output) else { return };
        let Some(name) = info.name.clone() else { return };
        if self.bars.iter().any(|b| b.output == output) {
            return;
        }
        for cfg in bar_configs(&self.config) {
            if !output_matches(&cfg, &name, info.description.as_deref()) {
                continue;
            }
            self.create_bar(output.clone(), name.clone(), cfg);
        }
    }

    fn create_bar(&mut self, output: wl_output::WlOutput, output_name: String, cfg: Value) {
        let id = self.next_bar_id;
        self.next_bar_id += 1;
        let (ui, modules, placements, height) = build_bar_tree(self.engine.clone(), &cfg, &output_name, &self.tx);
        let bar = Bar {
            id,
            output,
            output_name,
            cfg: cfg.clone(),
            surf: None,
            layer: None,
            ui,
            modules,
            min_height: height,
            pointer: None,
            hover_module: None,
            grab: None,
            buttons_down: 0,
            swallowed: 0,
            dnd_module: None,
            dnd_pos: None,
        };
        self.bars.push(bar);
        let bi = self.bars.len() - 1;
        for (mi, parent) in placements.into_iter().enumerate() {
            self.with_module(bi, mi, |m, ui, cx| m.build(ui, parent, cx));
        }
        if self.visible {
            self.map_bar(bi);
        }
    }

    fn map_bar(&mut self, bi: usize) {
        let qh = self.qh.clone();
        let bar = &mut self.bars[bi];
        if bar.layer.is_some() {
            return;
        }
        let cfg = &bar.cfg;
        let layer = match cfg.get("layer").and_then(Value::as_str) {
            Some("top") => Layer::Top,
            Some("overlay") => Layer::Overlay,
            Some("background") => Layer::Background,
            _ => Layer::Bottom,
        };
        let surface = self.globals.compositor.create_surface(&qh);
        let namespace = cfg.get("namespace").and_then(Value::as_str).unwrap_or("panel").to_string();
        let ls = self.globals.layer_shell.create_layer_surface(&qh, surface, layer, Some(namespace), Some(&bar.output));
        let edge = if bar_on_bottom(cfg) { Anchor::BOTTOM } else { Anchor::TOP };
        ls.set_anchor(edge | Anchor::LEFT | Anchor::RIGHT);
        let m = |k: &str| cfg.get(k).and_then(Value::as_i64).unwrap_or(0) as i32;
        let all = cfg.get("margin").and_then(Value::as_i64).map(|v| v as i32);
        let (mt, mr, mb, ml) = match all {
            Some(v) => (v, v, v, v),
            None => (m("margin-top"), m("margin-right"), m("margin-bottom"), m("margin-left")),
        };
        ls.set_margin(mt, mr, mb, ml);
        ls.set_keyboard_interactivity(KeyboardInteractivity::None);
        let h = Self::bar_height(&mut self.te, bar);
        Self::apply_height(&ls, &bar.cfg, h);
        let mut surf = Surf::new(&self.globals, ls.wl_surface(), &qh);
        surf.height = h;
        ls.commit();
        bar.layer = Some(ls);
        bar.surf = Some(surf);
    }

    fn bar_height(te: &mut TextEngine, bar: &mut Bar) -> u32 {
        (bar.ui.natural_height(te, Instant::now()).ceil() as u32).max(bar.min_height).max(1)
    }

    fn apply_height(ls: &LayerSurface, cfg: &Value, h: u32) {
        ls.set_size(0, h);
        if exclusive(cfg) {
            ls.set_exclusive_zone(h as i32);
        }
    }

    fn unmap_bar(&mut self, bi: usize) {
        let id = self.bars[bi].id;
        self.close_popups_for(id, true);
        if self.bars[bi].pointer.is_some() {
            self.bar_pointer_event(bi, PEv::Leave);
        }
        self.dnd_leave_bar(bi);
        let bar = &mut self.bars[bi];
        bar.surf = None;
        bar.layer = None;
        bar.pointer = None;
        bar.ui.set_pointer(None);
        bar.hover_module = None;
        bar.grab = None;
        bar.buttons_down = 0;
        bar.swallowed = 0;
    }

    fn remove_bars_for_output(&mut self, output: &wl_output::WlOutput) {
        let mut i = 0;
        while i < self.bars.len() {
            if self.bars[i].output == *output {
                let id = self.bars[i].id;
                self.close_popups_for(id, false);
                let mut bar = self.bars.remove(i);
                for m in &mut bar.modules {
                    m.shutdown();
                }
                self.timers.retain(|k, tok| {
                    let keep = !matches!(k, TimerKey::Module { bar, .. } if *bar == id);
                    if !keep {
                        self.handle.remove(*tok);
                    }
                    keep
                });
            } else {
                i += 1;
            }
        }
    }

    fn rebuild_all(&mut self) {
        let outputs: Vec<_> = self.bars.iter().map(|b| b.output.clone()).collect();
        let mut seen = Vec::new();
        for o in outputs {
            if !seen.contains(&o) {
                seen.push(o);
            }
        }
        for o in &seen {
            self.remove_bars_for_output(o);
        }
        match crate::config::load(&self.opts.config_path) {
            Ok((config, problems)) => {
                self.config = config;
                self.config_problems = problems;
            }
            Err(e) => {
                tracing::error!(e, "config");
                self.config_problems = vec![format!("{e} (still using the previous config)")];
            }
        }
        self.reload_style();
        for o in self.output_state.outputs().collect::<Vec<_>>() {
            self.create_bars_for_output(o);
        }
    }

    fn report_problems(&self) {
        crate::diag::show(self.config_problems.iter().chain(&self.style_problems).cloned().collect());
    }

    fn reload_style(&mut self) {
        let theme = crate::theme::build(&self.opts.style_path);
        self.engine = Rc::new(theme.engine);
        self.style_problems = theme.problems;
        self.report_problems();
        self.set_watched(theme.watched);
        for b in &mut self.bars {
            b.ui.set_engine(self.engine.clone());
            if let Some(s) = &mut b.surf {
                s.dirty = true;
            }
        }
        self.te = TextEngine::new();
        for bi in 0..self.bars.len() {
            self.update_bar_height(bi);
        }
    }

    fn update_bar_height(&mut self, bi: usize) {
        let bar = &mut self.bars[bi];
        if bar.layer.is_none() || bar.surf.is_none() {
            return;
        }
        let h = Self::bar_height(&mut self.te, bar);
        let (Some(ls), Some(surf)) = (&bar.layer, &mut bar.surf) else { return };
        if h != surf.height {
            surf.height = h;
            surf.dirty = true;
            Self::apply_height(ls, &bar.cfg, h);
            ls.commit();
            bar.ui.height = h as f32;
            bar.ui.relayout();
        }
    }

    // ------------------------------------------------------------ modules

    fn with_module<R>(&mut self, bi: usize, mi: usize, f: impl FnOnce(&mut dyn Module, &mut Ui, &mut Cx) -> R) -> R {
        let mut requests = Vec::new();
        let bar = &mut self.bars[bi];
        let scale = bar.surf.as_ref().map_or(1.0, |s| s.scale);
        let r = {
            let mut cx = Cx {
                te: &mut self.te,
                output: &bar.output_name,
                module: mi,
                tx: &self.tx,
                requests: &mut requests,
                shared: &mut self.shared,
                now: Instant::now(),
                scale,
            };
            f(bar.modules[mi].as_mut(), &mut bar.ui, &mut cx)
        };
        if let Some(s) = &mut bar.surf {
            s.dirty = true;
        }
        let id = bar.id;
        self.process_requests(id, requests);
        r
    }

    fn broadcast(&mut self, msg: &Msg) {
        for bi in 0..self.bars.len() {
            for mi in 0..self.bars[bi].modules.len() {
                self.with_module(bi, mi, |m, ui, cx| m.broadcast(ui, msg, cx));
            }
        }
    }

    fn handle_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Module(id, payload) => {
                let found = self.bars.iter().enumerate().find_map(|(bi, b)| b.modules.iter().position(|m| m.id() == id).map(|mi| (bi, mi)));
                if let Some((bi, mi)) = found {
                    self.with_module(bi, mi, |m, ui, cx| m.message(ui, payload, cx));
                }
            }
            Msg::Niri(ev) => {
                self.shared.niri.apply(&ev);
                self.broadcast(&Msg::Niri(ev));
            }
            Msg::NiriDisconnected => {
                self.shared.niri = Default::default();
                self.broadcast(&Msg::NiriDisconnected);
            }
            Msg::Pulse(st) => {
                self.shared.pulse = st.clone();
                self.broadcast(&Msg::Pulse(st));
            }
            Msg::Bluetooth(st) => {
                self.shared.bt = st.clone();
                self.broadcast(&Msg::Bluetooth(st));
            }
            Msg::Notification(n) => self.broadcast(&Msg::Notification(n)),
            Msg::Signal(sig) => {
                if sig == libc::SIGUSR1 {
                    self.toggle_visible();
                } else if sig == libc::SIGUSR2 {
                    self.rebuild_all();
                } else if sig == libc::SIGINT || sig == libc::SIGTERM {
                    self.exit = true;
                } else {
                    self.broadcast(&Msg::Signal(sig));
                }
            }
            Msg::Reload => self.rebuild_all(),
            Msg::StyleChanged => {
                tracing::info!("style changed, reloading");
                self.reload_style();
            }
        }
    }

    fn toggle_visible(&mut self) {
        self.visible = !self.visible;
        self.close_menu(true);
        self.hide_tooltip();
        for bi in 0..self.bars.len() {
            if self.visible {
                self.map_bar(bi);
            } else {
                self.unmap_bar(bi);
            }
        }
    }

    fn process_requests(&mut self, bar_id: u64, requests: Vec<Request>) {
        for r in requests {
            match r {
                Request::Timer { module, token, after } => self.add_timer(TimerKey::Module { bar: bar_id, module, token }, after),
                Request::CancelTimer { module, token } => self.cancel_timer(TimerKey::Module { bar: bar_id, module, token }),
                Request::Menu { module, items, serial } => self.open_menu(bar_id, module, items, serial),
                Request::TooltipNow => self.update_tooltip(bar_id, true),
                Request::HideTooltip => {
                    if self.tooltip.as_ref().is_some_and(|t| t.bar == bar_id) {
                        self.hide_tooltip();
                    }
                }
            }
        }
    }

    fn add_timer(&mut self, key: TimerKey, after: Duration) {
        self.cancel_timer(key);
        let tok = self.handle.insert_source(Timer::from_duration(after), move |_, _, app: &mut App| {
            app.timers.remove(&key);
            app.fire_timer(key);
            TimeoutAction::Drop
        });
        if let Ok(t) = tok {
            self.timers.insert(key, t);
        }
    }

    fn cancel_timer(&mut self, key: TimerKey) {
        if let Some(t) = self.timers.remove(&key) {
            self.handle.remove(t);
        }
    }

    fn fire_timer(&mut self, key: TimerKey) {
        match key {
            TimerKey::Module { bar, module, token } => {
                if let Some(bi) = self.bar_index(bar)
                    && module < self.bars[bi].modules.len()
                {
                    self.with_module(bi, module, |m, ui, cx| m.timer(ui, token, cx));
                }
            }
            TimerKey::Tooltip => {
                self.tooltip_pending = false;
                if let Some(bar) = self.bars.iter().find(|b| b.pointer.is_some()).map(|b| b.id) {
                    self.update_tooltip(bar, true);
                }
            }
            TimerKey::BrowseEnd => self.tooltip_browse = false,
        }
    }

    // ------------------------------------------------------------ rendering

    fn render_all(&mut self) {
        for bi in 0..self.bars.len() {
            let bar = &mut self.bars[bi];
            let Some(surf) = &mut bar.surf else { continue };
            surf.dirty |= bar.ui.needs_redraw;
            if !surf.dirty {
                continue;
            }
            self.layout_bar(bi);
            self.update_bar_height(bi);
            self.render_bar(bi);
        }
        if let Some(t) = &self.tooltip {
            let bar = t.bar;
            self.refresh_tooltip_text(bar);
        }
        if let Some(t) = &mut self.tooltip {
            render_popup(&mut t.popup, &mut self.te, &mut self.pool, &self.qh);
        }
        if let Some(m) = &mut self.menu {
            render_popup(&mut m.popup, &mut self.te, &mut self.pool, &self.qh);
        }
    }

    fn layout_bar(&mut self, bi: usize) {
        let Some(surf) = &self.bars[bi].surf else { return };
        if !surf.configured || !surf.dirty {
            return;
        }
        let (w, h, scale) = (surf.width as f32, surf.height as f32, surf.scale);
        for _ in 0..4 {
            let bar = &mut self.bars[bi];
            bar.ui.width = w;
            bar.ui.height = h;
            if bar.ui.scale != scale {
                bar.ui.scale = scale;
                bar.ui.invalidate();
            }
            bar.ui.layout(&mut self.te, Instant::now());
            for mi in 0..self.bars[bi].modules.len() {
                self.with_module(bi, mi, |m, ui, cx| m.after_layout(ui, cx));
            }
            if !self.bars[bi].ui.is_layout_dirty() {
                break;
            }
        }
        let bar = &mut self.bars[bi];
        if let Some(p) = bar.pointer {
            bar.ui.set_pointer(Some(p));
        }
    }

    fn render_bar(&mut self, bi: usize) {
        let bar = &mut self.bars[bi];
        let (Some(ls), Some(surf)) = (&bar.layer, &mut bar.surf) else { return };
        render_surface(ls.wl_surface(), surf, &mut bar.ui, &mut self.te, &mut self.pool, &self.qh);
    }

    // ------------------------------------------------------------ tooltip

    fn hide_tooltip(&mut self) {
        if self.tooltip.take().is_some() {
            self.tooltip_browse = true;
            self.add_timer(TimerKey::BrowseEnd, Duration::from_millis(500));
        }
    }

    /// Hides the tooltip and drops a pending one.
    fn cancel_tooltip(&mut self) {
        self.cancel_timer(TimerKey::Tooltip);
        self.tooltip_pending = false;
        self.hide_tooltip();
    }

    /// Shows, moves or hides the tooltip for whatever is under the pointer on `bar`.
    fn update_tooltip(&mut self, bar_id: u64, force: bool) {
        let Some(bi) = self.bar_index(bar_id) else { return };
        if self.menu.is_some() {
            return;
        }
        let bar = &self.bars[bi];
        let Some((px, py)) = bar.pointer else {
            self.hide_tooltip();
            return;
        };
        let target = bar.ui.hit(px, py).and_then(|h| bar.ui.tooltip_at(h));
        match (&self.tooltip, target) {
            (Some(t), Some((node, text))) if t.bar == bar_id && t.node == node && t.text == text => {}
            (_, Some((node, text))) => {
                if self.tooltip.is_some() || self.tooltip_browse || force {
                    self.hide_tooltip();
                    self.show_tooltip(bi, node, text, (px, py));
                } else if !self.tooltip_pending {
                    self.tooltip_pending = true;
                    self.add_timer(TimerKey::Tooltip, Duration::from_millis(500));
                }
            }
            (_, None) => {
                if self.tooltip.is_some() {
                    self.hide_tooltip();
                }
            }
        }
    }

    fn refresh_tooltip_text(&mut self, bar_id: u64) {
        if self.tooltip.as_ref().is_some_and(|t| t.bar == bar_id) {
            self.update_tooltip(bar_id, false);
        }
    }

    fn show_tooltip(&mut self, bi: usize, node: NodeId, text: String, pointer: (f32, f32)) {
        let bar_id = self.bars[bi].id;
        let Some(ls) = self.bars[bi].layer.clone() else { return };
        let mut ui = tooltip_ui(self.engine.clone(), &text);
        let (pw, ph) = popup_size(&mut ui, &mut self.te);
        let Ok(pos) = XdgPositioner::new(&self.globals.xdg_shell) else { return };
        let cursor = crate::icons::gtk_setting("gtk-cursor-theme-size").and_then(|s| s.parse::<i32>().ok()).unwrap_or(24);
        pos.set_size(pw as i32, ph as i32);
        pos.set_anchor_rect(pointer.0 as i32 - 4, pointer.1 as i32 - 4, cursor, cursor);
        pos.set_anchor(xdg_positioner::Anchor::Bottom);
        pos.set_gravity(xdg_positioner::Gravity::Bottom);
        pos.set_constraint_adjustment(xdg_positioner::ConstraintAdjustment::FlipY | xdg_positioner::ConstraintAdjustment::SlideX);
        let Some(p) = self.make_popup(&pos, &ls, ui, pw, ph, bi) else { return };
        p.popup.wl_surface().commit();
        self.tooltip = Some(Tooltip { bar: bar_id, node, text, popup: p });
    }

    fn make_popup(&mut self, pos: &XdgPositioner, parent: &LayerSurface, ui: Ui, w: u32, h: u32, bi: usize) -> Option<PopupSurf> {
        let surface = self.globals.compositor.create_surface(&self.qh);
        let popup = Popup::from_surface(None, pos, &self.qh, surface, &self.globals.xdg_shell).ok()?;
        parent.get_popup(popup.xdg_popup());
        let mut surf = Surf::new(&self.globals, popup.wl_surface(), &self.qh);
        surf.width = w;
        surf.height = h;
        // Start at the bar's scale so the first frame is not blurry.
        if let Some(bs) = &self.bars[bi].surf {
            surf.scale = bs.scale;
            surf.int_scale = bs.int_scale;
        }
        Some(PopupSurf { surf, popup, ui })
    }

    fn close_popups_for(&mut self, bar: u64, notify: bool) {
        if self.tooltip.as_ref().is_some_and(|t| t.bar == bar) {
            self.cancel_tooltip();
        }
        if self.menu.as_ref().is_some_and(|m| m.bar == bar) {
            self.close_menu(notify);
        }
    }

    fn adopt_seat(&mut self, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.seat.is_none() {
            if let Some(m) = &self.data_device_mgr {
                self.data_device = Some(m.get_data_device(qh, &seat));
            }
            self.seat = Some(seat);
        }
    }

    // ------------------------------------------------------------ menu

    fn open_menu(&mut self, bar_id: u64, module: usize, items: Vec<MenuItem>, serial: u32) {
        self.close_menu(true);
        self.hide_tooltip();
        let Some(bi) = self.bar_index(bar_id) else { return };
        if !self.try_open_menu(bi, module, &items, serial) && module < self.bars[bi].modules.len() {
            self.with_module(bi, module, |md, ui, cx| md.menu_closed(ui, cx));
        }
    }

    fn try_open_menu(&mut self, bi: usize, module: usize, items: &[MenuItem], serial: u32) -> bool {
        let Some(ls) = self.bars[bi].layer.clone() else { return false };
        let Some(pointer) = self.bars[bi].pointer else { return false };
        let labels: Vec<&str> = items.iter().map(|it| it.label.as_str()).collect();
        let (mut ui, deco, nodes) = menu_ui(self.engine.clone(), &labels);
        let (pw, ph) = popup_size(&mut ui, &mut self.te);
        ui.width = pw as f32;
        ui.height = ph as f32;
        ui.layout(&mut self.te, Instant::now());
        // The visible frame: the decoration's border box; the rest of the surface is shadow.
        let m = ui.node(deco).style.margin;
        let d = ui.alloc(deco);
        let (left, top) = ((d.x + m[3]).round() as i32, (d.y + m[0]).round() as i32);
        let bottom = (ph as f32 - (d.y + d.h - m[2])).round() as i32;
        let bar_h = self.bars[bi].surf.as_ref().map_or(0, |s| s.height) as i32;
        let Ok(pos) = XdgPositioner::new(&self.globals.xdg_shell) else { return false };
        pos.set_size(pw as i32, ph as i32);
        // Attach the frame to the bar's inner edge at the pointer's x.
        pos.set_anchor_rect(pointer.0 as i32, 0, 1, bar_h.max(1));
        if bar_on_bottom(&self.bars[bi].cfg) {
            pos.set_anchor(xdg_positioner::Anchor::TopLeft);
            pos.set_gravity(xdg_positioner::Gravity::TopRight);
            pos.set_offset(-left, bottom);
        } else {
            pos.set_anchor(xdg_positioner::Anchor::BottomLeft);
            pos.set_gravity(xdg_positioner::Gravity::BottomRight);
            pos.set_offset(-left, -top);
        }
        pos.set_constraint_adjustment(xdg_positioner::ConstraintAdjustment::SlideX | xdg_positioner::ConstraintAdjustment::SlideY);
        let Some(p) = self.make_popup(&pos, &ls, ui, pw, ph, bi) else { return false };
        ls.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
        ls.commit();
        if let Some(seat) = &self.seat {
            p.popup.xdg_popup().grab(seat, serial);
        }
        p.popup.wl_surface().commit();
        let items = nodes.into_iter().zip(items.iter().map(|it| it.id)).collect();
        self.menu = Some(Menu { bar: self.bars[bi].id, module, items, selected: None, armed: false, pointer: None, popup: p });
        true
    }

    fn close_menu(&mut self, notify: bool) {
        let Some(m) = self.menu.take() else { return };
        let Some(bi) = self.bar_index(m.bar) else { return };
        if let Some(ls) = &self.bars[bi].layer {
            ls.set_keyboard_interactivity(KeyboardInteractivity::None);
            ls.commit();
        }
        if notify && m.module < self.bars[bi].modules.len() {
            self.with_module(bi, m.module, |md, ui, cx| md.menu_closed(ui, cx));
        }
    }

    fn activate_menu_item(&mut self, idx: usize) {
        let Some(m) = &self.menu else { return };
        let Some(&(_, id)) = m.items.get(idx) else { return };
        let (bar, module) = (m.bar, m.module);
        self.close_menu(false);
        if let Some(bi) = self.bar_index(bar)
            && module < self.bars[bi].modules.len()
        {
            self.with_module(bi, module, |md, ui, cx| {
                md.menu_activate(ui, id, cx);
                md.menu_closed(ui, cx);
            });
        }
    }

    fn menu_select(&mut self, idx: Option<usize>) {
        let Some(m) = &mut self.menu else { return };
        for (i, (n, _)) in m.items.iter().enumerate() {
            m.popup.ui.set_state(*n, ST_HOVER, Some(i) == idx);
        }
        m.selected = idx;
        m.popup.surf.dirty = true;
    }

    fn menu_pointer(&mut self, ev: &PointerEvent) {
        let Some(m) = &mut self.menu else { return };
        let (x, y) = (ev.position.0 as f32, ev.position.1 as f32);
        match ev.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                // Only a real move arms release-to-activate, so the release of the opening click is ignored.
                if m.pointer.is_some_and(|p| (p.0 - x).abs() + (p.1 - y).abs() > 0.5) {
                    m.armed = true;
                }
                m.pointer = Some((x, y));
                let hit = m.popup.ui.hit(x, y);
                let idx = hit.and_then(|h| {
                    let chain = m.popup.ui.ancestors(h);
                    m.items.iter().position(|(n, _)| *n == h || chain.contains(n))
                });
                self.menu_select(idx);
            }
            PointerEventKind::Leave { .. } => {
                m.pointer = None;
                self.menu_select(None);
            }
            PointerEventKind::Press { .. } => m.armed = true,
            PointerEventKind::Release { .. } => {
                if m.armed
                    && let Some(i) = m.selected
                {
                    self.activate_menu_item(i);
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ pointer

    fn set_cursor(&mut self, shape: Shape) {
        if self.cursor_shape_current == Some(shape) {
            return;
        }
        if let Some(d) = &self.cursor_device {
            d.set_shape(self.enter_serial, shape);
            self.cursor_shape_current = Some(shape);
        }
    }

    /// The hit node and the index of the module that owns it.
    fn module_at(&self, bi: usize, x: f32, y: f32) -> (Option<NodeId>, Option<usize>) {
        let bar = &self.bars[bi];
        let hit = bar.ui.hit(x, y);
        let module = hit.and_then(|h| bar.ui.find_owner(h)).map(|(_, o)| o as usize - 1).filter(|m| *m < bar.modules.len());
        (hit, module)
    }

    fn bar_pointer_event(&mut self, bi: usize, ev: PEv) {
        let (x, y) = self.bars[bi].pointer.unwrap_or((-1.0, -1.0));
        let (hit, under) = self.module_at(bi, x, y);
        let bar = &self.bars[bi];
        if matches!(ev, PEv::Motion { .. } | PEv::Leave) && under != bar.hover_module {
            if let Some(old) = bar.hover_module
                && Some(old) != bar.grab
            {
                self.with_module(bi, old, |m, ui, cx| m.pointer(ui, None, &PEv::Leave, cx));
            }
            self.bars[bi].hover_module = under;
        }
        if matches!(ev, PEv::Leave) {
            if let Some(g) = self.bars[bi].grab {
                self.with_module(bi, g, |m, ui, cx| m.pointer(ui, None, &PEv::Leave, cx));
            }
            return;
        }
        let target = self.bars[bi].grab.or(under);
        if let Some(t) = target {
            let h = if under == Some(t) { hit } else { None };
            self.with_module(bi, t, |m, ui, cx| m.pointer(ui, h, &ev, cx));
        }
        let bar = &self.bars[bi];
        let pointer = hit.is_some_and(|h| bar.ui.wants_pointer_cursor(h));
        self.set_cursor(if pointer { Shape::Pointer } else { Shape::Default });
    }

    fn bar_for_surface(&self, s: &wl_surface::WlSurface) -> Option<usize> {
        self.bars.iter().position(|b| b.layer.as_ref().is_some_and(|l| l.wl_surface() == s))
    }

    fn surf_for(&mut self, s: &wl_surface::WlSurface) -> Option<&mut Surf> {
        if let Some(bi) = self.bar_for_surface(s) {
            return self.bars[bi].surf.as_mut();
        }
        let menu = self.menu.as_mut().map(|m| &mut m.popup);
        let tooltip = self.tooltip.as_mut().map(|t| &mut t.popup);
        menu.into_iter().chain(tooltip).find(|p| p.popup.wl_surface() == s).map(|p| &mut p.surf)
    }
}

/// Builds `window#panel > box > box.modules-{left,center,right}` and the modules for one bar.
/// Returns the tree, the modules, the parent node of each module and the configured height.
pub fn build_bar_tree(engine: Rc<Engine>, cfg: &Value, output_name: &str, tx: &Sender) -> (Ui, Vec<Box<dyn Module>>, Vec<NodeId>, u32) {
    let mut ui = Ui::new(engine, "window");
    let root = ui.root;
    ui.set_name(root, "panel");
    ui.add_class(root, "background");
    ui.add_class(root, output_name);
    if let Some(n) = cfg.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
        ui.add_class(root, n);
    }
    let position = match cfg.get("position").and_then(Value::as_str) {
        None | Some("top") => "top",
        Some("bottom") => "bottom",
        Some(other) => {
            tracing::warn!(position = other, "only top and bottom bars are supported, using top");
            "top"
        }
    };
    ui.add_class(root, position);
    let height = cfg.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
    ui.set_size_request(root, -1.0, height as f32);
    let spacing = cfg.get("spacing").and_then(Value::as_f64).unwrap_or(0.0) as f32;
    let main = ui.add_box(root, "box", false);
    let mk = |ui: &mut Ui, class: &str| {
        let b = ui.add_box(main, "box", false);
        ui.add_class(b, class);
        if let crate::ui::Kind::Box { spacing: s, .. } = &mut ui.node_mut(b).kind {
            *s = spacing;
        }
        b
    };
    let left = mk(&mut ui, "modules-left");
    let center = mk(&mut ui, "modules-center");
    let right = mk(&mut ui, "modules-right");
    ui.node_mut(center).expand = true;
    ui.node_mut(right).pack_end = true;
    let mut modules_out = Vec::new();
    let mut placements = Vec::new();
    for (key, parent) in [("modules-left", left), ("modules-center", center), ("modules-right", right)] {
        for name in cfg.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if let Some(m) = modules::create(name, cfg, tx) {
                placements.push(parent);
                modules_out.push(m);
            }
        }
    }
    (ui, modules_out, placements, height)
}

pub fn tooltip_ui(engine: Rc<Engine>, text: &str) -> Ui {
    let mut ui = Ui::new(engine, "tooltip");
    let root = ui.root;
    ui.add_class(root, "background");
    ui.add_class(root, "csd");
    let bx = ui.add_box(root, "box", false);
    ui.add_label(bx, text, true);
    ui
}

/// Builds `window.popup > decoration > menu > menuitem*`; returns the tree, the decoration and the items.
pub fn menu_ui(engine: Rc<Engine>, labels: &[&str]) -> (Ui, NodeId, Vec<NodeId>) {
    let mut ui = Ui::new(engine, "window");
    let root = ui.root;
    for c in ["background", "csd", "popup"] {
        ui.add_class(root, c);
    }
    let deco = ui.add_box(root, "decoration", false);
    let menu = ui.add_box(deco, "menu", true);
    let mut items = Vec::new();
    for label in labels {
        let mi = ui.add_box(menu, "menuitem", false);
        let l = ui.add_label(mi, label, false);
        if let Some(ld) = ui.label_mut(l) {
            ld.xalign = 0.0;
        }
        items.push(mi);
    }
    (ui, deco, items)
}

/// Sets the popup's shadow inset and returns its surface size.
pub fn popup_size(ui: &mut Ui, te: &mut TextEngine) -> (u32, u32) {
    let (w, h) = ui.natural_size(te, Instant::now());
    // Like GTK, a node's margin is the room its shadow draws into; only the overflow needs extra inset.
    let mut inset = [0.0f32; 4];
    let root = ui.root;
    let decorations: Vec<NodeId> = ui.node(root).children.iter().copied().filter(|&c| ui.node(c).tag == "decoration").collect();
    for n in std::iter::once(root).chain(decorations) {
        let style = &ui.node(n).style;
        let e = crate::ui::shadow_extents(style);
        for (i, v) in inset.iter_mut().enumerate() {
            *v = v.max(e[i] - style.margin[i]);
        }
    }
    ui.root_inset = inset;
    ((w + inset[1] + inset[3]).ceil().max(1.0) as u32, (h + inset[0] + inset[2]).ceil().max(1.0) as u32)
}

fn render_surface(surface: &wl_surface::WlSurface, surf: &mut Surf, ui: &mut Ui, te: &mut TextEngine, pool: &mut SlotPool, qh: &QueueHandle<App>) {
    surf.dirty |= ui.needs_redraw;
    if !surf.configured || surf.frame_pending || !surf.dirty {
        return;
    }
    let now = Instant::now();
    let (pw, ph) = surf.buffer_size();
    let damage = ui.repaint(pw, ph, te, now);
    let animating = ui.animating(now);
    let Some(pm) = ui.canvas() else { return };
    present(surface, surf, pm, &damage, pool, qh);
    surf.dirty = animating;
}

fn present(surface: &wl_surface::WlSurface, surf: &mut Surf, pm: &Pixmap, damage: &[PxRect], pool: &mut SlotPool, qh: &QueueHandle<App>) {
    let (pw, ph) = (pm.width(), pm.height());
    let Ok((buffer, canvas)) = pool.create_buffer(pw as i32, ph as i32, pw as i32 * 4, wl_shm::Format::Argb8888) else { return };
    for (dst, src) in canvas.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
    for d in damage {
        surface.damage_buffer(d.x0, d.y0, d.w(), d.h());
    }
    surface.frame(qh, surface.clone());
    if buffer.attach_to(surface).is_err() {
        return;
    }
    match &surf.viewport {
        Some(v) => {
            surface.set_buffer_scale(1);
            v.set_destination(surf.width as i32, surf.height as i32);
        }
        None => surface.set_buffer_scale(surf.int_scale),
    }
    surface.commit();
    surf.frame_pending = true;
}

fn render_popup(p: &mut PopupSurf, te: &mut TextEngine, pool: &mut SlotPool, qh: &QueueHandle<App>) {
    let s = &p.surf;
    if p.ui.width != s.width as f32 || p.ui.height != s.height as f32 {
        p.ui.width = s.width as f32;
        p.ui.height = s.height as f32;
        p.ui.relayout();
    }
    if p.ui.scale != s.scale {
        p.ui.scale = s.scale;
        p.ui.invalidate();
    }
    render_surface(p.popup.wl_surface(), &mut p.surf, &mut p.ui, te, pool, qh);
}

fn bind_globals(globals: &GlobalList, qh: &QueueHandle<App>) -> Result<AppGlobals, String> {
    Ok(AppGlobals {
        compositor: CompositorState::bind(globals, qh).map_err(|e| format!("wl_compositor: {e}"))?,
        layer_shell: LayerShell::bind(globals, qh).map_err(|e| format!("layer shell: {e}"))?,
        xdg_shell: XdgShell::bind(globals, qh).map_err(|e| format!("xdg_wm_base: {e}"))?,
        frac_mgr: globals.bind::<WpFractionalScaleManagerV1, _, _>(qh, 1..=1, ()).ok(),
        viewporter: globals.bind::<WpViewporter, _, _>(qh, 1..=1, ()).ok(),
    })
}

fn start_signals(tx: Sender) {
    let mut sigs = vec![libc::SIGUSR1, libc::SIGUSR2, libc::SIGINT, libc::SIGTERM];
    sigs.extend(libc::SIGRTMIN()..=libc::SIGRTMAX());
    match signal_hook::iterator::Signals::new(&sigs) {
        Ok(mut signals) => {
            std::thread::Builder::new()
                .name("signals".into())
                .spawn(move || {
                    for s in signals.forever() {
                        if tx.send(Msg::Signal(s)).is_err() {
                            return;
                        }
                    }
                })
                .ok();
        }
        Err(e) => tracing::error!(%e, "signal handling unavailable"),
    }
}

// ---------------------------------------------------------------- handlers

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, factor: i32) {
        if let Some(s) = self.surf_for(surface) {
            s.int_scale = factor;
            if s.frac.is_none() {
                s.scale = factor as f32;
            }
            s.dirty = true;
        }
    }

    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if let Some(s) = self.surf_for(surface) {
            s.frame_pending = false;
        }
    }

    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}

    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.create_bars_for_output(output);
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.create_bars_for_output(output);
    }

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.remove_bars_for_output(&output);
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if let Some(bi) = self.bar_for_surface(layer.wl_surface()) {
            self.unmap_bar(bi);
        }
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        let Some(bi) = self.bar_for_surface(layer.wl_surface()) else { return };
        let bar = &mut self.bars[bi];
        if let Some(s) = &mut bar.surf {
            if cfg.new_size.0 > 0 {
                s.width = cfg.new_size.0;
            }
            if cfg.new_size.1 > 0 {
                s.height = cfg.new_size.1;
            }
            s.configured = true;
            s.dirty = true;
            bar.ui.relayout();
        }
    }
}

impl PopupHandler for App {
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup, cfg: PopupConfigure) {
        if let Some(s) = self.surf_for(popup.wl_surface()) {
            if cfg.width > 0 {
                s.width = cfg.width as u32;
            }
            if cfg.height > 0 {
                s.height = cfg.height as u32;
            }
            s.configured = true;
            s.dirty = true;
        }
    }

    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        if self.menu.as_ref().is_some_and(|m| m.popup.popup.wl_surface() == popup.wl_surface()) {
            self.close_menu(true);
        } else if self.tooltip.as_ref().is_some_and(|t| t.popup.popup.wl_surface() == popup.wl_surface()) {
            self.hide_tooltip();
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.adopt_seat(qh, seat);
    }

    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        self.adopt_seat(qh, seat.clone());
        if cap == Capability::Pointer
            && self.pointer.is_none()
            && let Ok(p) = self.seat_state.get_pointer(qh, &seat)
        {
            self.cursor_device = self.cursor_shape.as_ref().map(|c| c.get_shape_device(&p, qh));
            self.pointer = Some(p);
        }
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seat_state.get_keyboard(qh, &seat, None).ok();
        }
    }

    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Pointer {
            if let Some(d) = self.cursor_device.take() {
                d.destroy();
            }
            if let Some(p) = self.pointer.take() {
                p.release();
            }
        }
        if cap == Capability::Keyboard
            && let Some(k) = self.keyboard.take()
        {
            k.release();
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for App {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for ev in events {
            if self.menu.as_ref().is_some_and(|m| m.popup.popup.wl_surface() == &ev.surface) {
                if let PointerEventKind::Enter { serial } = ev.kind {
                    self.enter_serial = serial;
                    self.cursor_shape_current = None;
                    self.set_cursor(Shape::Default);
                }
                self.menu_pointer(ev);
                continue;
            }
            let Some(bi) = self.bar_for_surface(&ev.surface) else { continue };
            if self.menu.is_some() && matches!(ev.kind, PointerEventKind::Press { .. }) {
                self.close_menu(true);
                self.bars[bi].swallowed += 1;
                continue;
            }
            let (x, y) = (ev.position.0 as f32, ev.position.1 as f32);
            let id = self.bars[bi].id;
            match ev.kind {
                PointerEventKind::Enter { serial } => {
                    self.enter_serial = serial;
                    self.cursor_shape_current = None;
                    self.bars[bi].pointer = Some((x, y));
                    self.bars[bi].ui.set_pointer(Some((x, y)));
                    self.bar_pointer_event(bi, PEv::Motion { x, y });
                    self.update_tooltip(id, false);
                }
                PointerEventKind::Motion { .. } => {
                    self.bars[bi].pointer = Some((x, y));
                    self.bars[bi].ui.set_pointer(Some((x, y)));
                    self.bar_pointer_event(bi, PEv::Motion { x, y });
                    if self.bars[bi].buttons_down == 0 {
                        self.update_tooltip(id, false);
                    }
                }
                PointerEventKind::Leave { .. } => {
                    self.bar_pointer_event(bi, PEv::Leave);
                    let bar = &mut self.bars[bi];
                    bar.pointer = None;
                    bar.ui.set_pointer(None);
                    bar.grab = None;
                    bar.buttons_down = 0;
                    bar.swallowed = 0;
                    bar.hover_module = None;
                    self.cancel_tooltip();
                }
                PointerEventKind::Press { button, serial, .. } => {
                    self.cancel_tooltip();
                    self.bars[bi].pointer = Some((x, y));
                    if self.bars[bi].grab.is_none() {
                        self.bars[bi].grab = self.module_at(bi, x, y).1;
                    }
                    self.bars[bi].buttons_down += 1;
                    self.bar_pointer_event(bi, PEv::Press { button: Button::from_linux(button), x, y, serial });
                }
                PointerEventKind::Release { .. } if self.bars[bi].swallowed > 0 => self.bars[bi].swallowed -= 1,
                PointerEventKind::Release { button, .. } => {
                    self.bar_pointer_event(bi, PEv::Release { button: Button::from_linux(button), x, y });
                    let bar = &mut self.bars[bi];
                    bar.buttons_down = bar.buttons_down.saturating_sub(1);
                    if bar.buttons_down == 0 {
                        bar.grab = None;
                        self.bar_pointer_event(bi, PEv::Motion { x, y });
                    }
                }
                PointerEventKind::Axis { horizontal, vertical, .. } => {
                    let dx = horizontal.absolute / 10.0;
                    let dy = vertical.absolute / 10.0;
                    if dx != 0.0 || dy != 0.0 {
                        let discrete = horizontal.discrete != 0 || vertical.discrete != 0;
                        self.bar_pointer_event(bi, PEv::Scroll { dx, dy, discrete });
                    }
                }
            }
        }
    }
}

impl KeyboardHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}

    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, ev: KeyEvent) {
        self.menu_key(ev.keysym);
    }

    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, ev: KeyEvent) {
        self.menu_key(ev.keysym);
    }

    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}

    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: Modifiers, _: RawModifiers, _: u32) {}
}

impl App {
    fn menu_key(&mut self, key: Keysym) {
        let Some(m) = &self.menu else { return };
        let n = m.items.len();
        if n == 0 {
            return;
        }
        let sel = m.selected;
        match key {
            Keysym::Escape => self.close_menu(true),
            Keysym::Down | Keysym::Tab => self.menu_select(Some(sel.map_or(0, |s| (s + 1) % n))),
            Keysym::Up | Keysym::ISO_Left_Tab => self.menu_select(Some(sel.map_or(n - 1, |s| (s + n - 1) % n))),
            Keysym::Home => self.menu_select(Some(0)),
            Keysym::End => self.menu_select(Some(n - 1)),
            Keysym::Return | Keysym::KP_Enter | Keysym::space => {
                if let Some(s) = sel {
                    self.activate_menu_item(s);
                }
            }
            _ => {}
        }
    }

    fn dnd_event(&mut self, ev: Option<(f32, f32, Option<usize>)>) {
        let prev = self.bars.iter().position(|b| b.dnd_module.is_some());
        match ev {
            Some((x, y, Some(bi))) => {
                if let Some(p) = prev.filter(|p| *p != bi) {
                    self.dnd_leave_bar(p);
                }
                let (hit, under) = self.module_at(bi, x, y);
                if self.bars[bi].dnd_module != under {
                    self.dnd_leave_bar(bi);
                }
                self.bars[bi].dnd_module = under;
                self.bars[bi].dnd_pos = Some((x, y));
                if let Some(m) = under {
                    self.with_module(bi, m, |md, ui, cx| md.pointer(ui, hit, &PEv::DndMotion, cx));
                }
            }
            _ => {
                if let Some(p) = prev {
                    self.dnd_leave_bar(p);
                }
            }
        }
    }

    fn dnd_leave_bar(&mut self, bi: usize) {
        if let Some(m) = self.bars[bi].dnd_module.take() {
            self.with_module(bi, m, |md, ui, cx| md.pointer(ui, None, &PEv::DndLeave, cx));
        }
        self.bars[bi].dnd_pos = None;
    }
}

impl DataDeviceHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_device::WlDataDevice, x: f64, y: f64, s: &wl_surface::WlSurface) {
        let bi = self.bar_for_surface(s);
        self.dnd_event(Some((x as f32, y as f32, bi)));
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_device::WlDataDevice) {
        self.dnd_event(None);
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_device::WlDataDevice, x: f64, y: f64) {
        let bi = self.bars.iter().position(|b| b.dnd_pos.is_some());
        self.dnd_event(Some((x as f32, y as f32, bi)));
    }

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_device::WlDataDevice) {}

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_device::WlDataDevice) {
        self.dnd_event(None);
    }
}

impl DataOfferHandler for App {
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: wl_data_device_manager::DndAction) {}
    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: wl_data_device_manager::DndAction) {}
}

impl DataSourceHandler for App {
    fn accept_mime(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_source::WlDataSource, _: Option<String>) {}
    fn send_request(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_source::WlDataSource, _: String, _: smithay_client_toolkit::data_device_manager::WritePipe) {}
    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_source::WlDataSource) {}
    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_source::WlDataSource) {}
    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_source::WlDataSource) {}
    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_source::WlDataSource, _: wl_data_device_manager::DndAction) {}
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<WpFractionalScaleManagerV1, ()> for App {
    fn event(_: &mut Self, _: &WpFractionalScaleManagerV1, _: <WpFractionalScaleManagerV1 as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WpFractionalScaleV1, wl_surface::WlSurface> for App {
    fn event(
        app: &mut Self,
        _: &WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        surface: &wl_surface::WlSurface,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev
            && let Some(s) = app.surf_for(surface)
        {
            s.scale = scale as f32 / 120.0;
            s.dirty = true;
        }
    }
}

impl Dispatch<WpViewporter, ()> for App {
    fn event(_: &mut Self, _: &WpViewporter, _: <WpViewporter as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WpViewport, ()> for App {
    fn event(_: &mut Self, _: &WpViewport, _: <WpViewport as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_keyboard!(App);
delegate_pointer!(App);
delegate_layer!(App);
smithay_client_toolkit::reexports::client::delegate_dispatch!(App: [
    smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_wm_base::XdgWmBase: smithay_client_toolkit::globals::GlobalData
] => XdgShell);
impl Dispatch<ZxdgDecorationManagerV1, smithay_client_toolkit::globals::GlobalData> for App {
    fn event(
        _: &mut Self,
        _: &ZxdgDecorationManagerV1,
        _: <ZxdgDecorationManagerV1 as Proxy>::Event,
        _: &smithay_client_toolkit::globals::GlobalData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_xdg_popup!(App);
delegate_data_device!(App);
delegate_registry!(App);
