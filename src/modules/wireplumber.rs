use serde_json::Value;

use super::base::{single_line, LabelBase, ScrollDir, UserEvent};
use super::{Cx, Module, Msg, PEv};
use crate::format::{format, get_icon, Arg};
use crate::markup::escape;
use crate::ui::{NodeId, Ui};

pub struct Wireplumber {
    id: u64,
    base: LabelBase,
    is_source: bool,
}

impl Wireplumber {
    pub fn new(name: &str, cfg: Value) -> Wireplumber {
        let is_source = cfg.get("node-type").and_then(Value::as_str) == Some("Audio/Source");
        let base = LabelBase::new(name, "wireplumber", cfg, "{volume}%");
        Wireplumber { id: super::next_id(), base, is_source }
    }

    fn cfg_str(&self, k: &str) -> Option<String> {
        self.base.cfg.get(k).and_then(Value::as_str).map(str::to_string)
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
            if format_name != "format" && self.cfg_str(&format!("{format_name}-muted")).is_none() {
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
        let mut fmt = self.base.format.clone();
        if !state.is_empty() && self.cfg_str(&format!("{format_name}-{state}")).is_some() {
            fmt = self.cfg_str(&format!("{format_name}-{state}")).unwrap();
        } else if let Some(f) = self.cfg_str(&format_name) {
            fmt = f;
        }
        let fs = if source_muted { self.cfg_str("format-source-muted") } else { self.cfg_str("format-source") }.unwrap_or_else(|| "{volume}%".into());
        let formatted_source = format(&fs, Some(&Arg::Int(source_vol)), &[("volume", Arg::Int(source_vol))]);
        let node_name = escape(&single_line(&node.description));
        let mut alts: Vec<String> = Vec::new();
        if node.muted {
            alts.push(format!("{}-muted", node.description));
        }
        alts.push(node.description.clone());
        alts.push(source_desc.clone());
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
            let t = match self.cfg_str("tooltip-format") {
                Some(tf) if !tf.is_empty() => format(&tf, named.first().map(|n| &n.1), &named),
                _ => node_name.clone(),
            };
            self.base.set_tooltip(ui, Some(t));
        }
    }

    fn scroll_volume(&self, dir: ScrollDir, cx: &Cx) {
        let p = &cx.shared.pulse;
        let node = if self.is_source { p.source.as_ref() } else { p.sink.as_ref() };
        let Some(node) = node else { return };
        let step = self.base.cfg.get("scroll-step").and_then(Value::as_f64).unwrap_or(1.0);
        let max = self.base.cfg.get("max-volume").and_then(Value::as_f64).unwrap_or(100.0);
        let cur = node.volume * 100.0;
        let new = match dir {
            ScrollDir::Up => cur + step,
            ScrollDir::Down => cur - step,
            _ => return,
        }
        .clamp(0.0, max);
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
        if let PEv::Scroll { dx, dy, .. } = ev {
            if !self.base.has_scroll_events() {
                if let Some(dir) = self.base.scroll_dir(*dx, *dy) {
                    self.scroll_volume(dir, cx);
                }
                return;
            }
        }
        if let Some(e) = self.base.handle_pointer(ui, ev, cx) {
            if !matches!(e, UserEvent::Release(_)) {
                self.update(ui, cx);
            }
        }
    }
}
