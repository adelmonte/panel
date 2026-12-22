use std::any::Any;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;

use super::base::LabelBase;
use super::{Cx, Module, Msg, PEv, Sender};
use crate::format::{format, Arg};
use crate::markup::escape;
use crate::ui::{NodeId, Ui};

const PS: &str = "/sys/class/power_supply";

/// `battery`: capacity with a red→yellow→white colour gradient and a detailed tooltip
/// (model, cycles, power draw, time remaining, health, panel brightness, refresh rate).
/// Updates on kernel power-supply/backlight uevents and every `interval` seconds.
pub struct Battery {
    id: u64,
    base: LabelBase,
    tx: Sender,
    wake: Option<mpsc::Sender<()>>,
}

#[derive(Default, Clone)]
struct Snapshot {
    present: bool,
    capacity: i64,
    status: String,
    ac_online: bool,
    tooltip: String,
}

fn read(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

fn read_i64(p: &Path) -> Option<i64> {
    read(p)?.parse().ok()
}

/// Whether there's a battery in it: an empty bay stays listed, with 0% capacity.
fn has_cell(p: &Path) -> bool {
    p.exists() && read(&p.join("present")).as_deref() != Some("0")
}

fn find_battery(name: Option<&str>) -> Option<PathBuf> {
    if let Some(n) = name {
        return Some(Path::new(PS).join(n));
    }
    let mut v: Vec<PathBuf> = fs::read_dir(PS)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| read(&p.join("type")).as_deref() == Some("Battery") && read(&p.join("scope")).as_deref() != Some("Device"))
        .filter(|p| has_cell(p))
        .collect();
    v.sort();
    v.into_iter().next()
}

/// Whether `adapter`, or by default any mains or system USB supply, is online.
fn ac_online(adapter: Option<&str>) -> bool {
    let online = |p: &Path| read_i64(&p.join("online")) == Some(1);
    if let Some(a) = adapter {
        return online(&Path::new(PS).join(a));
    }
    let Ok(dir) = fs::read_dir(PS) else { return false };
    dir.flatten().map(|e| e.path()).any(|p| {
        let ty = read(&p.join("type")).unwrap_or_default();
        let system = read(&p.join("scope")).as_deref() != Some("Device");
        (ty == "Mains" || (ty.starts_with("USB") && system)) && online(&p)
    })
}

/// Matches `acpi -t`: the first ACPI thermal zone, in °C with one decimal.
fn acpi_temperature() -> Option<String> {
    let mut zones: Vec<PathBuf> = fs::read_dir("/sys/class/thermal")
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("thermal_zone")))
        .collect();
    zones.sort_by_key(|p| p.file_name().and_then(|n| n.to_str()).and_then(|n| n[12..].parse::<u32>().ok()).unwrap_or(u32::MAX));
    let z = zones.into_iter().find(|z| read(&z.join("type")).as_deref() == Some("acpitz"))?;
    let milli = read_i64(&z.join("temp"))?;
    Some(format!("{:.1}", milli as f64 / 1000.0))
}

fn half_float(lo: u8, hi: u8) -> f64 {
    let h = u16::from_le_bytes([lo, hi]);
    let exp = ((h >> 10) & 0x1f) as i32;
    let mant = (h & 0x3ff) as f64;
    let v = match exp {
        0 => mant / 1024.0 * 2f64.powi(-14),
        31 => f64::INFINITY,
        e => (1.0 + mant / 1024.0) * 2f64.powi(e - 15),
    };
    if h & 0x8000 != 0 { -v } else { v }
}

/// Native max (full coverage) and min luminance in nits from a DisplayID 2.0 Display
/// Parameters block (the values `edid-decode` reports).
fn edid_luminance(edid: &[u8]) -> Option<(f64, f64)> {
    for ext in edid.chunks(128).skip(1) {
        if ext.first() != Some(&0x70) || ext.len() < 5 {
            continue;
        }
        let len = ext[2] as usize;
        let mut i = 5;
        let end = (5 + len).min(ext.len());
        while i + 3 <= end {
            let (tag, blen) = (ext[i], ext[i + 2] as usize);
            let p = &ext[(i + 3).min(end)..(i + 3 + blen).min(end)];
            if tag == 0x21 && p.len() >= 27 {
                return Some((half_float(p[21], p[22]), half_float(p[25], p[26])));
            }
            if tag == 0 && blen == 0 {
                break;
            }
            i += 3 + blen;
        }
    }
    None
}

fn panel_nits() -> Option<i64> {
    let mut bl: Vec<PathBuf> = fs::read_dir("/sys/class/backlight").ok()?.flatten().map(|e| e.path()).collect();
    bl.sort();
    let b = bl.into_iter().next()?;
    let cur = read_i64(&b.join("brightness"))?;
    let max = read_i64(&b.join("max_brightness")).filter(|m| *m > 0)?;
    let raw = read(&b.join("type")).as_deref() == Some("raw");
    let edid = fs::read_dir("/sys/class/drm")
        .ok()
        .and_then(|d| {
            let mut v: Vec<PathBuf> = d
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("card") && n.contains("-eDP-")))
                .collect();
            v.sort();
            v.into_iter().find_map(|p| fs::read(p.join("edid")).ok().filter(|e| !e.is_empty()))
        })
        .and_then(|e| edid_luminance(&e));
    let (max_nits, min_nits) = edid.map(|(mx, mn)| (mx.round() as i64, mn)).unwrap_or((400, 0.0));
    let min_x100 = (min_nits * 100.0).floor() as i64;
    let range = max_nits * 100 - min_x100;
    Some(if raw { (min_x100 + cur * range / max) / 100 } else { (min_x100 + cur * cur * range / (max * max)) / 100 })
}

fn refresh_rate() -> Option<u32> {
    let Ok(niri_ipc::Reply::Ok(niri_ipc::Response::Outputs(outputs))) = crate::services::niri::request(niri_ipc::Request::Outputs) else {
        return None;
    };
    let mut v: Vec<_> = outputs.into_values().collect();
    v.sort_by_key(|o| (!o.name.starts_with("eDP"), o.name.clone()));
    v.iter().find_map(|o| o.current_mode.and_then(|i| o.modes.get(i)).map(|m| m.refresh_rate / 1000))
}

fn duration(minutes: i64) -> String {
    let (h, m) = (minutes / 60, minutes % 60);
    if h > 0 { format!("{h}h {m}m") } else { format!("{m}m") }
}

/// Charge or energy readings, scaled to mAh/mA or mWh/mW.
struct Readings {
    unit: &'static str,
    full: i64,
    design: i64,
    now: i64,
    rate: i64,
    /// Power draw in µW.
    power_uw: i64,
    capacity: i64,
}

fn readings(p: &Path) -> Readings {
    let n = |k: &str| read_i64(&p.join(k));
    let voltage = n("voltage_now").unwrap_or(0);
    // Some drivers report a negative current or power while discharging.
    let current = n("current_now").map(i64::abs);
    let power = n("power_now").map(i64::abs);
    let (unit, full, design, now, rate, power_uw) = match (n("charge_full"), n("charge_now")) {
        (Some(f), Some(c)) => {
            let current = current.or_else(|| power.filter(|_| voltage > 0).map(|w| w * 1_000_000 / voltage)).unwrap_or(0);
            ("mAh", f, n("charge_full_design").unwrap_or(0), c, current, current * voltage / 1_000_000)
        }
        _ => {
            let power = power.or_else(|| current.map(|a| a * voltage / 1_000_000)).unwrap_or(0);
            ("mWh", n("energy_full").unwrap_or(0), n("energy_full_design").unwrap_or(0), n("energy_now").unwrap_or(0), power, power)
        }
    };
    let capacity = n("capacity").unwrap_or_else(|| if full > 0 { (now * 100 / full).clamp(0, 100) } else { 0 });
    Readings { unit, full: full / 1000, design: design / 1000, now: now / 1000, rate: rate / 1000, power_uw, capacity }
}

fn status_text(status: &str, ac: bool, capacity: i64, icons: &Icons) -> String {
    if !ac {
        "On Battery".to_string()
    } else if status == "Charging" {
        format!("Charging {}", icons.charging)
    } else if capacity >= 95 {
        format!("Plugged In (Conservation) {}", icons.plugged)
    } else {
        format!("Plugged In {}", icons.plugged)
    }
}

fn tooltip(p: &Path, r: &Readings, status: &str, status_text: &str) -> String {
    let s = |k: &str| escape(&read(&p.join(k)).unwrap_or_default());
    let time = match status {
        "Charging" if r.rate > 100 => Some(("Time to Full", duration((r.full - r.now).max(0) * 60 / r.rate))),
        "Discharging" if r.rate > 100 => Some(("Time Remaining", duration(r.now * 60 / r.rate))),
        _ => None,
    };
    let mut t = format!("┌ {} {}\n", s("manufacturer"), s("model_name"));
    t += &format!("├─ Serial: {}\n", s("serial_number"));
    t += &format!("├─ Technology: {}\n", s("technology"));
    t += &format!("├─ Cycles: {}\n", s("cycle_count"));
    if let Some(temp) = acpi_temperature() {
        t += &format!("├─ Temperature: {temp}°C\n");
    }
    t += &format!("├─ Status: {status_text}\n");
    if r.power_uw > 0 {
        let tenths = r.power_uw / 100_000;
        t += &format!("├─ Power Draw: {}.{}W\n", tenths / 10, tenths % 10);
    }
    if let Some((label, d)) = time {
        t += &format!("├─ {label}: {d}\n");
    }
    if let Some(nits) = panel_nits() {
        t += &format!("├─ Brightness: ~{nits} nits\n");
    }
    if let Some(hz) = refresh_rate() {
        t += &format!("├─ Refresh Rate: {hz}Hz\n");
    }
    let health = if r.design > 0 { r.full * 100 / r.design } else { 0 };
    t += &format!("└─ Health: {health}% ({} / {} {})", r.full, r.design, r.unit);
    t
}

fn snapshot(bat: Option<&str>, adapter: Option<&str>, icons: &Icons) -> Snapshot {
    let Some(p) = find_battery(bat).filter(|p| has_cell(p)) else { return Snapshot::default() };
    let r = readings(&p);
    let status = read(&p.join("status")).unwrap_or_default();
    let ac = ac_online(adapter);
    let tooltip = tooltip(&p, &r, &status, &status_text(&status, ac, r.capacity, icons));
    Snapshot { present: true, capacity: r.capacity, status, ac_online: ac, tooltip }
}

/// red (0%) → yellow (50%) → white (100%).
pub fn gradient(pct: i64) -> String {
    let pct = pct.clamp(0, 100);
    let ((r1, g1, b1), (r2, g2, b2), f) =
        if pct < 50 { ((255, 0, 0), (255, 255, 0), pct * 2) } else { ((255, 255, 0), (255, 255, 255), (pct - 50) * 2) };
    let mix = |a: i64, b: i64| ((a * (100 - f) + b * f) / 100).clamp(0, 255);
    format!("#{:02X}{:02X}{:02X}", mix(r1, r2), mix(g1, g2), mix(b1, b2))
}

#[derive(Clone)]
struct Icons {
    charging: String,
    plugged: String,
    discharging: String,
}

fn uevent_socket() -> Option<i32> {
    unsafe {
        let fd = libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, libc::NETLINK_KOBJECT_UEVENT);
        if fd < 0 {
            return None;
        }
        let mut addr: libc::sockaddr_nl = std::mem::zeroed();
        addr.nl_family = libc::AF_NETLINK as u16;
        addr.nl_groups = 1;
        if libc::bind(fd, &addr as *const _ as *const libc::sockaddr, std::mem::size_of::<libc::sockaddr_nl>() as u32) < 0 {
            libc::close(fd);
            return None;
        }
        Some(fd)
    }
}

/// Blocks until a power_supply or backlight uevent arrives or `timeout` passes.
/// Returns false once the module is gone.
fn wait_uevent(fd: Option<i32>, timeout: Duration, wake: &mpsc::Receiver<()>) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    let mut buf = [0u8; 8192];
    loop {
        match wake.try_recv() {
            Ok(()) => return true,
            Err(mpsc::TryRecvError::Disconnected) => return false,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return true;
        }
        let slice = left.min(Duration::from_millis(250));
        let Some(fd) = fd else {
            std::thread::sleep(slice);
            continue;
        };
        let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let r = unsafe { libc::poll(&mut pfd, 1, slice.as_millis() as i32) };
        if r > 0 {
            let n = unsafe { libc::recv(fd, buf.as_mut_ptr() as *mut _, buf.len(), 0) };
            if n > 0 {
                let msg = &buf[..n as usize];
                let hit = msg.split(|b| *b == 0).any(|f| f == b"SUBSYSTEM=power_supply" || f == b"SUBSYSTEM=backlight");
                if hit {
                    std::thread::sleep(Duration::from_millis(150));
                    let mut drain = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
                    while unsafe { libc::poll(&mut drain, 1, 0) } > 0 {
                        unsafe { libc::recv(fd, buf.as_mut_ptr() as *mut _, buf.len(), 0) };
                    }
                    return true;
                }
            }
        }
    }
}

impl Battery {
    pub fn new(name: &str, cfg: Value, tx: Sender) -> Battery {
        let base = LabelBase::new(name, "battery", cfg, "<span weight='{weight}' foreground='{color}'>{capacity}%\u{2009}{icon}</span>");
        Battery { id: super::next_id(), base, tx, wake: None }
    }

    fn icons(&self) -> Icons {
        let icons = self.base.cfg.get("format-icons");
        let get = |k: &str, d: &str| icons.and_then(|i| i.get(k)).and_then(Value::as_str).unwrap_or(d).to_string();
        Icons { charging: get("charging", "\u{F140B}"), plugged: get("plugged", "\u{F06A5}"), discharging: get("discharging", "") }
    }

    fn start(&mut self) {
        let bat = self.base.cfg.get("bat").and_then(Value::as_str).map(str::to_string);
        let adapter = self.base.cfg.get("adapter").and_then(Value::as_str).map(str::to_string);
        let interval = Duration::from_secs(self.base.cfg.get("interval").and_then(Value::as_u64).unwrap_or(30).max(1));
        let icons = self.icons();
        let (wtx, wrx) = mpsc::channel();
        self.wake = Some(wtx);
        let tx = self.tx.clone();
        let id = self.id;
        std::thread::Builder::new()
            .name("battery".into())
            .spawn(move || {
                let fd = uevent_socket();
                loop {
                    let snap = snapshot(bat.as_deref(), adapter.as_deref(), &icons);
                    if tx.send(Msg::Module(id, Box::new(snap))).is_err() {
                        break;
                    }
                    if !wait_uevent(fd, interval, &wrx) {
                        break;
                    }
                }
                if let Some(fd) = fd {
                    unsafe { libc::close(fd) };
                }
            })
            .ok();
    }

    fn refresh(&self) {
        if let Some(w) = &self.wake {
            let _ = w.send(());
        }
    }

    fn update(&mut self, ui: &mut Ui, s: &Snapshot) {
        if !s.present {
            self.base.set_visible(ui, false);
            return;
        }
        let icons = self.icons();
        let icon = if !s.ac_online {
            icons.discharging
        } else if s.status == "Charging" {
            icons.charging
        } else {
            icons.plugged
        };
        let named = [
            ("capacity", Arg::Int(s.capacity)),
            ("icon", Arg::from(icon)),
            ("color", Arg::from(gradient(s.capacity))),
            ("weight", Arg::from(if s.ac_online { "bold" } else { "normal" })),
            ("status", Arg::from(s.status.as_str())),
        ];
        let text = format(&self.base.format, Some(&Arg::Int(s.capacity)), &named);
        self.base.set_markup(ui, &text);
        self.base.set_tooltip(ui, Some(s.tooltip.clone()));
        let state = self.base.get_state(ui, s.capacity.clamp(0, 100) as u8, true);
        let mut classes = vec![s.status.to_lowercase().replace(' ', "-")];
        if s.ac_online {
            classes.push("plugged".into());
        }
        if !state.is_empty() {
            classes.push(state);
        }
        self.base.set_classes(ui, &classes);
        self.base.set_visible(ui, true);
    }
}

impl Module for Battery {
    fn id(&self) -> u64 {
        self.id
    }

    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx) {
        self.base.build(ui, parent, cx.module as u32 + 1);
        self.base.set_visible(ui, false);
        self.start();
    }

    fn message(&mut self, ui: &mut Ui, msg: Box<dyn Any + Send>, _cx: &mut Cx) {
        if let Ok(s) = msg.downcast::<Snapshot>() {
            self.update(ui, &s);
        }
    }

    fn broadcast(&mut self, _ui: &mut Ui, msg: &Msg, _cx: &mut Cx) {
        if let Msg::Signal(sig) = msg
            && self.base.matches_signal(*sig)
        {
            self.refresh();
        }
    }

    fn pointer(&mut self, ui: &mut Ui, _hit: Option<NodeId>, ev: &PEv, cx: &mut Cx) {
        if self.base.unbound_press(ev, 1) {
            self.refresh();
        }
        self.base.handle_pointer(ui, ev, cx);
    }

    fn shutdown(&mut self) {
        self.wake = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_match_script() {
        assert_eq!(gradient(0), "#FF0000");
        assert_eq!(gradient(25), "#FF7F00");
        assert_eq!(gradient(50), "#FFFF00");
        assert_eq!(gradient(75), "#FFFF7F");
        assert_eq!(gradient(100), "#FFFFFF");
    }

    #[test]
    fn edid_displayid_luminance() {
        let edid = std::fs::read("/sys/class/drm/card0-eDP-1/edid").unwrap_or_default();
        if edid.len() >= 256 {
            let (mx, mn) = edid_luminance(&edid).unwrap();
            assert!(mx > 50.0 && mn >= 0.0, "{mx} {mn}");
        }
        assert_eq!(half_float(0x40, 0x5e), 400.0);
    }
}
