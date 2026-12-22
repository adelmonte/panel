use std::collections::HashMap;
use std::io::Read;
use std::time::Duration;

use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::MatchRule;

use crate::modules::{Msg, Sender};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Controller {
    pub path: String,
    pub address: String,
    pub address_type: String,
    pub alias: String,
    pub powered: bool,
    pub discoverable: bool,
    pub pairable: bool,
    pub discovering: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Device {
    pub path: String,
    pub adapter: String,
    pub address: String,
    pub address_type: String,
    pub alias: String,
    pub connected: bool,
    pub battery: Option<u8>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BtState {
    pub controllers: Vec<Controller>,
    pub devices: Vec<Device>,
    pub bt_rfkill: bool,
    pub wlan_rfkill: bool,
}

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;
type Update = Box<dyn FnOnce(&mut BtState) + Send>;
type UpdateTx = std::sync::mpsc::Sender<Update>;

fn s(props: &HashMap<String, OwnedValue>, k: &str) -> String {
    props.get(k).and_then(|v| String::try_from(v.try_clone().ok()?).ok()).unwrap_or_default()
}

fn b(props: &HashMap<String, OwnedValue>, k: &str) -> bool {
    props.get(k).and_then(|v| bool::try_from(v).ok()).unwrap_or(false)
}

fn path(props: &HashMap<String, OwnedValue>, k: &str) -> String {
    props
        .get(k)
        .and_then(|v| OwnedObjectPath::try_from(v.try_clone().ok()?).ok())
        .map(|p| p.to_string())
        .unwrap_or_default()
}

fn snapshot(conn: &Connection) -> zbus::Result<(Vec<Controller>, Vec<Device>)> {
    let proxy = Proxy::new(conn, "org.bluez", "/", "org.freedesktop.DBus.ObjectManager")?;
    let objects: Objects = proxy.call("GetManagedObjects", &())?;
    let mut paths: Vec<_> = objects.keys().cloned().collect();
    paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    let mut controllers = Vec::new();
    let mut devices = Vec::new();
    for p in paths {
        let ifaces = &objects[&p];
        if let Some(a) = ifaces.get("org.bluez.Adapter1") {
            controllers.push(Controller {
                path: p.to_string(),
                address: s(a, "Address"),
                address_type: s(a, "AddressType"),
                alias: s(a, "Alias"),
                powered: b(a, "Powered"),
                discoverable: b(a, "Discoverable"),
                pairable: b(a, "Pairable"),
                discovering: b(a, "Discovering"),
            });
        }
        if let Some(d) = ifaces.get("org.bluez.Device1") {
            let battery = ifaces.get("org.bluez.Battery1").and_then(|bat| bat.get("Percentage")).and_then(|v| u8::try_from(v).ok());
            devices.push(Device {
                path: p.to_string(),
                adapter: path(d, "Adapter"),
                address: s(d, "Address"),
                address_type: s(d, "AddressType"),
                alias: s(d, "Alias"),
                connected: b(d, "Connected"),
                battery,
            });
        }
    }
    Ok((controllers, devices))
}

pub fn start(tx: Sender) {
    let (state_tx, state_rx) = std::sync::mpsc::channel::<Update>();
    let rf_tx = state_tx.clone();
    let owner_tx = state_tx.clone();
    std::thread::Builder::new()
        .name("rfkill".into())
        .spawn(move || rfkill_loop(rf_tx))
        .ok();
    let dbus_tx = state_tx;
    std::thread::Builder::new()
        .name("bluez".into())
        .spawn(move || loop {
            if let Err(e) = bluez_loop(&dbus_tx) {
                tracing::warn!(%e, "bluez monitor error");
            }
            std::thread::sleep(Duration::from_secs(5));
        })
        .ok();
    std::thread::Builder::new()
        .name("bluez-owner".into())
        .spawn(move || loop {
            if let Err(e) = owner_loop(&owner_tx) {
                tracing::warn!(%e, "bluez owner monitor error");
            }
            std::thread::sleep(Duration::from_secs(5));
        })
        .ok();
    std::thread::Builder::new()
        .name("bt-state".into())
        .spawn(move || {
            let mut st = BtState::default();
            let mut last: Option<BtState> = None;
            while let Ok(f) = state_rx.recv() {
                f(&mut st);
                while let Ok(f) = state_rx.recv_timeout(Duration::from_millis(30)) {
                    f(&mut st);
                }
                if last.as_ref() != Some(&st) {
                    last = Some(st.clone());
                    if tx.send(Msg::Bluetooth(st.clone())).is_err() {
                        return;
                    }
                }
            }
        })
        .ok();
}

fn push(conn: &Connection, out: &UpdateTx) -> zbus::Result<()> {
    let (c, d) = snapshot(conn)?;
    let _ = out.send(Box::new(move |st: &mut BtState| {
        st.controllers = c;
        st.devices = d;
    }));
    Ok(())
}

fn bluez_loop(out: &UpdateTx) -> zbus::Result<()> {
    let conn = Connection::system()?;
    let rule = MatchRule::builder().msg_type(zbus::message::Type::Signal).sender("org.bluez")?.build();
    let iter = MessageIterator::for_match_rule(rule, &conn, Some(64))?;
    push(&conn, out)?;
    for msg in iter {
        let _ = msg?;
        push(&conn, out)?;
    }
    Ok(())
}

/// Clears the state when bluetoothd exits (it sends no signal then) and reloads it when
/// bluetoothd comes back.
fn owner_loop(out: &UpdateTx) -> zbus::Result<()> {
    let conn = Connection::system()?;
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .arg(0, "org.bluez")?
        .build();
    for msg in MessageIterator::for_match_rule(rule, &conn, Some(16))? {
        let Ok((_, _, new)) = msg?.body().deserialize::<(String, String, String)>() else { continue };
        if new.is_empty() {
            let _ = out.send(Box::new(|st: &mut BtState| {
                st.controllers.clear();
                st.devices.clear();
            }));
        } else {
            std::thread::sleep(Duration::from_millis(500));
            let _ = push(&conn, out);
        }
    }
    Ok(())
}

fn rfkill_loop(out: UpdateTx) {
    let Ok(mut f) = std::fs::File::open("/dev/rfkill") else {
        tracing::info!("cannot open /dev/rfkill");
        return;
    };
    let mut buf = [0u8; 64];
    loop {
        let n = match f.read(&mut buf) {
            Ok(n) if n >= 8 => n,
            _ => return,
        };
        let _ = n;
        let ty = buf[4];
        let op = buf[5];
        let blocked = op != 1 && (buf[6] != 0 || buf[7] != 0);
        // RFKILL_OP_ADD = 0, RFKILL_OP_DEL = 1, RFKILL_OP_CHANGE = 2; type 1 = WLAN, 2 = BLUETOOTH.
        if op <= 2 {
            let r = match ty {
                1 => out.send(Box::new(move |st: &mut BtState| st.wlan_rfkill = blocked)),
                2 => out.send(Box::new(move |st: &mut BtState| st.bt_rfkill = blocked)),
                _ => Ok(()),
            };
            if r.is_err() {
                return;
            }
        }
    }
}
