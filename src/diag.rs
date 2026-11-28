use std::collections::HashMap;
use std::sync::Mutex;

use zbus::zvariant::Value;

/// Id of the notification currently showing config problems, 0 for none.
static SHOWN: Mutex<u32> = Mutex::new(0);

/// Shows `problems` in a desktop notification, replacing the previous one, or closes that
/// notification when there are none.
pub fn show(problems: Vec<String>) {
    for p in &problems {
        tracing::warn!("config: {p}");
    }
    std::thread::Builder::new()
        .name("diag".into())
        .spawn(move || {
            if let Err(e) = send(&problems) {
                tracing::warn!(%e, "could not show config problems");
            }
        })
        .ok();
}

fn send(problems: &[String]) -> zbus::Result<()> {
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if problems.is_empty() && *shown == 0 {
        return Ok(());
    }
    let conn = zbus::blocking::Connection::session()?;
    let dest = Some("org.freedesktop.Notifications");
    let path = "/org/freedesktop/Notifications";
    if problems.is_empty() {
        conn.call_method(dest, path, dest, "CloseNotification", &(*shown,))?;
        *shown = 0;
        return Ok(());
    }
    let summary = if problems.len() == 1 { "panel: 1 config problem".to_string() } else { format!("panel: {} config problems", problems.len()) };
    let body = problems.iter().map(|p| format!("• {}", crate::markup::escape(p))).collect::<Vec<_>>().join("\n");
    let hints: HashMap<&str, Value> = HashMap::from([("urgency", Value::U8(1))]);
    let reply = conn.call_method(dest, path, dest, "Notify", &("panel", *shown, "dialog-warning", summary, body, Vec::<&str>::new(), hints, -1i32))?;
    *shown = reply.body().deserialize()?;
    Ok(())
}
