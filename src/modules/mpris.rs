use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::zvariant::{OwnedValue, Value as ZValue};
use zbus::MatchRule;

use super::DbusStop;
use super::base::{LabelBase, UserEvent};
use super::{Cx, Module, Msg, PEv, Sender};
use crate::format::{format, Arg};
use crate::markup::escape;
use crate::ui::{NodeId, Ui};

const PREFIX: &str = "org.mpris.MediaPlayer2.";

/// `mpris`: now playing for one media player (or the first one found), hidden while
/// nothing is playing or paused. Left click focuses the player's window (`focus-app-id`).
pub struct Mpris {
    id: u64,
    base: LabelBase,
    tx: Sender,
    stop: Arc<DbusStop>,
    last: Option<Playing>,
}

#[derive(Clone, PartialEq, Default)]
struct Playing {
    player: String,
    status: String,
    artist: String,
    title: String,
    album: String,
}

fn value_text(v: &ZValue) -> String {
    match v {
        ZValue::Str(s) => s.to_string(),
        ZValue::Array(a) => a.iter().map(value_text).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        ZValue::Value(inner) => value_text(inner),
        _ => String::new(),
    }
}

fn query(conn: &Connection, want: Option<&str>) -> Option<Playing> {
    let dbus = zbus::blocking::fdo::DBusProxy::new(conn).ok()?;
    let mut names: Vec<String> = dbus.list_names().ok()?.into_iter().map(|n| n.to_string()).filter(|n| n.starts_with(PREFIX)).collect();
    names.sort();
    let names: Vec<String> = match want {
        Some(p) => names.into_iter().filter(|n| n[PREFIX.len()..] == *p || n[PREFIX.len()..].starts_with(&format!("{p}."))).collect(),
        None => names.into_iter().filter(|n| !n.ends_with(".playerctld")).collect(),
    };
    let rank = |s: &str| match s {
        "Playing" => 2,
        "Paused" => 1,
        _ => 0,
    };
    let mut best: Option<Playing> = None;
    for name in names {
        let Ok(proxy) = Proxy::new(conn, name.as_str(), "/org/mpris/MediaPlayer2", "org.mpris.MediaPlayer2.Player") else { continue };
        let status: String = proxy.get_property("PlaybackStatus").unwrap_or_default();
        let meta: HashMap<String, OwnedValue> = proxy.get_property("Metadata").unwrap_or_default();
        let get = |k: &str| meta.get(k).map(|v| value_text(v)).unwrap_or_default();
        let p = Playing {
            player: name[PREFIX.len()..].split('.').next().unwrap_or("").to_string(),
            status,
            artist: get("xesam:artist"),
            title: get("xesam:title"),
            album: get("xesam:album"),
        };
        if best.as_ref().is_none_or(|b| rank(&p.status) > rank(&b.status)) {
            best = Some(p);
        }
    }
    best
}

/// Sends the current player whenever it changes, until the connection closes.
fn watch(conn: &Connection, want: Option<&str>, id: u64, tx: &Sender, stop: &Arc<DbusStop>) {
    let last: Arc<Mutex<Option<Option<Playing>>>> = Arc::new(Mutex::new(None));
    let push = {
        let (conn, tx, want, stop) = (conn.clone(), tx.clone(), want.map(str::to_string), stop.clone());
        move || -> bool {
            if stop.is_set() {
                return false;
            }
            let now = query(&conn, want.as_deref());
            let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
            if l.as_ref() != Some(&now) {
                *l = Some(now.clone());
                return tx.send(Msg::Module(id, Box::new(now))).is_ok();
            }
            true
        }
    };
    if !push() {
        return;
    }
    let owners = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.DBus")
        .and_then(|b| b.member("NameOwnerChanged"))
        .and_then(|b| b.arg0ns(PREFIX.trim_end_matches('.')))
        .map(|b| b.build());
    let props = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.DBus.Properties")
        .and_then(|b| b.member("PropertiesChanged"))
        .and_then(|b| b.path("/org/mpris/MediaPlayer2"))
        .map(|b| b.build());
    let (Ok(owners), Ok(props)) = (owners, props) else { return };
    let push2 = push.clone();
    let conn2 = conn.clone();
    std::thread::spawn(move || {
        if let Ok(it) = MessageIterator::for_match_rule(owners, &conn2, None) {
            for _ in it {
                std::thread::sleep(Duration::from_millis(100));
                if !push2() {
                    return;
                }
            }
        }
    });
    match MessageIterator::for_match_rule(props, conn, None) {
        Ok(it) => {
            for _ in it {
                if !push() {
                    return;
                }
            }
        }
        Err(e) => tracing::warn!(%e, "mpris: cannot watch players"),
    }
}

impl Mpris {
    pub fn new(name: &str, cfg: Value, tx: Sender) -> Mpris {
        let base = LabelBase::new(name, "mpris", cfg, "{}");
        Mpris { id: super::next_id(), base, tx, stop: Arc::default(), last: None }
    }

    fn start(&self) {
        let want = self.base.cfg_str("player");
        let (tx, id, stop) = (self.tx.clone(), self.id, self.stop.clone());
        std::thread::Builder::new()
            .name("mpris".into())
            .spawn(move || {
                while !stop.is_set() {
                    if let Ok(conn) = Connection::session() {
                        if !stop.attach(&conn) {
                            return;
                        }
                        watch(&conn, want.as_deref(), id, &tx, &stop);
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
            })
            .ok();
    }

    fn update(&mut self, ui: &mut Ui, p: Option<Playing>) {
        self.last = p.clone();
        let Some(p) = p.filter(|p| p.status == "Playing" || p.status == "Paused") else {
            self.base.set_visible(ui, false);
            return;
        };
        let title = if p.title.is_empty() { p.album.clone() } else { p.title.clone() };
        let artist = p.artist.replace(';', ", ");
        let full = if artist.is_empty() { title.clone() } else { format!("{artist} - {title}") };
        let max = self.base.cfg.get("max-length").and_then(Value::as_u64).map(|m| m as usize);
        let shown = match max {
            Some(m) if full.chars().count() > m && m > 0 => format!("{}…", full.chars().take(m - 1).collect::<String>()),
            _ => full.clone(),
        };
        let named = [
            ("artist", Arg::from(escape(&artist))),
            ("title", Arg::from(escape(&title))),
            ("album", Arg::from(escape(&p.album))),
            ("status", Arg::from(p.status.as_str())),
            ("player", Arg::from(p.player.as_str())),
        ];
        let text = format(&self.base.format, Some(&Arg::from(escape(&shown))), &named);
        self.base.set_markup(ui, &text);
        let tip = match self.base.cfg.get("tooltip-format").and_then(Value::as_str) {
            Some(f) => format(f, Some(&Arg::from(escape(&full))), &named),
            None => escape(&full),
        };
        self.base.set_tooltip(ui, Some(tip));
        self.base.set_classes(ui, &[p.status.to_lowercase(), p.player.clone()]);
        self.base.set_visible(ui, true);
    }
}

impl Module for Mpris {
    fn id(&self) -> u64 {
        self.id
    }

    fn build(&mut self, ui: &mut Ui, parent: NodeId, cx: &mut Cx) {
        self.base.build(ui, parent, cx.module as u32 + 1);
        self.base.set_visible(ui, false);
        self.start();
    }

    fn message(&mut self, ui: &mut Ui, msg: Box<dyn Any + Send>, _cx: &mut Cx) {
        if let Ok(p) = msg.downcast::<Option<Playing>>() {
            self.update(ui, *p);
        }
    }

    fn pointer(&mut self, ui: &mut Ui, _hit: Option<NodeId>, ev: &PEv, cx: &mut Cx) {
        if self.base.unbound_press(ev, 1)
            && let Some(app) = self.base.config_str("focus-app-id")
        {
            let win = cx.shared.niri.windows.values().find(|w| w.app_id.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(app)));
            if let Some(w) = win {
                let _ = crate::services::niri::action(niri_ipc::Action::FocusWindow { id: w.id });
            }
        }
        if let Some(UserEvent::Click) = self.base.handle_pointer(ui, ev, cx) {
            self.update(ui, self.last.clone());
        }
    }

    fn shutdown(&mut self) {
        self.stop.set();
    }
}
