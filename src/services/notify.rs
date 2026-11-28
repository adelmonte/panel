use std::collections::HashMap;
use std::time::{Duration, Instant};

use zbus::blocking::{fdo::DBusProxy, fdo::MonitoringProxy, Connection};
use zbus::names::UniqueName;
use zbus::zvariant::OwnedValue;
use zbus::MatchRule;

use crate::modules::{Msg, Sender};

#[derive(Debug, Clone)]
pub struct NotificationData {
    pub process_id: Option<i64>,
    pub desktop_entry: Option<String>,
}

type NotifyBody = (String, u32, String, String, String, Vec<String>, HashMap<String, OwnedValue>, i32);

pub fn start(tx: Sender) {
    std::thread::Builder::new()
        .name("notify-monitor".into())
        .spawn(move || {
            let mut backoff = 1u64;
            loop {
                let started = Instant::now();
                match run(&tx) {
                    Ok(true) => return,
                    Ok(false) => tracing::warn!(backoff, "notification monitor disconnected, reconnecting"),
                    Err(e) => tracing::warn!(%e, backoff, "notification monitor error, reconnecting"),
                }
                if started.elapsed() > Duration::from_secs(60) {
                    backoff = 1;
                }
                std::thread::sleep(Duration::from_secs(backoff));
                backoff = (backoff * 2).min(30);
            }
        })
        .ok();
}

/// Monitors until the connection ends; Ok(true) when the bar has gone away.
fn run(tx: &Sender) -> zbus::Result<bool> {
    let api_conn = Connection::session()?;
    let api = DBusProxy::new(&api_conn)?;
    let mon_conn = Connection::session()?;
    let mon = MonitoringProxy::new(&mon_conn)?;
    mon.become_monitor(
        &[
            MatchRule::builder().interface("org.freedesktop.Notifications")?.member("Notify")?.build(),
            MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface("org.freedesktop.DBus")?
                .member("NameOwnerChanged")?
                .build(),
        ],
        0,
    )?;
    tracing::info!("notification monitor connected");
    let ttl = Duration::from_secs(86400);
    let mut cache: HashMap<String, (Option<u32>, Instant)> = HashMap::new();
    let mut last_cleanup = Instant::now();
    let pid_of = |name: &str| -> Option<u32> {
        let u = UniqueName::try_from(name).ok()?;
        api.get_connection_unix_process_id(u.into()).ok()
    };
    for msg in zbus::blocking::MessageIterator::from(mon_conn) {
        let msg = msg?;
        let hdr = msg.header();
        let member = hdr.member().map(|m| m.as_str().to_string());
        let iface = hdr.interface().map(|i| i.as_str().to_string());
        if last_cleanup.elapsed() > Duration::from_secs(60) {
            let now = Instant::now();
            cache.retain(|_, (_, exp)| *exp > now);
            last_cleanup = now;
        }
        match (iface.as_deref(), member.as_deref()) {
            (Some("org.freedesktop.DBus"), Some("NameOwnerChanged")) => {
                if let Ok((_name, old, new)) = msg.body().deserialize::<(String, String, String)>() {
                    if !new.is_empty() {
                        let pid = pid_of(&new);
                        cache.insert(new, (pid, Instant::now() + ttl));
                    } else if !old.is_empty() {
                        cache.remove(&old);
                    }
                }
            }
            (Some("org.freedesktop.Notifications"), Some("Notify")) => {
                let sender = hdr.sender().map(|s| s.to_string());
                let process_id = sender.and_then(|s| match cache.get_mut(&s) {
                    Some(entry) => {
                        entry.1 = Instant::now() + ttl;
                        entry.0
                    }
                    None => {
                        let pid = pid_of(&s);
                        if pid.is_some() {
                            cache.insert(s, (pid, Instant::now() + ttl));
                        }
                        pid
                    }
                });
                let Ok(body) = msg.body().deserialize::<NotifyBody>() else { continue };
                let hints = body.6;
                let desktop_entry = hints.get("desktop-entry").and_then(|v| String::try_from(v.try_clone().ok()?).ok());
                let sender_pid = hints.get("sender-pid").and_then(|v| {
                    i64::try_from(v).ok().or_else(|| u32::try_from(v).ok().map(i64::from)).or_else(|| i32::try_from(v).ok().map(i64::from))
                });
                let data = NotificationData { process_id: process_id.map(i64::from).or(sender_pid), desktop_entry };
                if tx.send(Msg::Notification(Box::new(data))).is_err() {
                    return Ok(true);
                }
            }
            _ => {}
        }
    }
    Ok(false)
}
