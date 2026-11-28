
mod app;
mod config;
mod css;
mod diag;
mod draw;
mod exec;
mod format;
mod icons;
mod markup;
mod modules;
mod preview;
mod services;
mod text;
mod theme;
mod ui;
mod validate;

use std::path::PathBuf;

const USAGE: &str = "Usage: panel [OPTIONS]

A status bar for Wayland compositors (layer-shell), configured like waybar.

Options:
  -c, --config <PATH>       Config file (default: ~/.config/panel/config.jsonc; falls back to waybar's,
                            then to the built-in default)
  -s, --style <PATH>        Stylesheet (default: style.css next to the config)
  -l, --log-level <LEVEL>   trace, debug, info, warning, error, critical or off
      --process-name <NAME> Process name shown by ps/pgrep (default: panel). Set it to
                            waybar if existing scripts signal `pkill -RTMIN+N waybar`
      --init                Write the default config and style to ~/.config/panel and exit
      --check               Report problems in the config and style, then exit
      --preview <PNG>       Render the bar offscreen with sample data to a PNG and exit
      --preview-width <PX>  Logical width for --preview (default 1920)
      --preview-scale <S>   Scale for --preview (default 2)
  -h, --help                Show this help
  -v, --version             Show version
";

fn find_config(name_candidates: &[&str]) -> Option<PathBuf> {
    let base = config::config_home();
    for dir in ["panel", "waybar"] {
        for n in name_candidates {
            let p = base.join(dir).join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    for n in name_candidates {
        let p = PathBuf::from("/etc/xdg/waybar").join(n);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn init() -> i32 {
    let dir = config::config_home().join("panel");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("panel: {}: {e}", dir.display());
        return 1;
    }
    let mut status = 0;
    for (name, content) in [("config.jsonc", config::DEFAULT_CONFIG), ("style.css", config::DEFAULT_STYLE)] {
        let path = dir.join(name);
        if path.exists() {
            println!("{} already exists, left unchanged", path.display());
            continue;
        }
        match std::fs::write(&path, content) {
            Ok(()) => println!("wrote {}", path.display()),
            Err(e) => {
                eprintln!("panel: {}: {e}", path.display());
                status = 1;
            }
        }
    }
    status
}

fn set_process_name(name: &str) {
    if name.is_empty() {
        return;
    }
    let mut buf = [0u8; 16];
    let n = name.len().min(15);
    buf[..n].copy_from_slice(&name.as_bytes()[..n]);
    unsafe {
        libc::prctl(libc::PR_SET_NAME, buf.as_ptr() as libc::c_ulong, 0, 0, 0);
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut config_path = None;
    let mut style_path = None;
    let mut log_level = None;
    let mut process_name = "panel".to_string();
    let mut preview: Option<PathBuf> = None;
    let mut preview_width = 1920.0f32;
    let mut preview_scale = 2.0f32;
    let mut check = false;
    while let Some(a) = args.next() {
        let (key, inline) = match a.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k.to_string(), Some(v.to_string())),
            _ => (a.clone(), None),
        };
        let mut val = || inline.clone().or_else(|| args.next());
        match key.as_str() {
            "-c" | "--config" => config_path = val().map(|v| config::expand_path(&v)),
            "-s" | "--style" => style_path = val().map(|v| config::expand_path(&v)),
            "-l" | "--log-level" => log_level = val(),
            "--process-name" => process_name = val().unwrap_or_default(),
            "--preview" => preview = val().map(PathBuf::from),
            "--preview-width" => preview_width = val().and_then(|v| v.parse().ok()).unwrap_or(preview_width),
            "--preview-scale" => preview_scale = val().and_then(|v| v.parse().ok()).unwrap_or(preview_scale),
            "--init" => {
                std::process::exit(init());
            }
            "--check" => check = true,
            "-h" | "--help" => {
                print!("{USAGE}");
                return;
            }
            "-v" | "--version" => {
                println!("panel {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            other => {
                eprintln!("unknown argument: {other}\n\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    let level = match log_level.as_deref() {
        Some("warning") => "warn".to_string(),
        Some("critical") => "error".to_string(),
        Some(l) => l.to_string(),
        None => std::env::var("RUST_LOG").unwrap_or_else(|_| "warn".into()),
    };
    // Closing a module's D-Bus connection on reload makes zbus warn that it can't remove its match rules.
    let level = if level.contains("zbus") { level } else { format!("{level},zbus::message_stream=error") };
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::new(level)).with_writer(std::io::stderr).init();

    let config_path = config_path.or_else(|| find_config(&["config.jsonc", "config.json", "config"])).unwrap_or_else(|| {
        tracing::info!("no config found in ~/.config/panel or ~/.config/waybar, using the built-in default");
        config::config_home().join("panel/config.jsonc")
    });
    let style_path = style_path.unwrap_or_else(|| {
        let p = config_path.with_file_name("style.css");
        if p.is_file() { p } else { find_config(&["style.css"]).unwrap_or(p) }
    });
    if check {
        let mut problems = match config::load(&config_path) {
            Ok((_, p)) => p,
            Err(e) => vec![e],
        };
        problems.extend(theme::build(&style_path).problems);
        if problems.is_empty() {
            println!("{}: no problems found", config_path.display());
            return;
        }
        for p in &problems {
            println!("{p}");
        }
        std::process::exit(1);
    }
    if let Some(out) = preview {
        if let Err(e) = preview::run(&config_path, &style_path, &out, preview_width, preview_scale, std::time::Duration::from_secs(3)) {
            eprintln!("panel: {e}");
            std::process::exit(1);
        }
        return;
    }
    set_process_name(&process_name);
    tracing::info!(config = %config_path.display(), style = %style_path.display(), "starting");
    if let Err(e) = app::App::run(app::Options { config_path, style_path }) {
        eprintln!("panel: {e}");
        std::process::exit(1);
    }
}
