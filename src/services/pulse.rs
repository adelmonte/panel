use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use libpulse_binding::callbacks::ListResult;
use libpulse_binding::context::subscribe::InterestMaskSet;
use libpulse_binding::context::{Context, FlagSet, State};
use libpulse_binding::mainloop::standard::{IterateResult, Mainloop};
use libpulse_binding::proplist::properties;
use libpulse_binding::volume::Volume;

use crate::modules::{Msg, Sender};

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub name: String,
    pub description: String,
    /// Volume as a fraction of 100% (PA's "cubic" scale, same as wpctl).
    pub volume: f64,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SinkInput {
    pub index: u32,
    pub muted: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PulseState {
    pub connected: bool,
    pub sink: Option<Node>,
    pub source: Option<Node>,
    /// Active port name and form factor of the default sink, lower case.
    pub sink_port: String,
    pub by_pid: HashMap<u32, Vec<SinkInput>>,
    pub by_name: HashMap<String, Vec<SinkInput>>,
}

#[derive(Default)]
struct Scratch {
    sink: Option<Node>,
    sink_port: String,
    source: Option<Node>,
    clients: HashMap<u32, u32>,
    inputs: Vec<(u32, Option<u32>, Option<u32>, bool)>,
    pending: i32,
}

pub fn start(tx: Sender) {
    std::thread::Builder::new()
        .name("pulse".into())
        .spawn(move || {
            let mut backoff = 1u64;
            loop {
                let started = Instant::now();
                match run(&tx) {
                    Ok(()) => return,
                    Err(e) => {
                        if tx.send(Msg::Pulse(PulseState::default())).is_err() {
                            return;
                        }
                        if started.elapsed() > Duration::from_secs(60) {
                            backoff = 1;
                        }
                        tracing::warn!(e, backoff, "PulseAudio connection lost, reconnecting");
                        std::thread::sleep(Duration::from_secs(backoff));
                        backoff = (backoff * 2).min(30);
                    }
                }
            }
        })
        .ok();
}

fn node_from(name: &str, desc: Option<&str>, vol: Volume, muted: bool) -> Node {
    Node {
        name: name.to_string(),
        description: desc.unwrap_or(name).to_string(),
        volume: vol.0 as f64 / Volume::NORMAL.0 as f64,
        muted,
    }
}

fn run(tx: &Sender) -> Result<(), &'static str> {
    let mut ml = Mainloop::new().ok_or("mainloop")?;
    let ctx = Rc::new(RefCell::new(Context::new(&ml, "panel").ok_or("context")?));
    ctx.borrow_mut().connect(None, FlagSet::NOFAIL, None).map_err(|_| "connect")?;
    loop {
        match ml.iterate(true) {
            IterateResult::Success(_) => {}
            _ => return Err("iterate"),
        }
        match ctx.borrow().get_state() {
            State::Ready => break,
            State::Failed | State::Terminated => return Err("context failed"),
            _ => {}
        }
    }
    tracing::info!("PulseAudio connected");
    let dirty = Rc::new(RefCell::new(true));
    {
        let d = dirty.clone();
        let mut c = ctx.borrow_mut();
        c.set_subscribe_callback(Some(Box::new(move |_, _, _| *d.borrow_mut() = true)));
        c.subscribe(
            InterestMaskSet::SINK | InterestMaskSet::SOURCE | InterestMaskSet::SERVER | InterestMaskSet::SINK_INPUT | InterestMaskSet::CLIENT,
            |_| {},
        );
    }
    let scratch = Rc::new(RefCell::new(Scratch::default()));
    let mut in_flight = false;
    let mut last: Option<PulseState> = None;
    loop {
        if *dirty.borrow() && !in_flight {
            *dirty.borrow_mut() = false;
            in_flight = true;
            *scratch.borrow_mut() = Scratch { pending: 3, ..Default::default() };
            let intro = ctx.borrow().introspect();
            let s = scratch.clone();
            let c2 = ctx.clone();
            intro.get_server_info(move |info| {
                let sink = info.default_sink_name.as_ref().map(|s| s.to_string());
                let source = info.default_source_name.as_ref().map(|s| s.to_string());
                let intro = c2.borrow().introspect();
                if let Some(name) = sink {
                    s.borrow_mut().pending += 1;
                    let s2 = s.clone();
                    intro.get_sink_info_by_name(&name, move |r| match r {
                        // The server's stand-in while there's no output device.
                        ListResult::Item(i) if i.name.as_deref() == Some("auto_null") => {}
                        ListResult::Item(i) => {
                            let mut sc = s2.borrow_mut();
                            sc.sink = Some(node_from(i.name.as_deref().unwrap_or(""), i.description.as_deref(), i.volume.avg(), i.mute));
                            let port = i.active_port.as_ref().and_then(|p| p.name.as_deref()).unwrap_or("");
                            let form = i.proplist.get_str(properties::DEVICE_FORM_FACTOR).unwrap_or_default();
                            sc.sink_port = format!("{port}{form}").to_lowercase();
                        }
                        _ => s2.borrow_mut().pending -= 1,
                    });
                }
                if let Some(name) = source {
                    s.borrow_mut().pending += 1;
                    let s2 = s.clone();
                    intro.get_source_info_by_name(&name, move |r| match r {
                        // An output's monitor is the default while there's no microphone.
                        ListResult::Item(i) if i.monitor_of_sink.is_some() => {}
                        ListResult::Item(i) => {
                            s2.borrow_mut().source = Some(node_from(
                                i.name.as_deref().unwrap_or(""),
                                i.description.as_deref(),
                                i.volume.avg(),
                                i.mute,
                            ))
                        }
                        _ => s2.borrow_mut().pending -= 1,
                    });
                }
                s.borrow_mut().pending -= 1;
            });
            let s = scratch.clone();
            intro.get_client_info_list(move |r| match r {
                ListResult::Item(info) => {
                    let pid = info
                        .proplist
                        .get_str(properties::APPLICATION_PROCESS_ID)
                        .or_else(|| info.proplist.get_str("pipewire.sec.pid"))
                        .and_then(|s| s.trim().parse::<u32>().ok());
                    if let Some(pid) = pid {
                        s.borrow_mut().clients.insert(info.index, pid);
                    }
                }
                _ => s.borrow_mut().pending -= 1,
            });
            let s = scratch.clone();
            intro.get_sink_input_info_list(move |r| match r {
                ListResult::Item(info) => {
                    if info.corked {
                        return;
                    }
                    if info.proplist.get_str(properties::MEDIA_ROLE).is_some_and(|r| matches!(r.trim(), "event" | "a11y")) {
                        return;
                    }
                    let pid = info.proplist.get_str(properties::APPLICATION_PROCESS_ID).and_then(|s| s.trim().parse::<u32>().ok());
                    s.borrow_mut().inputs.push((info.index, pid, info.client, info.mute));
                }
                _ => s.borrow_mut().pending -= 1,
            });
        }
        if in_flight && scratch.borrow().pending <= 0 {
            in_flight = false;
            let sc = std::mem::take(&mut *scratch.borrow_mut());
            let mut st = PulseState { connected: true, sink: sc.sink, source: sc.source, sink_port: sc.sink_port, ..Default::default() };
            for (index, pid, client, muted) in sc.inputs {
                let Some(pid) = pid.or_else(|| client.and_then(|c| sc.clients.get(&c).copied())) else { continue };
                let input = SinkInput { index, muted };
                if let Some(name) = read_process_name(pid) {
                    st.by_name.entry(name).or_default().push(input.clone());
                }
                let mut cur = pid;
                loop {
                    st.by_pid.entry(cur).or_default().push(input.clone());
                    match read_parent_pid(cur) {
                        Some(p) => cur = p,
                        None => break,
                    }
                }
            }
            if last.as_ref() != Some(&st) {
                last = Some(st.clone());
                if tx.send(Msg::Pulse(st)).is_err() {
                    return Ok(());
                }
            }
            continue;
        }
        match ml.iterate(true) {
            IterateResult::Success(_) => {}
            _ => return Err("iterate"),
        }
        if matches!(ctx.borrow().get_state(), State::Failed | State::Terminated) {
            return Err("context failed");
        }
    }
}

fn read_parent_pid(pid: u32) -> Option<u32> {
    let content = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("PPid:") {
            let ppid: u32 = rest.trim().parse().ok()?;
            return (ppid > 1).then_some(ppid);
        }
    }
    None
}

fn read_process_name(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).ok().map(|s| s.trim().to_lowercase())
}

/// Toggles mute on a set of sink inputs (all muted -> unmute, else mute).
pub fn toggle_sink_inputs(inputs: &[(u32, bool)]) {
    let target = if inputs.iter().all(|(_, m)| *m) { "0" } else { "1" };
    let cmds: Vec<String> = inputs.iter().map(|(i, _)| format!("pactl set-sink-input-mute {i} {target}")).collect();
    if !cmds.is_empty() {
        crate::exec::spawn(&cmds.join("; "));
    }
}
