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

    fn cfg_str(&self, k: &str) -> Option<String> {
        self.base.cfg.get(k).and_then(Value::as_str).map(str::to_string)
    }

    fn update(&mut self, ui: &mut Ui, cx: &mut Cx) {
        let bt = &cx.shared.bt;
        let alias_cfg = self.cfg_str("controller-alias");
        let name_cfg = self.cfg_str("controller");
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
            self.base.format = if battery_available && self.cfg_str("format-connected-battery").is_some() {
                icon_label = get_icon(icons, focused.battery.unwrap_or(0) as u16, &[], 100);
                self.cfg_str("format-connected-battery").unwrap()
            } else if let Some(f) = self.cfg_str(&format!("format-{state}")) {
                f
            } else if let Some(f) = self.cfg_str("format") {
                f
            } else {
                " {status}".into()
            };
        }
        let tooltip_format = if battery_available && self.cfg_str("tooltip-format-connected-battery").is_some() {
            icon_tooltip = get_icon(icons, focused.battery.unwrap_or(0) as u16, &[], 100);
            self.cfg_str("tooltip-format-connected-battery").unwrap()
        } else if let Some(f) = self.cfg_str(&format!("tooltip-format-{state}")) {
            f
        } else {
            self.cfg_str("tooltip-format").unwrap_or_default()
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
        let device_alias = escape(&single_line(&focused.alias));
        let common = |icon: &str, extra: Option<&str>| -> Vec<(&'static str, Arg)> {
            let mut v: Vec<(&'static str, Arg)> = vec![
                ("status", Arg::from(state.as_str())),
                ("num_connections", Arg::from(connected.len())),
                ("controller_address", Arg::from(caddr.as_str())),
                ("controller_address_type", Arg::from(caddr_type.as_str())),
                ("controller_alias", Arg::from(controller_alias.as_str())),
                ("device_address", Arg::from(focused.address.as_str())),
                ("device_address_type", Arg::from(focused.address_type.as_str())),
                ("device_alias", Arg::from(device_alias.as_str())),
                ("icon", Arg::from(icon)),
                ("device_battery_percentage", Arg::Int(focused.battery.unwrap_or(0) as i64)),
                ("device_battery_percentage_peripheral", Arg::Int(0)),
            ];
            if let Some(e) = extra {
                v.push(("device_enumerate", Arg::from(e)));
            }
            v
        };
        if self.base.format.is_empty() {
            self.base.set_visible(ui, false);
        } else {
            self.base.set_visible(ui, true);
            let named = common(&icon_label, None);
            let s = format(&self.base.format, named.first().map(|n| &n.1), &named);
            self.base.set_markup(ui, &s);
        }
        if self.base.tooltip_enabled {
            let en = self.cfg_str("tooltip-format-enumerate-connected");
            let enb = self.cfg_str("tooltip-format-enumerate-connected-battery");
            let mut enumerate = String::new();
            if en.is_some() || enb.is_some() {
                for dev in &connected {
                    if enb.is_some() && dev.battery.is_some() || en.is_some() {
                        enumerate.push('\n');
                        let (f, ic) = if enb.is_some() && dev.battery.is_some() {
                            (enb.clone().unwrap(), get_icon(icons, dev.battery.unwrap_or(0) as u16, &[], 100))
                        } else {
                            (en.clone().unwrap(), String::new())
                        };
                        let alias = escape(&single_line(&dev.alias));
                        let named: Vec<(&str, Arg)> = vec![
                            ("device_address", Arg::from(dev.address.as_str())),
                            ("device_address_type", Arg::from(dev.address_type.as_str())),
                            ("device_alias", Arg::from(alias.as_str())),
                            ("icon", Arg::from(ic.as_str())),
                            ("device_battery_percentage", Arg::Int(dev.battery.unwrap_or(0) as i64)),
                            ("device_battery_percentage_peripheral", Arg::Int(0)),
                            ("status", Arg::from(state.as_str())),
                            ("num_connections", Arg::from(connected.len())),
                            ("controller_address", Arg::from(caddr.as_str())),
                            ("controller_address_type", Arg::from(caddr_type.as_str())),
                            ("controller_alias", Arg::from(controller_alias.as_str())),
                        ];
                        enumerate.push_str(&format(&f, named.first().map(|n| &n.1), &named));
                    }
                }
                if !enumerate.is_empty() {
                    enumerate.remove(0);
                }
            }
            let named = common(&icon_tooltip, Some(&enumerate));
            let t = format(&tooltip_format, named.first().map(|n| &n.1), &named);
            self.base.set_tooltip(ui, Some(t));
        }
    }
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
