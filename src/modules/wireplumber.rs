use std::time::{Duration, Instant};

use serde_json::Value;

use super::base::{single_line, LabelBase, ScrollDir, UserEvent};
use super::{Cx, Module, Msg, PEv};
use crate::format::{format, get_icon, Arg};
use crate::markup::escape;
use crate::ui::{NodeId, Ui};

/// Port names waybar's pulseaudio module matches in the sink's port and form factor.
const PORTS: &[&str] = &["headphone", "speaker", "hdmi", "headset", "hands-free", "portable", "car", "hifi", "phone"];

pub struct Wireplumber {
    id: u64,
    base: LabelBase,
    is_source: bool,
    /// The last volume requested by scrolling, until the server reports it.
    target: Option<(f64, Instant)>,
}

impl Wireplumber {
    pub fn new(name: &str, cfg: Value) -> Wireplumber {
        let is_source = cfg.get("node-type").and_then(Value::as_str) == Some("Audio/Source");
        let base = LabelBase::new(name, "wireplumber", cfg, "{volume}%");
        Wireplumber { id: super::next_id(), base, is_source, target: None }
    }

    fn update(&mut self, ui: &mut Ui, cx: &mut Cx) {
        let p = &cx.shared.pulse;
        let (primary, secondary) = if self.is_source { (p.source.clone(), p.sink.clone()) } else { (p.sink.clone(), p.source.clone()) };
        let Some(node) = primary else {
            self.base.set_visible(ui, false);
            return;
        };
        self.base.set_visible(ui, true);
        let mut format_name = String::from("format");
        let bt = node.name.contains("bluez") || node.name.contains("a2dp-sink");
        if bt {
            format_name.push_str("-bluetooth");
        }
        ui.set_class(self.base.label, "bluetooth", bt);
        let label = self.base.label;
        if node.muted {
            if format_name != "format" && self.base.cfg_str(&format!("{format_name}-muted")).is_none() {
                format_name = "format".into();
            }
            format_name.push_str("-muted");
        }
        ui.set_class(label, "muted", node.muted);
        if self.is_source {
            ui.set_class(label, "source-muted", node.muted);
        } else {
            ui.set_class(label, "sink-muted", node.muted);
            ui.set_class(label, "source-muted", secondary.as_ref().is_some_and(|s| s.muted));
        }
        let vol = (node.volume * 100.0).round() as i64;
        let (source_vol, source_muted, source_desc) = if self.is_source {
            (vol, node.muted, node.description.clone())
        } else {
            secondary.as_ref().map(|s| ((s.volume * 100.0).round() as i64, s.muted, s.description.clone())).unwrap_or((0, false, String::new()))
        };
        let state = self.base.get_state(ui, vol.clamp(0, 255) as u8, false);
        let fmt = if self.base.alt {
            self.base.format.clone()
        } else {
            Some(state.as_str())
                .filter(|s| !s.is_empty())
                .and_then(|s| self.base.cfg_str(&format!("{format_name}-{s}")))
                .or_else(|| self.base.cfg_str(&format_name))
                .unwrap_or_else(|| self.base.format.clone())
        };
        let fs = if source_muted { self.base.cfg_str("format-source-muted") } else { self.base.cfg_str("format-source") }.unwrap_or_else(|| "{volume}%".into());
        let formatted_source = format(&fs, Some(&Arg::Int(source_vol)), &[("volume", Arg::Int(source_vol))]);
        let node_name = escape(&single_line(&node.description));
        let mut alts: Vec<String> = Vec::new();
        if node.muted {
            alts.push(format!("{}-muted", node.name));
        }
        alts.push(node.name.clone());
        if let Some(s) = &secondary {
            alts.push(s.name.clone());
        }
        if !self.is_source
            && let Some(port) = PORTS.iter().find(|port| p.sink_port.contains(**port))
        {
            if node.muted {
                alts.push(format!("{port}-muted"));
            }
            alts.push(port.to_string());
        }
        let alt_refs: Vec<&str> = alts.iter().map(String::as_str).collect();
        let icon = get_icon(self.base.cfg.get("format-icons"), vol.clamp(0, u16::MAX as i64) as u16, &alt_refs, 100);
        let linear = node.volume.powi(3);
        let named: Vec<(&str, Arg)> = vec![
            ("node_name", Arg::from(node_name.as_str())),
            ("volume", Arg::Int(vol)),
            ("icon", Arg::from(icon.as_str())),
            ("format_source", Arg::from(formatted_source.as_str())),
            ("source_volume", Arg::Int(source_vol)),
            ("source_desc", Arg::from(escape(&single_line(&source_desc)))),
            ("volume_linear", Arg::Float(linear)),
            ("volume_cubic", Arg::Float(node.volume)),
            ("volume_db", Arg::Float(20.0 * linear.log10())),
        ];
        let text = format(&fmt, named.first().map(|n| &n.1), &named);
        self.base.set_markup(ui, &text);
        if self.base.tooltip_enabled {
            let t = match self.base.cfg_str("tooltip-format") {
                Some(tf) if !tf.is_empty() => format(&tf, named.first().map(|n| &n.1), &named),
                _ => node_name.clone(),
            };
            self.base.set_tooltip(ui, Some(t));
        }
    }

    fn scroll_volume(&mut self, dir: ScrollDir, cx: &Cx) {
        let p = &cx.shared.pulse;
        let node = if self.is_source { p.source.as_ref() } else { p.sink.as_ref() };
        let Some(node) = node else { return };
        let step = self.base.cfg.get("scroll-step").and_then(Value::as_f64).unwrap_or(1.0);
        let max = self.base.cfg.get("max-volume").and_then(Value::as_f64).unwrap_or(100.0);
        // Fast scrolling outpaces the server's updates, so continue from the last request.
        let cur = match self.target {
            Some((t, at)) if at.elapsed() < Duration::from_millis(500) => t,
            _ => node.volume * 100.0,
        };
        let new = match dir {
            ScrollDir::Up if cur >= max => return,
            ScrollDir::Up => (cur + step).min(max),
            ScrollDir::Down => (cur - step).max(0.0),
            _ => return,
        };
        self.target = Some((new, Instant::now()));
        let target = if self.is_source { "@DEFAULT_SOURCE@" } else { "@DEFAULT_SINK@" };
        let kind = if self.is_source { "source" } else { "sink" };
        crate::exec::spawn(&format!("pactl set-{kind}-volume {target} {:.2}%", new));
    }
}

impl Module for Wireplumber {
    fn id(&self) -> u64 {
        self.id
    }

    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx) {
        self.base.build(ui, parent, cx.module as u32 + 1);
        self.update(ui, cx);
    }

    fn broadcast(&mut self, ui: &mut Ui, msg: &Msg, cx: &mut Cx) {
        if matches!(msg, Msg::Pulse(_)) {
            self.update(ui, cx);
        }
    }

    fn pointer(&mut self, ui: &mut Ui, _hit: Option<NodeId>, ev: &PEv, cx: &mut Cx) {
        if let PEv::Scroll { dx, dy, .. } = ev
            && !self.base.has_scroll_events()
        {
            if let Some(dir) = self.base.scroll_dir(*dx, *dy) {
                self.scroll_volume(dir, cx);
            }
            return;
        }
        if let Some(UserEvent::Click | UserEvent::Scroll) = self.base.handle_pointer(ui, ev, cx) {
            self.update(ui, cx);
        }
    }
}
