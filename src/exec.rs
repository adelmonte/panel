use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};

/// The process group of a module's running command, so another thread can stop it.
/// Once stopped, any command started later is killed right away.
#[derive(Default)]
pub struct ChildSlot(Mutex<(Option<u32>, bool)>);

impl ChildSlot {
    fn lock(&self) -> MutexGuard<'_, (Option<u32>, bool)> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(&self, pid: u32) {
        let mut g = self.lock();
        if g.1 {
            kill_group(pid);
        }
        g.0 = Some(pid);
    }

    fn clear(&self) {
        self.lock().0 = None;
    }

    pub fn stop(&self) {
        let mut g = self.lock();
        g.1 = true;
        if let Some(pid) = g.0 {
            kill_group(pid);
        }
    }
}

fn base(cmd: &str, output: Option<&str>) -> Command {
    let mut c = Command::new("/bin/sh");
    c.arg("-c").arg(cmd);
    if let Some(o) = output.filter(|o| !o.is_empty()) {
        c.env("PANEL_OUTPUT_NAME", o);
        c.env("WAYBAR_OUTPUT_NAME", o);
    }
    unsafe {
        c.pre_exec(|| {
            libc::setpgid(0, 0);
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            Ok(())
        });
    }
    c
}

/// Fire-and-forget command; the child is reaped on a helper thread.
pub fn spawn(cmd: &str) {
    if cmd.is_empty() {
        return;
    }
    let mut c = base(cmd, None);
    c.stdin(Stdio::null());
    match c.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => tracing::error!(%e, cmd, "failed to spawn command"),
    }
}

/// Runs a command to completion, returning (exit code, stdout).
pub fn run(cmd: &str, output: Option<&str>, child_slot: &ChildSlot) -> (i32, String) {
    let mut c = base(cmd, output);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            tracing::error!(%e, cmd, "failed to run command");
            return (-1, String::new());
        }
    };
    child_slot.set(child.id());
    let mut out = Vec::new();
    if let Some(mut so) = child.stdout.take() {
        let _ = so.read_to_end(&mut out);
    }
    child_slot.clear();
    let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
    (code, String::from_utf8_lossy(&out).into_owned())
}

/// Starts a long running command and calls `on_line` for each stdout line.
/// Returns the exit code when the stream ends.
pub fn stream(cmd: &str, output: Option<&str>, child_slot: &ChildSlot, mut on_line: impl FnMut(String) -> bool) -> i32 {
    let mut c = base(cmd, output);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    let mut child: Child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            tracing::error!(%e, cmd, "failed to spawn command");
            return -1;
        }
    };
    child_slot.set(child.id());
    if let Some(out) = child.stdout.take() {
        let mut r = BufReader::new(out);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match r.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    while buf.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                        buf.pop();
                    }
                    if !on_line(String::from_utf8_lossy(&buf).into_owned()) {
                        kill_group(child.id());
                        break;
                    }
                }
            }
        }
    }
    child_slot.clear();
    child.wait().ok().and_then(|s| s.code()).unwrap_or(-1)
}

pub fn kill_group(pid: u32) {
    unsafe {
        libc::killpg(pid as i32, libc::SIGTERM);
    }
}
