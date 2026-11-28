use std::any::Any;
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

use jiff::tz::{Offset, TimeZone};
use jiff::{Timestamp, ToSpan, ZonedDateTime as Zoned};
use serde_json::Value;

use super::base::{LabelBase, UserEvent};
use super::{Cx, Module, Msg, PEv, Sender};
use crate::format::{format, Arg};
use crate::markup::escape;
use crate::ui::{NodeId, Ui};

/// `weather`: current conditions from OpenWeatherMap with a five-day forecast tooltip.
pub struct Weather {
    id: u64,
    base: LabelBase,
    tx: Sender,
    wake: Option<mpsc::Sender<()>>,
    last: Option<Report>,
}

struct Report {
    temp: i64,
    icon: String,
    tooltip: String,
}

#[derive(Clone)]
struct Settings {
    api_key: String,
    location: String,
    location_name: String,
    units: String,
    icons: Option<Value>,
}

fn default_icon(cond: &str) -> &'static str {
    match cond {
        "Clear" => "\u{F05A8}",
        "Clouds" => "\u{E268}",
        "Rain" => "\u{EF1C}",
        "Snow" => "\u{F2DC}",
        "Drizzle" => "\u{EF1E}",
        "Thunderstorm" => "\u{F0593}",
        "Mist" | "Fog" | "Haze" | "Smoke" => "\u{E313}",
        _ => "\u{EB32}",
    }
}

impl Settings {
    fn icon(&self, cond: &str) -> String {
        self.icons
            .as_ref()
            .and_then(|i| i.get(cond).or_else(|| i.get("default")))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| default_icon(cond).to_string())
    }
}

/// awk's int($1+0.5).
fn awk_round(v: f64) -> i64 {
    (v + 0.5).trunc() as i64
}

fn capitalize(s: &str) -> String {
    let mut out = String::new();
    let mut prev_word = false;
    for c in s.chars() {
        let word = c.is_alphanumeric() || c == '_';
        if word && !prev_word {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
        prev_word = word;
    }
    out
}

/// Visible width of a markup string.
fn vlen(s: &str) -> usize {
    let mut n = 0;
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => tag = false,
            _ if !tag => n += 1,
            _ => {}
        }
    }
    n
}

fn vcenter(s: &str, target: usize) -> String {
    let pad = target.saturating_sub(vlen(s));
    let l = pad / 2;
    format!("{}{}{}", " ".repeat(l), s, " ".repeat(pad - l))
}

fn is_rain(c: &str) -> bool {
    c.contains("Rain") || c.contains("Drizzle") || c.contains("Thunderstorm")
}

/// Percent-encodes a query value.
fn encode(v: &str) -> String {
    let mut out = String::new();
    for b in v.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~,".contains(&b) {
            out.push(b as char);
        } else {
            out += &format!("%{b:02X}");
        }
    }
    out
}

/// Fetches JSON; error statuses still return their body, which carries OpenWeatherMap's message.
fn get_json(url: &str) -> Result<Value, String> {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).http_status_as_error(false).build().into();
    let body = agent.get(url).call().map_err(|e| e.to_string())?.body_mut().read_to_string().map_err(|e| e.to_string())?;
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

fn fetch(s: &Settings) -> Result<Report, String> {
    let base = "https://api.openweathermap.org/data/2.5";
    let args = format!("q={}&appid={}&units={}", encode(&s.location), encode(&s.api_key), encode(&s.units));
    let error = |v: &Value| v.get("message").and_then(Value::as_str).unwrap_or("bad response").to_string();
    let cur = get_json(&format!("{base}/weather?{args}"))?;
    if cur.get("main").is_none() {
        return Err(error(&cur));
    }
    let fc = get_json(&format!("{base}/forecast?{args}"))?;
    if fc.get("list").is_none() {
        return Err(error(&fc));
    }
    let f = |v: &Value, p: &str| v.pointer(p).and_then(Value::as_f64).unwrap_or(0.0);
    let st = |v: &Value, p: &str| v.pointer(p).and_then(Value::as_str).unwrap_or("").to_string();
    let temp = awk_round(f(&cur, "/main/temp"));
    let cond = st(&cur, "/weather/0/main");
    let desc = st(&cur, "/weather/0/description");
    let icon = s.icon(&cond);
    let cur_high = awk_round(f(&cur, "/main/temp_max"));
    let cur_low = awk_round(f(&cur, "/main/temp_min"));
    let tz_offset = fc.pointer("/city/timezone").and_then(Value::as_i64).unwrap_or(0);
    let city_tz = Offset::from_seconds(tz_offset as i32).map(TimeZone::fixed).unwrap_or(TimeZone::UTC);
    let list: Vec<Value> = fc.get("list").and_then(Value::as_array).cloned().unwrap_or_default();

    let raining = is_rain(&cond);
    let mut rain_msg = String::new();
    for item in list.iter().take(5) {
        let dt = item.get("dt").and_then(Value::as_i64).unwrap_or(0);
        let fcond = st(item, "/weather/0/main");
        let time = Timestamp::from_second(dt).map(|t| t.to_zoned_datetime(city_tz.clone()).strftime("%-I %p").to_string()).unwrap_or_default();
        if raining && !is_rain(&fcond) {
            rain_msg = format!("\u{EF1C} Rain stopping near {time}");
            break;
        }
        if !raining && is_rain(&fcond) {
            rain_msg = format!("\u{EF1C} Rain starting near {time}");
            break;
        }
    }
    if raining && rain_msg.is_empty() {
        rain_msg = "\u{EF1C} Rain continues 12h+".to_string();
    }

    let jq_round = |v: f64| v.round() as i64;
    let local_date = |i: &Value| {
        let dt = i.get("dt").and_then(Value::as_i64)?;
        Some(Timestamp::from_second(dt).ok()?.to_zoned_datetime(city_tz.clone()).strftime("%Y-%m-%d").to_string())
    };
    let daily = |date: &str| -> (Option<i64>, Option<i64>, String) {
        let items: Vec<&Value> = list.iter().filter(|i| local_date(i).as_deref() == Some(date)).collect();
        if items.is_empty() {
            return (None, None, "Clear".into());
        }
        let max = items.iter().map(|i| f(i, "/main/temp_max")).fold(f64::MIN, f64::max);
        let min = items.iter().map(|i| f(i, "/main/temp_min")).fold(f64::MAX, f64::min);
        let cond = items.get(4).map(|i| st(i, "/weather/0/main")).filter(|c| !c.is_empty()).unwrap_or_else(|| st(items[0], "/weather/0/main"));
        (Some(jq_round(max)), Some(jq_round(min)), cond)
    };

    let today = Zoned::now().with_time_zone(city_tz.clone());
    let mut days = Vec::new();
    for i in 0..5i64 {
        let d = today.checked_add(i.days()).map_err(|e| e.to_string())?;
        let (hi, lo, c) = daily(&d.strftime("%Y-%m-%d").to_string());
        let (hi, lo) = if i == 0 { (hi.or(Some(cur_high)), lo.or(Some(cur_low))) } else { (hi, lo) };
        let show = |v: Option<i64>| v.map_or("N/A".to_string(), |x| x.to_string());
        let (hs, ls) = (show(hi), show(lo));
        let name = if i == 0 { "Today".to_string() } else { d.strftime("%a").to_string() };
        days.push((name, s.icon(&c), hs, ls));
    }

    let mut row1 = Vec::new();
    let mut row2 = Vec::new();
    let mut row3 = Vec::new();
    let mut colw = Vec::new();
    for (name, icon, hi, lo) in &days {
        let r3 = format!("<span foreground='#ED6872'>H</span>{hi}° <span foreground='#98BEE2'>L</span>{lo}°");
        colw.push(vlen(name).max(vlen(&r3)) + 2);
        row1.push(name.clone());
        row2.push(icon.to_string());
        row3.push(r3);
    }
    let total_w: usize = colw.iter().sum();
    let cap_desc = escape(&capitalize(&desc));
    let left2 = format!("{temp}°");
    let pad2 = (total_w as i64 - vlen(&left2) as i64 - vlen(&cap_desc) as i64).max(2) as usize;
    let name = escape(&s.location_name);
    let pad1 = (total_w as i64 - vlen(&name) as i64 - 2).max(2) as usize;
    let mut tool = format!("<b>{name}</b>{}{icon}\n", " ".repeat(pad1));
    tool += &format!("{left2}{}{cap_desc}\n", " ".repeat(pad2));
    if !rain_msg.is_empty() {
        tool += &format!("<span foreground='#98BEE2'><b>{rain_msg}</b></span>\n");
    }
    tool += "\n";
    let line = |r: &[String]| r.iter().zip(&colw).map(|(c, w)| vcenter(c, *w)).collect::<String>();
    tool += &format!("{}\n{}\n{}", line(&row1), line(&row2), line(&row3));
    Ok(Report { temp, icon, tooltip: tool })
}

impl Weather {
    pub fn new(name: &str, cfg: Value, tx: Sender) -> Weather {
        let base = LabelBase::new(name, "weather", cfg, "{temp}° {icon} ");
        Weather { id: super::next_id(), base, tx, wake: None, last: None }
    }

    fn settings(&self) -> Settings {
        let c = &self.base.cfg;
        let s = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let mut api_key = s("api-key");
        if api_key.is_empty()
            && let Some(p) = c.get("api-key-file").and_then(Value::as_str)
        {
            api_key = std::fs::read_to_string(crate::config::expand_path(p)).map(|k| k.trim().to_string()).unwrap_or_default();
        }
        let location = s("location");
        let location_name = c.get("location-name").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| location.clone());
        let units = c.get("units").and_then(Value::as_str).unwrap_or("metric").to_string();
        Settings { api_key, location, location_name, units, icons: c.get("format-icons").cloned() }
    }

    fn start(&mut self) {
        let settings = self.settings();
        if settings.api_key.is_empty() || settings.location.is_empty() {
            tracing::error!("weather: \"api-key\" (or \"api-key-file\") and \"location\" are required");
            return;
        }
        let interval = Duration::from_secs(self.base.cfg.get("interval").and_then(Value::as_u64).unwrap_or(3600).max(60));
        let (wtx, wrx) = mpsc::channel::<()>();
        self.wake = Some(wtx);
        let tx = self.tx.clone();
        let id = self.id;
        std::thread::Builder::new()
            .name("weather".into())
            .spawn(move || {
                let mut failures = 0u32;
                loop {
                    let wait = match fetch(&settings) {
                        Ok(r) => {
                            failures = 0;
                            if tx.send(Msg::Module(id, Box::new(r))).is_err() {
                                return;
                            }
                            interval
                        }
                        Err(e) => {
                            failures += 1;
                            if failures == 1 || failures.is_multiple_of(20) {
                                tracing::warn!(e, "weather: fetch failed, retrying");
                            }
                            Duration::from_secs(if failures < 12 { 5 } else { 60 }).min(interval)
                        }
                    };
                    // Wait by the wall clock in slices, since timeouts do not advance during suspend.
                    let due = SystemTime::now() + wait;
                    loop {
                        let left = due.duration_since(SystemTime::now()).unwrap_or_default();
                        if left.is_zero() {
                            break;
                        }
                        match wrx.recv_timeout(left.min(Duration::from_secs(60))) {
                            Ok(()) => {
                                while wrx.try_recv().is_ok() {}
                                break;
                            }
                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    }
                }
            })
            .ok();
    }

    fn refresh(&self) {
        if let Some(w) = &self.wake {
            let _ = w.send(());
        }
    }

    fn render(&self, ui: &mut Ui) {
        let Some(r) = &self.last else { return };
        let named = [("temp", Arg::Int(r.temp)), ("icon", Arg::from(r.icon.as_str()))];
        let text = format(&self.base.format, Some(&Arg::Int(r.temp)), &named);
        self.base.set_markup(ui, &text);
        self.base.set_tooltip(ui, Some(r.tooltip.clone()));
        self.base.set_visible(ui, true);
    }
}

impl Module for Weather {
    fn id(&self) -> u64 {
        self.id
    }

    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx) {
        self.base.build(ui, parent, cx.module as u32 + 1);
        ui.add_class(self.base.label, "weather");
        self.base.set_visible(ui, false);
        self.start();
    }

    fn message(&mut self, ui: &mut Ui, msg: Box<dyn Any + Send>, _cx: &mut Cx) {
        let Ok(r) = msg.downcast::<Report>() else { return };
        self.last = Some(*r);
        self.render(ui);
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
        if let Some(UserEvent::Click) = self.base.handle_pointer(ui, ev, cx) {
            self.render(ui);
        }
    }

    fn shutdown(&mut self) {
        self.wake = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_match_script() {
        assert_eq!(capitalize("light rain and snow"), "Light Rain And Snow");
        assert_eq!(vlen("<span foreground='#ED6872'>H</span>41° <span>L</span>30°"), 9);
        assert_eq!(vcenter("Tue", 8), "  Tue   ");
        assert_eq!(awk_round(-2.7), -2);
        assert_eq!(awk_round(2.5), 3);
    }
}
