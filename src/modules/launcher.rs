use std::any::Any;
use std::path::PathBuf;

use serde_json::Value;

use super::base::LabelBase;
use super::{Cx, Module, Msg, PEv, Sender};
use crate::services::watch::{self, DirWatch, Waker};
use crate::ui::{NodeId, Ui};

/// `launcher`: a button that runs `on-click`, with the `active` class while `state-file`
/// contains a line equal to `active-when` (default "visible"), `inactive` otherwise.
/// The file is watched with inotify, so the launcher does not need to signal the bar.
pub struct Launcher {
    id: u64,
    base: LabelBase,
    tx: Sender,
    waker: Option<Waker>,
}

fn is_active(path: &PathBuf, when: &str) -> bool {
    std::fs::read_to_string(path).is_ok_and(|s| s.lines().any(|l| l.trim() == when))
}

fn watch(path: PathBuf, when: String, id: u64, tx: Sender, waker: Waker) {
    let dirs = match DirWatch::new([path.as_path()]) {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(%e, "launcher: inotify unavailable");
            return;
        }
    };
    let mut last = is_active(&path, &when);
    let _ = tx.send(Msg::Module(id, Box::new(last)));
    while !waker.is_stopped() {
        if !watch::wait(&waker, Some(dirs.fd()), -1).fd {
            continue;
        }
        if dirs.read().is_none_or(|changed| changed.contains(&path)) {
            let now = is_active(&path, &when);
            if now != last {
                last = now;
                if tx.send(Msg::Module(id, Box::new(now))).is_err() {
                    break;
                }
            }
        }
    }
}

impl Launcher {
    pub fn new(name: &str, cfg: Value, tx: Sender) -> Launcher {
        let base = LabelBase::new(name, "launcher", cfg, "");
        Launcher { id: super::next_id(), base, tx, waker: Waker::new().ok() }
    }

    fn set_active(&mut self, ui: &mut Ui, active: bool) {
        let c = if active { "active" } else { "inactive" };
        self.base.set_classes(ui, &[c.to_string()]);
    }
}

impl Module for Launcher {
    fn id(&self) -> u64 {
        self.id
    }

    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx) {
        self.base.build(ui, parent, cx.module as u32 + 1);
        let fmt = self.base.format.clone();
        self.base.set_markup(ui, &fmt);
        let tip = self.base.cfg.get("tooltip-format").and_then(Value::as_str).map(str::to_string);
        self.base.set_tooltip(ui, tip);
        self.set_active(ui, false);
        if let Some(p) = self.base.cfg.get("state-file").and_then(Value::as_str) {
            let path = crate::config::expand_path(p);
            let when = self.base.cfg.get("active-when").and_then(Value::as_str).unwrap_or("visible").to_string();
            let (id, tx) = (self.id, self.tx.clone());
            let Some(waker) = self.waker.clone() else { return };
            std::thread::Builder::new().name("launcher-watch".into()).spawn(move || watch(path, when, id, tx, waker)).ok();
        }
    }

    fn message(&mut self, ui: &mut Ui, msg: Box<dyn Any + Send>, _cx: &mut Cx) {
        if let Ok(a) = msg.downcast::<bool>() {
            self.set_active(ui, *a);
        }
    }

    fn pointer(&mut self, ui: &mut Ui, _hit: Option<NodeId>, ev: &PEv, cx: &mut Cx) {
        if self.base.handle_pointer(ui, ev, cx).is_some() {
            let fmt = self.base.format.clone();
            self.base.set_markup(ui, &fmt);
        }
    }

    fn shutdown(&mut self) {
        if let Some(w) = &self.waker {
            w.stop();
        }
    }
}
