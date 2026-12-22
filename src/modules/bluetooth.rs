use serde_json::Value;

use super::base::{single_line, LabelBase};
use super::{Cx, Module, Msg, PEv};
use crate::format::{format, get_icon, Arg};
use crate::markup::escape;
use crate::services::bluez::{Controller, Device};
use crate::ui::{NodeId, Ui};

pub struct Bluetooth {
    id: u64,
    base: LabelBase,
    state: String,
}

impl Bluetooth {
    pub fn new(name: &str, cfg: Value) -> Bluetooth {
        let base = LabelBase::new(name, "bluetooth", cfg, " {status}");
        Bluetooth { id: super::next_id(), base, state: String::new() }
    }

    fn update(&mut self, ui: &mut Ui, cx: &mut Cx) {
        let bt = &cx.shared.bt;
        let alias_cfg = self.base.cfg_str("controller-alias");
        let name_cfg = self.base.cfg_str("controller");
        let controller: Option<Controller> = bt
            .controllers
            .iter()
            .find(|c| {
                let name = c.path.rsplit('/').next().unwrap_or_default();
                alias_cfg.as_ref().is_none_or(|a| *a == c.alias) && name_cfg.as_ref().is_none_or(|n| *n == name || *n == c.alias)
            })
            .cloned();
        let connected: Vec<Device> = match &controller {
            Some(c) => bt.devices.iter().filter(|d| d.connected && d.adapter == c.path).cloned().collect(),
            None => Vec::new(),
        };
        let prefs: Vec<String> = self
            .base
            .cfg
            .get("format-device-preference")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let focused = prefs
            .iter()
            .find_map(|p| connected.iter().find(|d| d.alias == *p))
            .or_else(|| connected.last())
            .cloned()
            .unwrap_or_default();
        let mut state = match &controller {
            Some(c) if !c.powered => "off",
            Some(_) if !connected.is_empty() => "connected",
            Some(_) => "on",
            None => "no-controller",
        }
        .to_string();
        if bt.bt_rfkill {
            state = "disabled".into();
        }
        let battery_available = state == "connected" && focused.battery.is_some();
        let icons = self.base.cfg.get("format-icons");
        let rf = if bt.bt_rfkill { "disabled" } else { "enabled" };
        let icon = get_icon(icons, 0, &[state.as_str(), rf], 100);
        let mut icon_label = icon.clone();
        let mut icon_tooltip = icon.clone();
        if !self.base.alt {
            self.base.format = if let Some(f) = self.base.cfg_str("format-connected-battery").filter(|_| battery_available) {
                icon_label = get_icon(icons, focused.battery.unwrap_or(0) as u16, &[], 100);
                f
            } else if let Some(f) = self.base.cfg_str(&format!("format-{state}")) {
                f
            } else if state == "no-controller" {
                String::new()
            } else if let Some(f) = self.base.cfg_str("format") {
                f
            } else {
                " {status}".into()
            };
        }
        let tooltip_format = if let Some(f) = self.base.cfg_str("tooltip-format-connected-battery").filter(|_| battery_available) {
            icon_tooltip = get_icon(icons, focused.battery.unwrap_or(0) as u16, &[], 100);
            f
        } else if let Some(f) = self.base.cfg_str(&format!("tooltip-format-{state}")) {
            f
        } else {
            self.base.cfg_str("tooltip-format").unwrap_or_default()
        };
        let set = |ui: &mut Ui, c: &str, on: bool| ui.set_class(self.base.label, c, on);
        set(ui, "discoverable", controller.as_ref().is_some_and(|c| c.discoverable));
        set(ui, "discovering", controller.as_ref().is_some_and(|c| c.discovering));
        set(ui, "pairable", controller.as_ref().is_some_and(|c| c.pairable));
        if !self.state.is_empty() {
            set(ui, &self.state.clone(), false);
        }
        set(ui, &state, true);
        self.state = state.clone();
        let controller_alias = controller.as_ref().map(|c| escape(&single_line(&c.alias))).unwrap_or_default();
        let caddr = controller.as_ref().map(|c| c.address.clone()).unwrap_or_default();
        let caddr_type = controller.as_ref().map(|c| c.address_type.clone()).unwrap_or_default();
        let controller_args = || -> Vec<(&'static str, Arg)> {
            vec![
                ("status", Arg::from(state.as_str())),
                ("num_connections", Arg::from(connected.len())),
                ("controller_address", Arg::from(caddr.as_str())),
                ("controller_address_type", Arg::from(caddr_type.as_str())),
                ("controller_alias", Arg::from(controller_alias.as_str())),
            ]
        };
        if self.base.format.is_empty() {
            self.base.set_visible(ui, false);
        } else {
            self.base.set_visible(ui, true);
            let mut named = controller_args();
            named.extend(device_args(&focused, &icon_label));
            let s = format(&self.base.format, named.first().map(|n| &n.1), &named);
            self.base.set_markup(ui, &s);
        }
        if self.base.tooltip_enabled {
            let en = self.base.cfg_str("tooltip-format-enumerate-connected");
            let enb = self.base.cfg_str("tooltip-format-enumerate-connected-battery");
            let mut lines = Vec::new();
            for dev in &connected {
                let (f, ic) = match (&enb, &en) {
                    (Some(f), _) if dev.battery.is_some() => (f, get_icon(icons, dev.battery.unwrap_or(0) as u16, &[], 100)),
                    (_, Some(f)) => (f, String::new()),
                    _ => continue,
                };
                let mut named = device_args(dev, &ic);
                named.extend(controller_args());
                lines.push(format(f, named.first().map(|n| &n.1), &named));
            }
            let mut named = controller_args();
            named.extend(device_args(&focused, &icon_tooltip));
            named.push(("device_enumerate", Arg::from(lines.join("\n"))));
            let t = format(&tooltip_format, named.first().map(|n| &n.1), &named);
            self.base.set_tooltip(ui, Some(t));
        }
    }
}

fn device_args(dev: &Device, icon: &str) -> Vec<(&'static str, Arg)> {
    vec![
        ("device_address", Arg::from(dev.address.as_str())),
        ("device_address_type", Arg::from(dev.address_type.as_str())),
        ("device_alias", Arg::from(escape(&single_line(&dev.alias)))),
        ("icon", Arg::from(icon)),
        ("device_battery_percentage", Arg::Int(dev.battery.unwrap_or(0) as i64)),
        ("device_battery_percentage_peripheral", Arg::Int(0)),
    ]
}

impl Module for Bluetooth {
    fn id(&self) -> u64 {
        self.id
    }

    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx) {
        self.base.build(ui, parent, cx.module as u32 + 1);
        self.update(ui, cx);
    }

    fn broadcast(&mut self, ui: &mut Ui, msg: &Msg, cx: &mut Cx) {
        if matches!(msg, Msg::Bluetooth(_)) {
            self.update(ui, cx);
        }
    }

    fn pointer(&mut self, ui: &mut Ui, _hit: Option<NodeId>, ev: &PEv, cx: &mut Cx) {
        if self.base.handle_pointer(ui, ev, cx).is_some() {
            self.update(ui, cx);
        }
    }
}
