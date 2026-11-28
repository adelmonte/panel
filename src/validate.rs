use serde_json::{Map, Value};

const BAR_KEYS: &[&str] = &[
    "layer",
    "position",
    "height",
    "spacing",
    "margin",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "exclusive",
    "output",
    "name",
    "namespace",
    "reload_style_on_change",
    "modules-left",
    "modules-center",
    "modules-right",
];

/// waybar bar settings that panel doesn't implement.
const WAYBAR_BAR_KEYS: &[&str] = &[
    "width",
    "fixed-center",
    "passthrough",
    "gtk-layer-shell",
    "ipc",
    "mode",
    "start_hidden",
    "modifier-reset",
    "include",
    "id",
];

const MODULE_KINDS: &[&str] = &[
    "clock",
    "battery",
    "weather",
    "mpris",
    "notifications",
    "launcher",
    "bluetooth",
    "network",
    "wireplumber",
    "pulseaudio",
    "niri/workspaces",
    "niri/window-buttons",
    "cffi/niri_workspaces",
    "cffi/niri_window_buttons",
];

const LABEL_KEYS: &[&str] = &[
    "format",
    "tooltip",
    "states",
    "cursor",
    "smooth-scrolling-threshold",
    "reverse-scrolling",
    "on-click",
    "on-click-middle",
    "on-click-right",
    "on-click-backward",
    "on-click-forward",
    "on-click-copy",
    "on-click-release",
    "on-click-middle-release",
    "on-click-right-release",
    "on-click-backward-release",
    "on-click-forward-release",
    "on-double-click",
    "on-triple-click",
    "on-scroll-up",
    "on-scroll-down",
    "on-scroll-left",
    "on-scroll-right",
];

const WORKSPACES_KEYS: &[&str] = &[
    "format",
    "format-icons",
    "show_empty_workspace",
    "icon_size",
    "all_outputs",
    "disable_click",
    "current_only",
    "drag_hover_focus",
    "drag_hover_focus_delay",
    "cursor",
    "ignore_rules",
    "module_path",
];

fn module_keys(kind: &str) -> &'static [&'static str] {
    match kind {
        "clock" => &["interval", "timezone", "active-app-id"],
        "battery" => &["bat", "adapter", "interval", "signal"],
        "weather" => &["api-key", "api-key-file", "location", "location-name", "units", "interval", "signal"],
        "mpris" => &["player", "max-length", "focus-app-id"],
        "launcher" => &["state-file", "active-when"],
        "bluetooth" => &["controller", "controller-alias"],
        "network" => &["interface", "interval", "rfkill"],
        "wireplumber" | "pulseaudio" => &["node-type", "scroll-step", "max-volume"],
        k if k.starts_with("custom/") => &[
            "exec",
            "exec-if",
            "exec-on-event",
            "interval",
            "restart-interval",
            "signal",
            "return-type",
            "escape",
            "hide-empty-text",
        ],
        _ => &[],
    }
}

fn is_known_kind(kind: &str) -> bool {
    kind.starts_with("custom/") || MODULE_KINDS.contains(&kind)
}

fn kind_of(name: &str) -> &str {
    name.split_once('#').map_or(name, |(k, _)| k)
}

/// Edit distance counting a swap of adjacent letters as one edit.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

fn suggest<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> String {
    let limit = (word.chars().count() / 3).clamp(1, 3);
    candidates
        .into_iter()
        .map(|c| (distance(word, c), c))
        .filter(|(d, _)| *d <= limit)
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| format!(" (did you mean \"{c}\"?)"))
        .unwrap_or_default()
}

/// Mistakes in a parsed config: unknown modules, misspelled settings and the like.
pub fn check(config: &Value) -> Vec<String> {
    let mut out = Vec::new();
    match config {
        Value::Object(bar) => check_bar(bar, "", &mut out),
        Value::Array(bars) => {
            for (i, bar) in bars.iter().enumerate() {
                let prefix = if bars.len() > 1 { format!("bar {}: ", i + 1) } else { String::new() };
                match bar {
                    Value::Object(bar) => check_bar(bar, &prefix, &mut out),
                    _ => out.push(format!("{prefix}each bar must be an object {{ … }}")),
                }
            }
        }
        _ => out.push("the config must be an object { … } or a list of them".into()),
    }
    out
}

fn check_bar(bar: &Map<String, Value>, prefix: &str, out: &mut Vec<String>) {
    for list in ["modules-left", "modules-center", "modules-right"] {
        match bar.get(list) {
            None => {}
            Some(Value::Array(names)) => {
                for n in names {
                    match n.as_str() {
                        Some(name) => {
                            let kind = kind_of(name);
                            if !is_known_kind(kind) {
                                out.push(format!("{prefix}{list}: unknown module \"{name}\"{}", suggest(kind, MODULE_KINDS.iter().copied())));
                            }
                        }
                        None => out.push(format!("{prefix}{list}: module names must be strings, found {n}")),
                    }
                }
            }
            Some(_) => out.push(format!("{prefix}\"{list}\" must be a list of module names")),
        }
    }
    match bar.get("position").and_then(Value::as_str) {
        None | Some("top" | "bottom") => {}
        Some(p @ ("left" | "right")) => out.push(format!("{prefix}\"position\": \"{p}\" isn't supported, only top and bottom; using top")),
        Some(p) => out.push(format!("{prefix}\"position\": \"{p}\" should be \"top\" or \"bottom\"")),
    }
    for (key, value) in bar {
        if BAR_KEYS.contains(&key.as_str()) {
            continue;
        }
        if WAYBAR_BAR_KEYS.contains(&key.as_str()) {
            out.push(format!("{prefix}\"{key}\" is a waybar setting that panel doesn't support; it is ignored"));
            continue;
        }
        let kind = kind_of(key);
        if is_known_kind(kind) {
            match value {
                Value::Object(cfg) => check_module(key, kind, cfg, value, prefix, out),
                _ => out.push(format!("{prefix}settings for \"{key}\" must be an object {{ … }}")),
            }
        } else if value.is_object() {
            out.push(format!("{prefix}settings for unknown module \"{key}\"{}", suggest(kind, MODULE_KINDS.iter().copied())));
        } else {
            out.push(format!("{prefix}unknown setting \"{key}\"{}", suggest(key, BAR_KEYS.iter().copied())));
        }
    }
}

fn check_module(name: &str, kind: &str, cfg: &Map<String, Value>, value: &Value, prefix: &str, out: &mut Vec<String>) {
    let allowed: Vec<&str> = match kind {
        "niri/window-buttons" | "cffi/niri_window_buttons" => {
            for p in crate::modules::window_buttons::config_problems(value) {
                out.push(format!("{prefix}{name}: {p}"));
            }
            return;
        }
        "niri/workspaces" | "cffi/niri_workspaces" => WORKSPACES_KEYS.to_vec(),
        _ => LABEL_KEYS.iter().chain(module_keys(kind)).copied().collect(),
    };
    let label = !matches!(kind, "niri/workspaces" | "cffi/niri_workspaces");
    for key in cfg.keys() {
        let k = key.as_str();
        if allowed.contains(&k) || (label && (k.starts_with("format-") || k.starts_with("tooltip-format-") || k == "tooltip-format")) {
            continue;
        }
        let mut candidates = allowed.clone();
        if label {
            candidates.extend(["format", "format-alt", "format-icons", "tooltip-format"]);
        }
        out.push(format!("{prefix}{name}: unknown setting \"{k}\"{}", suggest(k, candidates)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_mistakes() {
        let cfg: Value = serde_json::from_str(
            r#"{
                "modules-right": ["clokc", "clock", "custom/x"],
                "posiiton": "top",
                "position": "left",
                "clock": { "intervall": 5, "formatt": "", "format-alt": "{}", "on-click": "x" },
                "custom/x": { "exec": "date", "tooltip-format-foo": "" },
                "batery": {}
            }"#,
        )
        .unwrap();
        let p = check(&cfg);
        assert_eq!(p.len(), 6, "{p:#?}");
        assert!(p[0].contains("\"clokc\"") && p[0].contains("did you mean \"clock\""));
        assert!(p.iter().any(|m| m.contains("\"posiiton\"") && m.contains("\"position\"")));
        assert!(p.iter().any(|m| m.contains("\"intervall\"") && m.contains("\"interval\"")));
        assert!(p.iter().any(|m| m.contains("\"batery\"") && m.contains("\"battery\"")));
    }

    #[test]
    fn default_config_is_clean() {
        let cfg = crate::config::parse_jsonc(crate::config::DEFAULT_CONFIG).unwrap();
        assert_eq!(check(&cfg), Vec::<String>::new());
    }
}
