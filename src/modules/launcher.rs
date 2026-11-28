use std::any::Any;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::Value;

use super::base::LabelBase;
use super::{Cx, Module, Msg, PEv, Sender};
use crate::ui::{NodeId, Ui};

/// `launcher`: a button that runs `on-click`, with the `active` class while `state-file`
/// contains a line equal to `active-when` (default "visible"), `inactive` otherwise.
/// The file is watched with inotify, so the launcher does not need to signal the bar.
pub struct Launcher {
    id: u64,
    base: LabelBase,
    tx: Sender,
    stop: Arc<AtomicBool>,
}

fn is_active(path: &PathBuf, when: &str) -> bool {
    std::fs::read_to_string(path).is_ok_and(|s| s.lines().any(|l| l.trim() == when))
}

fn watch(path: PathBuf, when: String, id: u64, tx: Sender, stop: Arc<AtomicBool>) {
    let dir = path.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    let name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if fd < 0 {
        tracing::warn!("launcher: inotify unavailable");
        return;
    }
    let Ok(cdir) = CString::new(dir.as_os_str().as_bytes()) else { return };
    let mask = libc::IN_CREATE | libc::IN_CLOSE_WRITE | libc::IN_MODIFY | libc::IN_DELETE | libc::IN_MOVED_TO | libc::IN_MOVED_FROM;
    if unsafe { libc::inotify_add_watch(fd, cdir.as_ptr(), mask) } < 0 {
        tracing::warn!(dir = %dir.display(), "launcher: cannot watch state file directory");
        unsafe { libc::close(fd) };
        return;
    }
    let mut last = is_active(&path, &when);
    let _ = tx.send(Msg::Module(id, Box::new(last)));
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Relaxed) {
        let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut pfd, 1, 1000) } <= 0 {
            continue;
        }
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut _, buf.len()) };
        if n <= 0 {
            continue;
        }
        let mut off = 0usize;
        let mut relevant = false;
        let hdr = std::mem::size_of::<libc::inotify_event>();
        while off + hdr <= n as usize {
            let ev = unsafe { &*(buf.as_ptr().add(off) as *const libc::inotify_event) };
            let len = ev.len as usize;
            let raw = &buf[off + hdr..(off + hdr + len).min(n as usize)];
            let ename = &raw[..raw.iter().position(|b| *b == 0).unwrap_or(raw.len())];
            if ename == name.as_bytes() {
                relevant = true;
            }
            off += hdr + len;
        }
        if relevant {
            let now = is_active(&path, &when);
            if now != last {
                last = now;
                if tx.send(Msg::Module(id, Box::new(now))).is_err() {
                    break;
                }
            }
        }
    }
    unsafe { libc::close(fd) };
}

impl Launcher {
    pub fn new(name: &str, cfg: Value, tx: Sender) -> Launcher {
        let base = LabelBase::new(name, "launcher", cfg, "");
        Launcher { id: super::next_id(), base, tx, stop: Arc::new(AtomicBool::new(false)) }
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
            let (id, tx, stop) = (self.id, self.tx.clone(), self.stop.clone());
            std::thread::Builder::new().name("launcher-watch".into()).spawn(move || watch(path, when, id, tx, stop)).ok();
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
        self.stop.store(true, Ordering::Relaxed);
    }
}
