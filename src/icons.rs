use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use tiny_skia::Pixmap;

#[derive(Debug, Clone)]
struct Dir {
    path: String,
    size: u32,
    scale: u32,
    min: u32,
    max: u32,
    threshold: u32,
    kind: DirKind,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum DirKind {
    Fixed,
    Scalable,
    Threshold,
}

#[derive(Debug)]
struct Theme {
    roots: Vec<PathBuf>,
    dirs: Vec<Dir>,
    inherits: Vec<String>,
}

pub fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let home = crate::config::home();
    dirs.push(std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share")));
    dirs.push(home.join(".local/share/flatpak/exports/share"));
    match std::env::var("XDG_DATA_DIRS") {
        Ok(v) if !v.is_empty() => dirs.extend(v.split(':').map(PathBuf::from)),
        _ => dirs.extend([PathBuf::from("/usr/local/share"), PathBuf::from("/usr/share")]),
    }
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share"));
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    dirs
}

fn icon_base_dirs() -> Vec<PathBuf> {
    let mut v = vec![crate::config::home().join(".icons")];
    v.extend(data_dirs().into_iter().map(|d| d.join("icons")));
    v.push(PathBuf::from("/usr/share/pixmaps"));
    v
}

/// Minimal freedesktop .ini style parser: returns (section, key, value) for each entry.
pub fn parse_ini(src: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut section = String::new();
    for line in src.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if l.starts_with('[') && l.ends_with(']') {
            section = l[1..l.len() - 1].to_string();
            continue;
        }
        if let Some((k, v)) = l.split_once('=') {
            out.push((section.clone(), k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

fn load_theme(name: &str) -> Option<Theme> {
    let roots: Vec<PathBuf> = icon_base_dirs().into_iter().map(|b| b.join(name)).filter(|p| p.is_dir()).collect();
    let index = roots.iter().map(|r| r.join("index.theme")).find(|p| p.is_file())?;
    let src = std::fs::read_to_string(index).ok()?;
    let entries = parse_ini(&src);
    let get = |sec: &str, key: &str| entries.iter().find(|(s, k, _)| s == sec && k == key).map(|(_, _, v)| v.clone());
    let mut dir_names: Vec<String> =
        get("Icon Theme", "Directories").unwrap_or_default().split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    dir_names.extend(
        get("Icon Theme", "ScaledDirectories").unwrap_or_default().split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
    );
    let mut dirs = Vec::new();
    for d in dir_names {
        let size: u32 = get(&d, "Size").and_then(|v| v.parse().ok()).unwrap_or(0);
        if size == 0 {
            continue;
        }
        let kind = match get(&d, "Type").as_deref() {
            Some("Fixed") => DirKind::Fixed,
            Some("Scalable") => DirKind::Scalable,
            _ => DirKind::Threshold,
        };
        dirs.push(Dir {
            size,
            scale: get(&d, "Scale").and_then(|v| v.parse().ok()).unwrap_or(1),
            min: get(&d, "MinSize").and_then(|v| v.parse().ok()).unwrap_or(size),
            max: get(&d, "MaxSize").and_then(|v| v.parse().ok()).unwrap_or(size),
            threshold: get(&d, "Threshold").and_then(|v| v.parse().ok()).unwrap_or(2),
            kind,
            path: d,
        });
    }
    let inherits = get("Icon Theme", "Inherits").unwrap_or_default().split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    Some(Theme { roots, dirs, inherits })
}

impl Dir {
    fn matches(&self, size: u32, scale: u32) -> bool {
        if self.scale != scale {
            return false;
        }
        match self.kind {
            DirKind::Fixed => self.size == size,
            DirKind::Scalable => self.min <= size && size <= self.max,
            DirKind::Threshold => self.size.saturating_sub(self.threshold) <= size && size <= self.size + self.threshold,
        }
    }
    fn distance(&self, size: u32, scale: u32) -> u32 {
        let s = size * scale;
        match self.kind {
            DirKind::Fixed => (self.size * self.scale).abs_diff(s),
            DirKind::Scalable => {
                if s < self.min * self.scale {
                    self.min * self.scale - s
                } else if s > self.max * self.scale {
                    s - self.max * self.scale
                } else {
                    0
                }
            }
            DirKind::Threshold => {
                if s < (self.size.saturating_sub(self.threshold)) * self.scale {
                    self.min * self.scale - s.min(self.min * self.scale)
                } else if s > (self.size + self.threshold) * self.scale {
                    s - self.max * self.scale.min(s)
                } else {
                    0
                }
            }
        }
    }
}

const EXTS: [&str; 3] = ["png", "svg", "xpm"];

pub struct IconThemes {
    chain: Vec<Theme>,
    cache: HashMap<(String, u32), Option<PathBuf>>,
    desktop_cache: HashMap<String, Option<PathBuf>>,
    pixmaps: HashMap<(PathBuf, u32), Option<Rc<Pixmap>>>,
    desktop_index: Option<Vec<DesktopEntry>>,
}

#[derive(Debug, Clone)]
pub struct DesktopEntry {
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub icon: Option<String>,
    pub exec: Option<String>,
    pub wm_class: Option<String>,
    pub keywords: String,
    pub generic: String,
    pub no_display: bool,
}

fn read_gtk_setting(key: &str) -> Option<String> {
    let path = crate::config::config_home().join("gtk-3.0/settings.ini");
    let src = std::fs::read_to_string(path).ok()?;
    parse_ini(&src).into_iter().find(|(s, k, _)| s == "Settings" && k == key).map(|(_, _, v)| v)
}

pub fn gtk_setting(key: &str) -> Option<String> {
    read_gtk_setting(key)
}

impl IconThemes {
    pub fn new(theme_override: Option<&str>) -> IconThemes {
        let primary = theme_override.map(str::to_string).or_else(|| read_gtk_setting("gtk-icon-theme-name")).unwrap_or_else(|| "hicolor".into());
        let fallback = read_gtk_setting("gtk-fallback-icon-theme");
        let mut chain = Vec::new();
        let mut seen = Vec::new();
        let mut queue = vec![primary];
        if let Some(f) = fallback {
            queue.push(f);
        }
        let mut i = 0;
        while i < queue.len() {
            let n = queue[i].clone();
            i += 1;
            if seen.contains(&n) || n == "hicolor" {
                continue;
            }
            seen.push(n.clone());
            if let Some(t) = load_theme(&n) {
                for inh in &t.inherits {
                    queue.insert(i, inh.clone());
                }
                chain.push(t);
            }
        }
        if let Some(h) = load_theme("hicolor") {
            chain.push(h);
        }
        IconThemes { chain, cache: HashMap::new(), desktop_cache: HashMap::new(), pixmaps: HashMap::new(), desktop_index: None }
    }

    /// Finds the best file for `name` at `size` (logical px) for the given integer scale.
    pub fn lookup(&mut self, name: &str, size: u32) -> Option<PathBuf> {
        if name.starts_with('/') {
            let p = PathBuf::from(name);
            return p.is_file().then_some(p);
        }
        let key = (name.to_string(), size);
        if let Some(r) = self.cache.get(&key) {
            return r.clone();
        }
        let res = self.lookup_uncached(name, size).or_else(|| {
            // GTK falls back from "foo-bar-baz" to "foo-bar" to "foo".
            let mut n = name;
            while let Some(p) = n.rfind('-') {
                n = &n[..p];
                if let Some(r) = self.lookup_uncached(n, size) {
                    return Some(r);
                }
            }
            None
        });
        self.cache.insert(key, res.clone());
        res
    }

    fn lookup_uncached(&self, name: &str, size: u32) -> Option<PathBuf> {
        for theme in &self.chain {
            let mut best: Option<(u32, PathBuf)> = None;
            for d in &theme.dirs {
                for root in &theme.roots {
                    for ext in EXTS {
                        let p = root.join(&d.path).join(format!("{name}.{ext}"));
                        if p.is_file() {
                            if d.matches(size, 1) {
                                return Some(p);
                            }
                            let dist = d.distance(size, 1);
                            // Prefer scalable/larger icons when distances tie, like GTK.
                            if best.as_ref().map_or(true, |(bd, _)| dist < *bd) {
                                best = Some((dist, p));
                            }
                        }
                    }
                }
            }
            if let Some((_, p)) = best {
                return Some(p);
            }
        }
        for base in icon_base_dirs() {
            for ext in EXTS {
                let p = if base.ends_with("pixmaps") { base.join(format!("{name}.{ext}")) } else { base.join(format!("{name}.{ext}")) };
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        None
    }

    fn desktop_entries(&mut self) -> &[DesktopEntry] {
        if self.desktop_index.is_none() {
            let mut list: Vec<DesktopEntry> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for d in data_dirs() {
                let apps = d.join("applications");
                let mut stack = vec![apps.clone()];
                while let Some(dir) = stack.pop() {
                    let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                    for e in rd.flatten() {
                        let p = e.path();
                        if p.is_dir() {
                            stack.push(p);
                            continue;
                        }
                        if p.extension().and_then(|e| e.to_str()) != Some("desktop") {
                            continue;
                        }
                        let rel = p.strip_prefix(&apps).unwrap_or(&p).to_string_lossy().replace('/', "-");
                        if !seen.insert(rel.clone()) {
                            continue;
                        }
                        if let Some(entry) = parse_desktop(&p, rel) {
                            list.push(entry);
                        }
                    }
                }
            }
            self.desktop_index = Some(list);
        }
        self.desktop_index.as_deref().unwrap()
    }

    /// Resolves the icon file for a Wayland app_id, mirroring the old module's lookup order.
    pub fn resolve_app(&mut self, app_id: &str, size: u32) -> Option<PathBuf> {
        if let Some(r) = self.desktop_cache.get(app_id) {
            return r.clone();
        }
        let mut found: Option<PathBuf> = None;
        'outer: for d in data_dirs() {
            let candidates = [
                format!("applications/{app_id}"),
                format!("applications/{app_id}.desktop"),
                format!("applications/kde/{app_id}"),
                format!("applications/kde/{app_id}.desktop"),
                format!("applications/org.kde.{app_id}"),
                format!("applications/org.kde.{app_id}.desktop"),
            ];
            for c in candidates {
                let p = d.join(c);
                if p.is_file() {
                    if let Some(e) = parse_desktop(&p, String::new()) {
                        if let Some(icon) = e.icon.as_deref() {
                            if let Some(path) = self.lookup(icon, 512) {
                                found = Some(path);
                                break 'outer;
                            }
                        }
                    }
                }
            }
        }
        if found.is_none() {
            let ids = self.search(app_id);
            for id in ids {
                let icon = self.desktop_entries().iter().find(|e| e.id == id).and_then(|e| e.icon.clone());
                if let Some(icon) = icon {
                    if let Some(path) = self.lookup(&icon, 512) {
                        found = Some(path);
                        break;
                    }
                }
            }
        }
        if found.is_none() {
            found = self.lookup(app_id, 512);
        }
        let _ = size;
        self.desktop_cache.insert(app_id.to_string(), found.clone());
        found
    }

    /// Approximation of g_desktop_app_info_search: token prefix matching on id, name,
    /// generic name, keywords, exec and StartupWMClass.
    pub fn search(&mut self, query: &str) -> Vec<String> {
        let tokens: Vec<String> = query.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).map(str::to_string).collect();
        if tokens.is_empty() {
            return Vec::new();
        }
        let mut scored: Vec<(u32, String)> = Vec::new();
        for e in self.desktop_entries() {
            if e.no_display {
                continue;
            }
            let exec_base = e
                .exec
                .as_deref()
                .and_then(|x| x.split_whitespace().next())
                .map(|x| x.rsplit('/').next().unwrap_or(x).to_lowercase())
                .unwrap_or_default();
            let fields: [(&str, u32); 6] = [
                (&exec_base, 1),
                (&e.name, 2),
                (&e.keywords, 3),
                (&e.generic, 4),
                (e.wm_class.as_deref().unwrap_or(""), 5),
                (&e.id, 6),
            ];
            let mut best_total = 0;
            let mut ok = true;
            for t in &tokens {
                let mut best = None;
                for (f, rank) in fields.iter() {
                    let lf = f.to_lowercase();
                    if lf.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(t.as_str())) {
                        best = Some(best.map_or(*rank, |b: u32| b.min(*rank)));
                    }
                }
                match best {
                    Some(b) => best_total += b,
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                scored.push((best_total, e.id.clone()));
            }
        }
        scored.sort();
        scored.into_iter().map(|(_, id)| id).collect()
    }

    /// Loads (and caches) an icon file rasterized to `px` device pixels.
    pub fn load(&mut self, path: &Path, px: u32) -> Option<Rc<Pixmap>> {
        let key = (path.to_path_buf(), px);
        if let Some(r) = self.pixmaps.get(&key) {
            return r.clone();
        }
        let r = load_image(path, px).map(Rc::new);
        self.pixmaps.insert(key, r.clone());
        r
    }
}

fn parse_desktop(path: &Path, id: String) -> Option<DesktopEntry> {
    let src = std::fs::read_to_string(path).ok()?;
    let entries = parse_ini(&src);
    let get = |key: &str| entries.iter().find(|(s, k, _)| s == "Desktop Entry" && k == key).map(|(_, _, v)| v.clone());
    if get("Type").as_deref().is_some_and(|t| t != "Application") {
        return None;
    }
    Some(DesktopEntry {
        id,
        path: path.to_path_buf(),
        name: get("Name").unwrap_or_default(),
        icon: get("Icon"),
        exec: get("Exec"),
        wm_class: get("StartupWMClass"),
        keywords: get("Keywords").unwrap_or_default(),
        generic: get("GenericName").unwrap_or_default(),
        no_display: get("NoDisplay").as_deref() == Some("true") || get("Hidden").as_deref() == Some("true"),
    })
}

/// Rasterizes a PNG or SVG to a square-fitting pixmap no larger than `px`, preserving aspect.
pub fn load_image(path: &Path, px: u32) -> Option<Pixmap> {
    let px = px.max(1);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext == "svg" || ext == "svgz" {
        let data = std::fs::read(path).ok()?;
        let opt = resvg::usvg::Options { resources_dir: path.parent().map(Path::to_path_buf), ..Default::default() };
        let tree = resvg::usvg::Tree::from_data(&data, &opt).ok()?;
        let size = tree.size();
        let k = (px as f32 / size.width()).min(px as f32 / size.height());
        let w = (size.width() * k).round().max(1.0) as u32;
        let h = (size.height() * k).round().max(1.0) as u32;
        let mut pm = Pixmap::new(w, h)?;
        resvg::render(&tree, tiny_skia::Transform::from_scale(k, k), &mut pm.as_mut());
        return Some(pm);
    }
    let src = Pixmap::load_png(path).ok()?;
    if src.width() == px && src.height() == px {
        return Some(src);
    }
    let k = (px as f32 / src.width() as f32).min(px as f32 / src.height() as f32);
    let w = (src.width() as f32 * k).round().max(1.0) as u32;
    let h = (src.height() as f32 * k).round().max(1.0) as u32;
    Some(downscale(&src, w, h))
}

/// Area-averaging resize (good for downscaling; bilinear-ish for upscaling).
fn downscale(src: &Pixmap, w: u32, h: u32) -> Pixmap {
    let mut out = Pixmap::new(w, h).unwrap();
    if w >= src.width() || h >= src.height() {
        let paint = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
        out.draw_pixmap(
            0,
            0,
            src.as_ref(),
            &paint,
            tiny_skia::Transform::from_scale(w as f32 / src.width() as f32, h as f32 / src.height() as f32),
            None,
        );
        return out;
    }
    let sw = src.width() as f32;
    let sh = src.height() as f32;
    let fx = sw / w as f32;
    let fy = sh / h as f32;
    let sd = src.data();
    let od = out.data_mut();
    for oy in 0..h {
        let y0 = oy as f32 * fy;
        let y1 = y0 + fy;
        for ox in 0..w {
            let x0 = ox as f32 * fx;
            let x1 = x0 + fx;
            let mut acc = [0f32; 4];
            let mut total = 0f32;
            let mut sy = y0.floor() as u32;
            while (sy as f32) < y1 && sy < src.height() {
                let wy = ((sy + 1) as f32).min(y1) - (sy as f32).max(y0);
                let mut sx = x0.floor() as u32;
                while (sx as f32) < x1 && sx < src.width() {
                    let wx = ((sx + 1) as f32).min(x1) - (sx as f32).max(x0);
                    let wgt = wx * wy;
                    let i = ((sy * src.width() + sx) * 4) as usize;
                    for c in 0..4 {
                        acc[c] += sd[i + c] as f32 * wgt;
                    }
                    total += wgt;
                    sx += 1;
                }
                sy += 1;
            }
            let o = ((oy * w + ox) * 4) as usize;
            for c in 0..4 {
                od[o + c] = (acc[c] / total.max(1e-6)).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

thread_local! {
    pub static ICONS: RefCell<Option<IconThemes>> = const { RefCell::new(None) };
}

pub fn with_icons<R>(f: impl FnOnce(&mut IconThemes) -> R) -> R {
    ICONS.with(|i| {
        let mut b = i.borrow_mut();
        if b.is_none() {
            *b = Some(IconThemes::new(None));
        }
        f(b.as_mut().unwrap())
    })
}
