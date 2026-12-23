use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::base::LabelBase;
use super::{Cx, Module, Msg, PEv, Sender};
use crate::format::{format, get_icon, pow_format, Arg};
use crate::services::net::{self, NetState};
use crate::ui::{NodeId, Ui};

pub struct Network {
    id: u64,
    base: LabelBase,
    tx: Sender,
    alive: Arc<AtomicBool>,
    st: NetState,
    interval: Duration,
    state: String,
    last_sample: Instant,
    down_total: u64,
    up_total: u64,
    down_prev: u64,
    up_prev: u64,
    sample_secs: f64,
    ready: bool,
}

/// Whether the machine has a network adapter (not lo, a bridge or a tunnel).
fn has_adapter() -> bool {
    std::fs::read_dir("/sys/class/net").is_ok_and(|d| d.flatten().any(|e| e.path().join("device").exists()))
}

impl Network {
    pub fn new(name: &str, cfg: Value, tx: Sender) -> Network {
        let interval = cfg.get("interval").and_then(Value::as_f64).filter(|v| *v > 0.0).unwrap_or(60.0);
        let base = LabelBase::new(name, "network", cfg, "{ifname}");
        Network {
            id: super::next_id(),
            base,
            tx,
            alive: Arc::new(AtomicBool::new(true)),
            st: NetState { ifindex: -1, ..Default::default() },
            interval: Duration::from_secs_f64(interval.clamp(0.001, 1e9)),
            state: String::new(),
            last_sample: Instant::now(),
            down_total: 0,
            up_total: 0,
            down_prev: 0,
            up_prev: 0,
            sample_secs: 0.0,
            ready: false,
        }
    }

    fn network_state(&self, cx: &Cx) -> &'static str {
        let st = &self.st;
        if st.ifindex == -1 || !st.carrier {
            let display_rfkill = self.base.cfg.get("rfkill").and_then(Value::as_bool).unwrap_or(true);
            if cx.shared.bt.wlan_rfkill && display_rfkill && (st.ifname.is_empty() || st.wireless) {
                return "disabled";
            }
            return "disconnected";
        }
        if st.ipaddr.is_empty() && st.ipaddr6.is_empty() {
            return "linked";
        }
        if st.essid.is_empty() {
            return "ethernet";
        }
        "wifi"
    }

    fn update(&mut self, ui: &mut Ui, cx: &mut Cx) {
        let now = Instant::now();
        let mut elapsed = now.duration_since(self.last_sample).as_secs_f64();
        let (down, up);
        if elapsed >= self.interval.as_secs_f64() * 0.5 {
            if elapsed <= 0.0 {
                elapsed = self.interval.as_secs_f64();
            }
            self.last_sample = now;
            down = self.st.rx_bytes.saturating_sub(self.down_total);
            up = self.st.tx_bytes.saturating_sub(self.up_total);
            self.down_total = self.st.rx_bytes;
            self.up_total = self.st.tx_bytes;
            self.down_prev = down;
            self.up_prev = up;
            self.sample_secs = elapsed;
        } else {
            down = self.down_prev;
            up = self.up_prev;
            elapsed = self.sample_secs;
        }
        let elapsed = if elapsed > 0.0 { elapsed } else { 1.0 };
        let threshold_state = self.base.get_state(ui, self.st.signal_strength, false);
        let mut tooltip_format = String::new();
        if !self.base.alt {
            let state = self.network_state(cx).to_string();
            if !self.state.is_empty() && self.state != state {
                ui.remove_class(self.base.label, &self.state.clone());
            }
            let pick = |prefix: &str| -> Option<String> {
                if !threshold_state.is_empty()
                    && let Some(f) = self.base.cfg_str(&format!("{prefix}-{state}-{threshold_state}"))
                {
                    return Some(f);
                }
                self.base.cfg_str(&format!("{prefix}-{state}"))
            };
            let fmt = pick("format").or_else(|| self.base.cfg_str("format")).unwrap_or_else(|| "{ifname}".into());
            tooltip_format = pick("tooltip-format").unwrap_or_default();
            self.base.format = fmt;
            ui.add_class(self.base.label, &state);
            self.state = state;
        }
        let st = &self.st;
        let bits = |v: u64| pow_format((v as f64 * 8.0 / elapsed) as u64, "b/s", false);
        let per = |v: u64, unit: &str| pow_format((v as f64 / elapsed) as u64, unit, false);
        let icon = get_icon(self.base.cfg.get("format-icons"), st.signal_strength as u16, &[self.state.as_str()], 100);
        let app = match st.signal_dbm {
            d if d >= -50 => "Great Connectivity",
            d if d >= -60 => "Good Connectivity",
            d if d >= -67 => "Streaming",
            d if d >= -70 => "Web Surfing",
            d if d >= -80 => "Basic Connectivity",
            _ => "Poor Connectivity",
        };
        let named: Vec<(&str, Arg)> = vec![
            ("essid", Arg::from(st.essid.as_str())),
            ("bssid", Arg::from(st.bssid.as_str())),
            ("signaldBm", Arg::Int(st.signal_dbm as i64)),
            ("signalStrength", Arg::Int(st.signal_strength as i64)),
            ("signalStrengthApp", Arg::from(app)),
            ("ifname", Arg::from(st.ifname.as_str())),
            ("netmask", Arg::from(st.netmask.as_str())),
            ("netmask6", Arg::from(st.netmask6.as_str())),
            ("ipaddr", Arg::from(st.ipaddr.as_str())),
            ("gwaddr", Arg::from(st.gwaddr.as_str())),
            ("cidr", Arg::Int(st.cidr as i64)),
            ("cidr6", Arg::Int(st.cidr6 as i64)),
            ("frequency", Arg::from(format!("{:.1}", st.frequency))),
            ("icon", Arg::from(icon.as_str())),
            ("bandwidthDownBits", Arg::from(bits(down))),
            ("bandwidthUpBits", Arg::from(bits(up))),
            ("bandwidthTotalBits", Arg::from(bits(down.saturating_add(up)))),
            ("bandwidthDownOctets", Arg::from(per(down, "o/s"))),
            ("bandwidthUpOctets", Arg::from(per(up, "o/s"))),
            ("bandwidthTotalOctets", Arg::from(per(down.saturating_add(up), "o/s"))),
            ("bandwidthDownBytes", Arg::from(per(down, "B/s"))),
            ("bandwidthUpBytes", Arg::from(per(up, "B/s"))),
            ("bandwidthTotalBytes", Arg::from(per(down.saturating_add(up), "B/s"))),
            ("linkSpeed", Arg::from(pow_format(st.link_speed * 1_000_000, "b/s", false))),
        ];
        let text = format(&self.base.format, named.first().map(|n| &n.1), &named);
        self.base.set_markup(ui, &text);
        let absent = self.st.ifindex == -1 && self.st.ifname.is_empty() && !has_adapter();
        self.base.set_visible(ui, !text.is_empty() && !absent);
        if self.base.tooltip_enabled {
            if tooltip_format.is_empty() {
                tooltip_format = self.base.cfg_str("tooltip-format").unwrap_or_default();
            }
            let t = if tooltip_format.is_empty() { text } else { format(&tooltip_format, named.first().map(|n| &n.1), &named) };
            self.base.set_tooltip(ui, Some(t));
        }
    }
}

impl Module for Network {
    fn id(&self) -> u64 {
        self.id
    }

    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx) {
        self.base.build(ui, parent, cx.module as u32 + 1);
        self.base.set_visible(ui, false);
        let tx = self.tx.clone();
        let id = self.id;
        let alive = self.alive.clone();
        let iface = self.base.cfg_str("interface");
        let interval = self.interval;
        std::thread::Builder::new()
            .name("network".into())
            .spawn(move || {
                net::watch(iface, interval, |st| alive.load(Ordering::Relaxed) && tx.send(Msg::Module(id, Box::new(st))).is_ok());
            })
            .ok();
    }

    fn message(&mut self, ui: &mut Ui, msg: Box<dyn Any + Send>, cx: &mut Cx) {
        if let Ok(st) = msg.downcast::<NetState>() {
            if !self.ready || st.ifindex != self.st.ifindex || st.ifname != self.st.ifname {
                self.down_total = st.rx_bytes;
                self.up_total = st.tx_bytes;
                self.down_prev = 0;
                self.up_prev = 0;
            }
            self.ready = true;
            self.st = *st;
            self.update(ui, cx);
        }
    }

    fn broadcast(&mut self, ui: &mut Ui, msg: &Msg, cx: &mut Cx) {
        if self.ready && matches!(msg, Msg::Bluetooth(_)) {
            self.update(ui, cx);
        }
    }

    fn pointer(&mut self, ui: &mut Ui, _hit: Option<NodeId>, ev: &PEv, cx: &mut Cx) {
        if self.base.handle_pointer(ui, ev, cx).is_some() && self.ready {
            self.update(ui, cx);
        }
    }

    fn shutdown(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }
}
