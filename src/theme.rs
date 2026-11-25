use std::path::{Path, PathBuf};

use crate::css::parse::Sheet;
use crate::css::style::{Engine, FontDefaults, ORIGIN_APP, ORIGIN_THEME, ORIGIN_USER};
use crate::icons::gtk_setting;

// GTK themes give menus a margin meant for their own popup windows; here it would leave a gap between the
// menu and the decoration's frame and shadow.
const POPUP_MENU_CSS: &str = "
    window.popup decoration menu {
        margin: 0;
    }
";

const WORKSPACE_DRAG_CSS: &str = "
    .workspace-button.dragging {
        opacity: 0.6;
        background-color: rgba(102, 204, 255, 0.3);
    }
    .workspace-button.drag-over {
        background-color: rgba(102, 255, 153, 0.2);
        border: 1px dashed rgba(102, 255, 153, 0.6);
    }
";

fn find_theme_css(name: &str, dark: bool) -> Option<PathBuf> {
    let home = crate::config::home();
    let mut dirs = vec![home.join(".local/share/themes"), home.join(".themes")];
    for d in crate::icons::data_dirs() {
        dirs.push(d.join("themes"));
    }
    let files: &[&str] = if dark { &["gtk-dark.css", "gtk.css"] } else { &["gtk.css"] };
    for d in dirs {
        for f in files {
            let p = d.join(name).join("gtk-3.0").join(f);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Parses "Family Name [Style...] Size" like Pango font descriptions.
pub fn font_defaults() -> FontDefaults {
    let desc = gtk_setting("gtk-font-name").unwrap_or_else(|| "Sans 10".into());
    let mut words: Vec<&str> = desc.split_whitespace().collect();
    let mut size = 10.0f32;
    if let Some(last) = words.last() {
        if let Ok(v) = last.trim_end_matches("px").parse::<f32>() {
            size = if last.ends_with("px") { v * 0.75 } else { v };
            words.pop();
        }
    }
    let mut weight = 400u16;
    let styles = [
        ("Thin", 100),
        ("Ultra-Light", 200),
        ("Extra-Light", 200),
        ("Light", 300),
        ("Semi-Light", 350),
        ("Book", 380),
        ("Regular", 400),
        ("Medium", 500),
        ("Semi-Bold", 600),
        ("Bold", 700),
        ("Ultra-Bold", 800),
        ("Heavy", 900),
    ];
    while let Some(last) = words.last() {
        match styles.iter().find(|(n, _)| n.eq_ignore_ascii_case(last)) {
            Some((_, w)) if words.len() > 1 => {
                weight = *w;
                words.pop();
            }
            _ => break,
        }
    }
    FontDefaults { family: vec![words.join(" ")], size: size * 96.0 / 72.0, weight }
}

pub struct Theme {
    pub engine: Engine,
    /// Files whose changes should trigger a style reload.
    pub watched: Vec<PathBuf>,
}

pub fn build(style: &Path) -> Theme {
    let mut engine = Engine::default();
    let mut watched = Vec::new();
    let dark = gtk_setting("gtk-application-prefer-dark-theme").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let theme_name = std::env::var("GTK_THEME").ok().or_else(|| gtk_setting("gtk-theme-name")).unwrap_or_else(|| "Adwaita".into());
    let (theme_name, dark) = match theme_name.split_once(':') {
        Some((n, v)) => (n.to_string(), dark || v == "dark"),
        None => (theme_name, dark),
    };
    match find_theme_css(&theme_name, dark) {
        Some(p) => match Sheet::load_file(&p) {
            Ok(s) => engine.add_sheet(ORIGIN_THEME, s, 0),
            Err(e) => tracing::warn!(e, "theme css"),
        },
        None => tracing::info!(theme = theme_name, "GTK theme not found, using built-in defaults"),
    }
    engine.add_sheet(ORIGIN_APP, Sheet::parse(WORKSPACE_DRAG_CSS, None), 0);
    engine.add_sheet(ORIGIN_APP, Sheet::parse(POPUP_MENU_CSS, None), 0);
    engine.add_sheet(ORIGIN_APP, Sheet::parse(crate::modules::window_buttons::STYLES, None), crate::modules::window_buttons::SCOPE);
    let user_gtk = crate::config::config_home().join("gtk-3.0/gtk.css");
    if user_gtk.is_file() {
        if let Ok(s) = Sheet::load_file(&user_gtk) {
            engine.add_sheet(ORIGIN_USER, s, 0);
        }
    }
    match Sheet::load_file(style) {
        Ok(s) => {
            watched.extend(s.imported_files.iter().cloned());
            engine.add_sheet(ORIGIN_USER, s, 0);
        }
        Err(e) => tracing::error!(e, "failed to load style"),
    }
    if watched.is_empty() {
        watched.push(style.to_path_buf());
    }
    engine.font_defaults = Some(font_defaults());
    Theme { engine, watched }
}
