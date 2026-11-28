use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::MatchRule;

use super::DbusStop;
use super::base::{LabelBase, UserEvent};
use super::{Cx, Module, Msg, PEv, Sender};
use crate::format::{format, get_icon, Arg};
use crate::ui::{NodeId, Ui};

const NAME: &str = "org.notificationdaemon.Control";
const PATH: &str = "/org/notificationdaemon/Control";

/// `notifications`: unread count and do-not-disturb state from notification-daemon.
/// Left click toggles the notification centre, right click toggles do-not-disturb.
pub struct Notifications {
    id: u64,
    base: LabelBase,
    tx: Sender,
    stop: Arc<DbusStop>,
    last: Option<State>,
}

#[derive(Deserialize, Default, Clone, PartialEq)]
struct State {
    #[serde(default)]
    count: usize,
    #[serde(default)]
    dnd: bool,
    #[serde(default)]
    visible: bool,
}

fn current(conn: &Connection) -> Option<State> {
    let proxy = Proxy::new(conn, NAME, PATH, NAME).ok()?;
    let json: String = proxy.call("State", &()).ok()?;
    serde_json::from_str(&json).ok()
}

fn call(method: &'static str) {
    std::thread::spawn(move || {
        let r = Connection::session().and_then(|c| c.call_method(Some(NAME), PATH, Some(NAME), method, &()).map(drop));
        if let Err(e) = r {
            tracing::warn!(%e, method, "notifications: call failed");
        }
    });
}

/// Sends the daemon's state whenever it changes, until the connection closes.
fn watch(conn: &Connection, id: u64, tx: &Sender, stop: &Arc<DbusStop>) {
    let send = {
        let (tx, stop) = (tx.clone(), stop.clone());
        move |s: Option<State>| !stop.is_set() && tx.send(Msg::Module(id, Box::new(s))).is_ok()
    };
    if !send(current(conn)) {
        return;
    }
    let owner = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.DBus")
        .and_then(|b| b.member("NameOwnerChanged"))
        .and_then(|b| b.arg(0, NAME))
        .map(|b| b.build());
    let changed = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(NAME)
        .and_then(|b| b.member("StateChanged"))
        .map(|b| b.build());
    let (Ok(owner), Ok(changed)) = (owner, changed) else { return };
    {
        let (conn, send) = (conn.clone(), send.clone());
        std::thread::spawn(move || {
            if let Ok(it) = MessageIterator::for_match_rule(owner, &conn, None) {
                for _ in it {
                    std::thread::sleep(Duration::from_millis(200));
                    if !send(current(&conn)) {
                        return;
                    }
                }
            }
        });
    }
    if let Ok(it) = MessageIterator::for_match_rule(changed, conn, None) {
        for m in it.flatten() {
            let s = m.body().deserialize::<String>().ok().and_then(|j| serde_json::from_str::<State>(&j).ok());
            if !send(s.or_else(|| current(conn))) {
                return;
            }
        }
    }
}

impl Notifications {
    pub fn new(name: &str, cfg: Value, tx: Sender) -> Notifications {
        let base = LabelBase::new(name, "notifications", cfg, "{icon}");
        Notifications { id: super::next_id(), base, tx, stop: Arc::default(), last: None }
    }

    fn start(&self) {
        let (tx, id, stop) = (self.tx.clone(), self.id, self.stop.clone());
        std::thread::Builder::new()
            .name("notifications".into())
            .spawn(move || {
                while !stop.is_set() {
                    if let Ok(conn) = Connection::session() {
                        if !stop.attach(&conn) {
                            return;
                        }
                        watch(&conn, id, &tx, &stop);
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
            })
            .ok();
    }

    fn update(&mut self, ui: &mut Ui, s: Option<State>) {
        self.last = s.clone();
        let Some(s) = s else {
            self.base.set_visible(ui, false);
            return;
        };
        let alt = match (s.dnd, s.count > 0) {
            (false, true) => "notification",
            (false, false) => "none",
            (true, true) => "dnd-notification",
            (true, false) => "dnd-none",
        };
        let icon = get_icon(self.base.cfg.get("format-icons"), 0, &[alt], 100);
        let count = if s.count > 0 { s.count.to_string() } else { String::new() };
        let named = [("icon", Arg::from(icon.as_str())), ("count", Arg::from(count.as_str())), ("alt", Arg::from(alt))];
        let text = format(&self.base.format, Some(&Arg::from(count.as_str())), &named);
        self.base.set_markup(ui, &text);
        let tip = match s.count {
            0 => "No notifications".to_string(),
            1 => "1 notification".to_string(),
            n => format!("{n} notifications"),
        };
        self.base.set_tooltip(ui, Some(tip));
        let mut classes = vec![alt.to_string()];
        if s.visible {
            classes.push("cc-open".into());
        }
        self.base.set_classes(ui, &classes);
        self.base.set_visible(ui, true);
    }
}

impl Module for Notifications {
    fn id(&self) -> u64 {
        self.id
    }

    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx) {
        self.base.build(ui, parent, cx.module as u32 + 1);
        self.base.set_visible(ui, false);
        self.start();
    }

    fn message(&mut self, ui: &mut Ui, msg: Box<dyn Any + Send>, _cx: &mut Cx) {
        if let Ok(s) = msg.downcast::<Option<State>>() {
            self.update(ui, *s);
        }
    }

    fn pointer(&mut self, ui: &mut Ui, _hit: Option<NodeId>, ev: &PEv, cx: &mut Cx) {
        if self.base.unbound_press(ev, 1) {
            call("Toggle");
        } else if self.base.unbound_press(ev, 3) {
            call("ToggleDnd");
        }
        if let Some(UserEvent::Click) = self.base.handle_pointer(ui, ev, cx) {
            self.update(ui, self.last.clone());
        }
    }

    fn shutdown(&mut self) {
        self.stop.set();
    }
}
