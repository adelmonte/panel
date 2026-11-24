use std::any::Any;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use super::base::{LabelBase, UserEvent};
use super::{Cx, Module, Msg, PEv, Sender};
use crate::format::{format, get_icon, Arg};
use crate::markup::escape;
use crate::ui::{NodeId, Ui};

enum Ctl {
    Wake,
    Stop,
}

struct Output {
    exit_code: i32,
    out: String,
}

pub struct Custom {
    id: u64,
    base: LabelBase,
    tx: Sender,
    ctl: Option<mpsc::Sender<Ctl>>,
    child: Arc<Mutex<Option<u32>>>,
    output: Output,
    text: String,
    alt: String,
    tooltip: String,
    classes: Vec<String>,
    percentage: i64,
}

#[derive(Clone, Copy)]
enum Mode {
    None,
    Waiting,
    Delay(Duration),
    Continuous,
}

impl Custom {
    pub fn new(name: &str, cfg: Value, tx: Sender) -> Custom {
        let short = name.trim_start_matches("custom/");
        let short = short.split('#').next().unwrap_or(short);
        let base = LabelBase::new(name, &format!("custom-{short}"), cfg, "{}");
        Custom {
            id: super::next_id(),
            base,
            tx,
            ctl: None,
            child: Arc::new(Mutex::new(None)),
            output: Output { exit_code: 0, out: String::new() },
            text: String::new(),
            alt: String::new(),
            tooltip: String::new(),
            classes: Vec::new(),
            percentage: 0,
        }
    }

    fn cfg(&self) -> &Value {
        &self.base.cfg
    }

    fn interval(&self) -> Option<Duration> {
        match self.cfg().get("interval") {
            Some(Value::String(s)) if s == "once" => Some(Duration::from_secs(u64::MAX / 4)),
            Some(v) => v.as_f64().filter(|v| *v > 0.0).map(|v| Duration::from_secs_f64(v.clamp(0.001, 1e9))),
            None => None,
        }
    }

    fn mode(&self) -> Mode {
        let c = self.cfg();
        let has = |k: &str| c.get(k).is_some_and(|v| !v.is_null());
        if has("signal") && !has("interval") && !has("restart-interval") {
            Mode::Waiting
        } else if let Some(i) = self.interval() {
            Mode::Delay(i)
        } else if c.get("exec").is_some_and(Value::is_string) {
            Mode::Continuous
        } else {
            Mode::None
        }
    }

    fn start_worker(&mut self, output_name: String) {
        let mode = self.mode();
        let exec = self.cfg().get("exec").and_then(Value::as_str).map(str::to_string);
        let exec_if = self.cfg().get("exec-if").and_then(Value::as_str).map(str::to_string);
        let restart = self.cfg().get("restart-interval").and_then(Value::as_f64).filter(|v| *v > 0.0);
        let tx = self.tx.clone();
        let id = self.id;
        let (ctl_tx, ctl_rx) = mpsc::channel::<Ctl>();
        let child = self.child.clone();
        let send = move |tx: &Sender, exit_code: i32, out: String| tx.send(Msg::Module(id, Box::new(Output { exit_code, out }))).is_ok();
        match mode {
            Mode::None => return,
            Mode::Delay(_) if exec.is_none() && exec_if.is_none() => {
                let _ = send(&tx, 0, String::new());
                return;
            }
            Mode::Waiting | Mode::Delay(_) => {
                std::thread::spawn(move || loop {
                    let mut can_update = true;
                    if let Some(cond) = &exec_if {
                        let (code, _) = crate::exec::run(cond, Some(&output_name));
                        if code != 0 {
                            can_update = false;
                            if !send(&tx, code, String::new()) {
                                return;
                            }
                        }
                    }
                    if can_update {
                        let (code, out) = match &exec {
                            Some(cmd) => crate::exec::run(cmd, Some(&output_name)),
                            None => (0, String::new()),
                        };
                        if !send(&tx, code, out) {
                            return;
                        }
                    }
                    let r = match mode {
                        Mode::Delay(d) => ctl_rx.recv_timeout(d).map_err(|e| matches!(e, mpsc::RecvTimeoutError::Disconnected)),
                        _ => ctl_rx.recv().map_err(|_| true),
                    };
                    match r {
                        Ok(Ctl::Stop) | Err(true) => return,
                        _ => {}
                    }
                    while let Ok(m) = ctl_rx.try_recv() {
                        if matches!(m, Ctl::Stop) {
                            return;
                        }
                    }
                });
            }
            Mode::Continuous => {
                let cmd = exec.unwrap();
                std::thread::spawn(move || loop {
                    let mut stopped = false;
                    let code = crate::exec::stream(&cmd, Some(&output_name), &child, |line| {
                        if let Ok(Ctl::Stop) = ctl_rx.try_recv() {
                            stopped = true;
                            return false;
                        }
                        send(&tx, 0, line)
                    });
                    if stopped || matches!(ctl_rx.try_recv(), Ok(Ctl::Stop)) {
                        return;
                    }
                    if code != 0 {
                        tracing::error!("{cmd} stopped unexpectedly, is it endless?");
                        if !send(&tx, code, String::new()) {
                            return;
                        }
                    }
                    let Some(r) = restart else { return };
                    match ctl_rx.recv_timeout(Duration::from_secs_f64(r.clamp(0.001, 1e6))) {
                        Ok(Ctl::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        _ => {}
                    }
                });
            }
        }
        self.ctl = Some(ctl_tx);
    }

    fn wake(&self) {
        if let Some(c) = &self.ctl {
            let _ = c.send(Ctl::Wake);
        }
    }

    fn handle_event(&self) {
        if self.cfg().get("exec-on-event").and_then(Value::as_bool).unwrap_or(true) {
            self.wake();
        }
    }

    fn escape_on(&self) -> bool {
        self.cfg().get("escape").and_then(Value::as_bool).unwrap_or(false)
    }

    fn parse_raw(&mut self) {
        let esc = self.escape_on();
        let mut lines = self.output.out.split('\n');
        if self.output.out.ends_with('\n') {
            // getline does not yield a trailing empty line.
        }
        let fix = |s: &str| if esc { escape(s) } else { s.to_string() };
        if let Some(l0) = lines.next() {
            self.text = fix(l0);
            self.tooltip = fix(l0);
            self.classes.clear();
        }
        if let Some(l1) = lines.next() {
            self.tooltip = fix(l1);
        }
        if let Some(l2) = lines.next() {
            self.classes.push(l2.to_string());
        }
    }

    fn parse_json(&mut self) {
        self.classes.clear();
        let esc = self.escape_on();
        let fix = |s: &str| if esc { escape(s) } else { s.to_string() };
        let Some(line) = self.output.out.split('\n').next() else { return };
        let parsed: Value = serde_json::from_str(line).unwrap_or(Value::Null);
        let as_str = |v: Option<&Value>| match v {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::Bool(b)) => b.to_string(),
            _ => String::new(),
        };
        self.text = fix(&as_str(parsed.get("text")));
        self.alt = fix(&as_str(parsed.get("alt")));
        self.tooltip = fix(&as_str(parsed.get("tooltip")));
        match parsed.get("class") {
            Some(Value::String(s)) => self.classes.push(s.clone()),
            Some(Value::Array(a)) => self.classes.extend(a.iter().map(|v| as_str(Some(v)))),
            _ => {}
        }
        self.percentage = parsed.get("percentage").and_then(Value::as_f64).map(|p| p.round() as i64).unwrap_or(0);
    }

    fn update(&mut self, ui: &mut Ui) {
        let c = &self.base.cfg;
        let has_exec = c.get("exec").is_some_and(Value::is_string) || c.get("exec-if").is_some_and(Value::is_string);
        if has_exec && (self.output.out.is_empty() || self.output.exit_code != 0) {
            self.base.set_visible(ui, false);
            return;
        }
        if c.get("return-type").and_then(Value::as_str) == Some("json") {
            self.parse_json();
        } else {
            self.parse_raw();
        }
        let icons = self.base.cfg.get("format-icons");
        let pct = self.percentage.clamp(0, u16::MAX as i64) as u16;
        let icon = get_icon(icons, pct, &[self.alt.as_str()], 100);
        let named = [
            ("text", Arg::from(self.text.as_str())),
            ("alt", Arg::from(self.alt.as_str())),
            ("icon", Arg::from(icon.as_str())),
            ("percentage", Arg::Int(self.percentage)),
        ];
        let pos = Arg::from(self.text.as_str());
        let s = format(&self.base.format, Some(&pos), &named);
        let hide_empty = self.base.cfg.get("hide-empty-text").and_then(Value::as_bool).unwrap_or(false);
        if (hide_empty && self.text.is_empty()) || s.is_empty() {
            self.base.set_visible(ui, false);
            return;
        }
        self.base.set_markup(ui, &s);
        if self.base.tooltip_enabled {
            let tt = if let Some(tf) = self.base.cfg.get("tooltip-format").and_then(Value::as_str) {
                let named = [
                    ("text", Arg::from(self.text.as_str())),
                    ("tooltip", Arg::from(self.tooltip.as_str())),
                    ("alt", Arg::from(self.alt.as_str())),
                    ("icon", Arg::from(icon.as_str())),
                    ("percentage", Arg::Int(self.percentage)),
                ];
                format(tf, Some(&pos), &named)
            } else if self.text == self.tooltip {
                s.clone()
            } else {
                self.tooltip.clone()
            };
            self.base.set_tooltip(ui, Some(tt));
        }
        let mut classes = self.classes.clone();
        classes.push("flat".into());
        classes.push("text-button".into());
        self.base.set_classes(ui, &classes);
        self.base.set_visible(ui, true);
        ui.set_visible(self.base.label, !s.is_empty());
    }
}

impl Module for Custom {
    fn id(&self) -> u64 {
        self.id
    }

    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx) {
        let owner = cx.module as u32 + 1;
        self.base.build(ui, parent, owner);
        // AIconLabel wraps the label in a box.
        let eb = self.base.event_box;
        let label = self.base.label;
        ui.remove(label);
        let bx = ui.add_box(eb, "box", false);
        let label = ui.add_label(bx, "", true);
        ui.set_name(label, &self.base.css_name);
        if let Some(id) = &self.base.id_class {
            ui.add_class(label, id);
        }
        ui.add_class(label, "module");
        self.base.label = label;
        self.start_worker(cx.output.to_string());
    }

    fn message(&mut self, ui: &mut Ui, msg: Box<dyn Any + Send>, _cx: &mut Cx) {
        if let Ok(o) = msg.downcast::<Output>() {
            self.output = *o;
            self.update(ui);
        }
    }

    fn broadcast(&mut self, _ui: &mut Ui, msg: &Msg, _cx: &mut Cx) {
        if let Msg::Signal(sig) = msg {
            if let Some(n) = self.cfg().get("signal").and_then(Value::as_i64) {
                if *sig == libc::SIGRTMIN() + n as i32 {
                    self.wake();
                }
            }
        }
    }

    fn pointer(&mut self, ui: &mut Ui, _hit: Option<NodeId>, ev: &PEv, cx: &mut Cx) {
        if let Some(e) = self.base.handle_pointer(ui, ev, cx) {
            if matches!(e, UserEvent::Click(_) | UserEvent::Scroll(_)) {
                self.update_if_ready(ui);
                self.handle_event();
            }
        }
    }

    fn shutdown(&mut self) {
        if let Some(c) = self.ctl.take() {
            let _ = c.send(Ctl::Stop);
        }
        if let Some(pid) = *self.child.lock().unwrap() {
            crate::exec::kill_group(pid);
        }
    }
}

impl Custom {
    /// dp.emit() after a user event re-runs update() with the current output.
    fn update_if_ready(&mut self, ui: &mut Ui) {
        let has_exec = self.cfg().get("exec").is_some_and(Value::is_string) || self.cfg().get("exec-if").is_some_and(Value::is_string);
        if !has_exec || !self.output.out.is_empty() {
            self.update(ui);
        }
    }
}
