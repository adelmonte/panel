use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tiny_skia::Pixmap;

use crate::modules::{Cx, Msg, Shared};
use crate::services::bluez::{BtState, Controller};
use crate::services::pulse::{Node, PulseState};
use crate::text::TextEngine;
use crate::ui::Ui;

/// Renders the bar for a fake output with canned compositor/audio/bluetooth state into PNG files,
/// without connecting to Wayland. Custom modules run their real commands.
pub fn run(config_path: &Path, style_path: &Path, out: &Path, width: f32, scale: f32, wait: Duration) -> Result<(), String> {
    let config = crate::config::load_json(config_path)?;
    let cfg = match &config {
        Value::Array(a) => a.first().cloned().unwrap_or(Value::Null),
        v => v.clone(),
    };
    let theme = crate::theme::build(style_path);
    let engine = Rc::new(theme.engine);
    let mut te = TextEngine::new();
    let output = "PREVIEW-1";
    let mut shared = Shared { niri: Default::default(), pulse: mock_pulse(), bt: mock_bt(), pulse_cmd: None };
    for ev in mock_niri(output) {
        shared.niri.apply(&ev);
    }

    let mut event_loop: calloop::EventLoop<'static, Vec<Msg>> = calloop::EventLoop::try_new().map_err(|e| e.to_string())?;
    let (tx, rx) = calloop::channel::channel::<Msg>();
    event_loop
        .handle()
        .insert_source(rx, |ev, _, q: &mut Vec<Msg>| {
            if let calloop::channel::Event::Msg(m) = ev {
                q.push(m);
            }
        })
        .map_err(|e| e.to_string())?;

    let (mut ui, mut modules, placements, min_h) = crate::app::build_bar_tree(engine.clone(), &cfg, output, &tx);
    ui.scale = scale;
    let mut requests = Vec::new();
    macro_rules! cx {
        ($i:expr) => {
            Cx { te: &mut te, output, module: $i, tx: &tx, requests: &mut requests, shared: &mut shared, now: Instant::now(), scale }
        };
    }
    for (i, parent) in placements.into_iter().enumerate() {
        modules[i].build(&mut ui, parent, &mut cx!(i));
    }
    for ev in mock_niri(output) {
        let msg = Msg::Niri(Box::new(ev));
        for (i, m) in modules.iter_mut().enumerate() {
            m.broadcast(&mut ui, &msg, &mut cx!(i));
        }
    }

    let deadline = Instant::now() + wait;
    let mut queue = Vec::new();
    while Instant::now() < deadline {
        let _ = event_loop.dispatch(Some(deadline.saturating_duration_since(Instant::now())), &mut queue);
        for msg in queue.drain(..) {
            if let Msg::Module(id, payload) = msg {
                if let Some(i) = modules.iter().position(|m| m.id() == id) {
                    modules[i].message(&mut ui, payload, &mut cx!(i));
                }
            }
        }
    }

    let height = ui.natural_height(&mut te, Instant::now()).ceil().max(min_h as f32);
    ui.width = width;
    ui.height = height;
    for _ in 0..4 {
        ui.layout(&mut te, Instant::now());
        for (i, m) in modules.iter_mut().enumerate() {
            m.after_layout(&mut ui, &mut cx!(i));
        }
        if !ui.is_layout_dirty() {
            break;
        }
    }
    // Let transitions/animations settle.
    let settled = Instant::now() + Duration::from_secs(2);
    save(&mut ui, &mut te, settled, out)?;
    println!("{}  ({}x{} logical, scale {})", out.display(), width, height, scale);
    let tips = out.with_extension("tooltips.txt");
    let dump: String = ui
        .tooltips()
        .into_iter()
        .filter(|(n, _)| ui.visible_in_tree(*n))
        .map(|(n, t)| format!("== {}\n{}\n", ui.node(n).name.clone().unwrap_or_default(), t))
        .collect();
    std::fs::write(&tips, dump).map_err(|e| e.to_string())?;

    let mut tip = Ui::new(engine.clone(), "tooltip");
    let root = tip.root;
    tip.add_class(root, "background");
    tip.add_class(root, "csd");
    let bx = tip.add_box(root, "box", false);
    tip.add_label(bx, "Firefox — <b>Example</b> page\nSecond line", true);
    tip.scale = scale;
    let (w, h) = tip.natural_size(&mut te, Instant::now());
    tip.width = w.ceil();
    tip.height = h.ceil();
    let p = out.with_file_name(format!("{}-tooltip.png", out.file_stem().and_then(|s| s.to_str()).unwrap_or("preview")));
    save(&mut tip, &mut te, settled, &p)?;
    println!("{}", p.display());

    let mut menu = Ui::new(engine, "window");
    let root = menu.root;
    for c in ["background", "csd", "popup"] {
        menu.add_class(root, c);
    }
    let deco = menu.add_box(root, "decoration", false);
    let mbox = menu.add_box(deco, "menu", true);
    let labels: Vec<String> = cfg
        .get("cffi/niri_window_buttons")
        .and_then(|w| w.get("context_menu"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|i| i.get("label").and_then(Value::as_str).map(str::to_string)).collect())
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| vec!["Maximize Column".into(), "Toggle Floating".into(), "Close Window".into()]);
    let mut items = Vec::new();
    for l in &labels {
        let mi = menu.add_box(mbox, "menuitem", false);
        let lb = menu.add_label(mi, l, false);
        if let Some(d) = menu.label_mut(lb) {
            d.xalign = 0.0;
        }
        items.push(mi);
    }
    menu.set_state(items[1], crate::css::style::ST_HOVER, true);
    menu.scale = scale;
    menu.update_styles(Instant::now());
    let deco_style = menu.node(deco).style.clone();
    let mut inset = [0.0f32; 4];
    for s in deco_style.box_shadow.iter().filter(|s| !s.inset) {
        let r = s.blur + s.spread;
        inset = [inset[0].max(r - s.y), inset[1].max(r + s.x), inset[2].max(r + s.y), inset[3].max(r - s.x)];
    }
    for i in 0..4 {
        inset[i] -= deco_style.margin[i];
    }
    menu.root_inset = inset.map(|v| v.max(0.0).ceil());
    let (w, h) = menu.natural_size(&mut te, Instant::now());
    menu.width = (w + menu.root_inset[1] + menu.root_inset[3]).ceil();
    menu.height = (h + menu.root_inset[0] + menu.root_inset[2]).ceil();
    let p = out.with_file_name(format!("{}-menu.png", out.file_stem().and_then(|s| s.to_str()).unwrap_or("preview")));
    save(&mut menu, &mut te, settled, &p)?;
    println!("{}", p.display());

    for m in &mut modules {
        m.shutdown();
    }
    Ok(())
}

fn save(ui: &mut Ui, te: &mut TextEngine, now: Instant, path: &Path) -> Result<(), String> {
    let pw = (ui.width * ui.scale).ceil().max(1.0) as u32;
    let ph = (ui.height * ui.scale).ceil().max(1.0) as u32;
    let mut pm = Pixmap::new(pw, ph).ok_or("pixmap")?;
    ui.paint(&mut pm, te, now);
    // Composite over a dark wallpaper-ish colour so translucency is visible.
    let mut bg = Pixmap::new(pw, ph).ok_or("pixmap")?;
    bg.fill(tiny_skia::Color::from_rgba8(0x24, 0x28, 0x30, 0xff));
    bg.draw_pixmap(0, 0, pm.as_ref(), &tiny_skia::PixmapPaint::default(), tiny_skia::Transform::identity(), None);
    bg.save_png(path).map_err(|e| e.to_string())
}

fn mock_pulse() -> PulseState {
    PulseState {
        connected: true,
        sink: Some(Node { name: "alsa_output.pci-0000_00_1f.3.analog-stereo".into(), description: "Built-in Audio".into(), volume: 0.45, muted: false }),
        source: Some(Node { name: "alsa_input.pci-0000_00_1f.3.analog-stereo".into(), description: "Built-in Mic".into(), volume: 0.8, muted: false }),
        ..Default::default()
    }
}

fn mock_bt() -> BtState {
    BtState {
        controllers: vec![Controller { path: "/org/bluez/hci0".into(), alias: "hci0".into(), powered: true, pairable: true, ..Default::default() }],
        ..Default::default()
    }
}

fn mock_niri(output: &str) -> Vec<niri_ipc::Event> {
    let ws = |id: u64, idx: u8, active: bool, win: Option<u64>| {
        json!({"id": id, "idx": idx, "name": null, "output": output, "is_urgent": false, "is_active": active, "is_focused": active, "active_window_id": win})
    };
    let win = |id: u64, title: &str, app: &str, ws: u64, col: usize, focused: bool| {
        json!({"id": id, "title": title, "app_id": app, "pid": null, "workspace_id": ws, "is_focused": focused, "is_floating": false,
               "is_urgent": false, "layout": {"pos_in_scrolling_layout": [col, 1], "tile_size": [960.0, 1080.0], "window_size": [960, 1080],
               "tile_pos_in_workspace_view": null, "window_offset_in_tile": [0.0, 0.0]}, "focus_timestamp": null})
    };
    let workspaces = json!({"WorkspacesChanged": {"workspaces": [ws(1, 1, true, Some(10)), ws(2, 2, false, Some(20)), ws(3, 3, false, None)]}});
    let windows = json!({"WindowsChanged": {"windows": [
        win(10, "Mozilla Firefox — a page with a rather long title that should fade out", "firefox", 1, 1, true),
        win(11, "~/Documents/Development/panel", "kitty", 1, 2, false),
        win(12, "Signal (3)", "signal", 1, 3, false),
        win(20, "Files", "org.kde.dolphin", 2, 1, false),
    ]}});
    [workspaces, windows].into_iter().filter_map(|v| serde_json::from_value(v).map_err(|e| eprintln!("mock niri event: {e}")).ok()).collect()
}
