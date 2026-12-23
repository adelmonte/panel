//! Directory watches, a wake-up handle and a wall-clock timer, so watcher threads sleep until
//! something happens.

use std::collections::HashMap;
use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn owned(fd: RawFd) -> io::Result<OwnedFd> {
    if fd < 0 { Err(io::Error::last_os_error()) } else { Ok(unsafe { OwnedFd::from_raw_fd(fd) }) }
}

/// Wakes a thread blocked in [`wait`]. Clones share the same handle.
#[derive(Clone)]
pub struct Waker {
    fd: Arc<OwnedFd>,
    stopped: Arc<AtomicBool>,
}

impl Waker {
    pub fn new() -> io::Result<Waker> {
        let fd = owned(unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) })?;
        Ok(Waker { fd: Arc::new(fd), stopped: Arc::default() })
    }

    pub fn wake(&self) {
        let one = 1u64;
        unsafe { libc::write(self.fd.as_raw_fd(), &one as *const u64 as *const _, 8) };
    }

    /// Asks the thread to finish.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.wake();
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn clear(&self) {
        let mut n = 0u64;
        unsafe { libc::read(self.fd.as_raw_fd(), &mut n as *mut u64 as *mut _, 8) };
    }
}

/// A timer on the wall clock. Unlike `Instant` it counts time spent suspended, so it fires right
/// after a resume, and it also fires when the clock is set.
pub struct WallTimer(OwnedFd);

impl WallTimer {
    pub fn new() -> io::Result<WallTimer> {
        owned(unsafe { libc::timerfd_create(libc::CLOCK_REALTIME, libc::TFD_CLOEXEC | libc::TFD_NONBLOCK) }).map(WallTimer)
    }

    pub fn fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }

    /// Fires once the wall clock reads `unix_secs`.
    pub fn set(&self, unix_secs: i64) {
        let at = libc::itimerspec {
            it_interval: libc::timespec { tv_sec: 0, tv_nsec: 0 },
            it_value: libc::timespec { tv_sec: unix_secs, tv_nsec: 0 },
        };
        let mut n = 0u64;
        unsafe { libc::read(self.0.as_raw_fd(), &mut n as *mut u64 as *mut _, 8) };
        let flags = libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET;
        unsafe { libc::timerfd_settime(self.0.as_raw_fd(), flags, &at, std::ptr::null_mut()) };
    }
}

pub struct Woken {
    /// `wake` or `stop` was called.
    pub waker: bool,
    /// The descriptor has something to read.
    pub fd: bool,
}

/// Blocks until `waker` is used, `fd` is readable or `timeout_ms` passes (-1 waits for ever).
pub fn wait(waker: &Waker, fd: Option<RawFd>, timeout_ms: i32) -> Woken {
    let mut p = [
        libc::pollfd { fd: waker.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: fd.unwrap_or(-1), events: libc::POLLIN, revents: 0 },
    ];
    let n = unsafe { libc::poll(p.as_mut_ptr(), 2, timeout_ms) };
    let woken = Woken { waker: n > 0 && p[0].revents != 0, fd: n > 0 && p[1].revents != 0 };
    if woken.waker {
        waker.clear();
    }
    woken
}

/// Watches the directories holding a set of files, which also catches files that are created
/// later or replaced by a rename.
pub struct DirWatch {
    fd: OwnedFd,
    dirs: HashMap<i32, PathBuf>,
}

impl DirWatch {
    pub fn new<'a>(files: impl IntoIterator<Item = &'a Path>) -> io::Result<DirWatch> {
        let fd = owned(unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) })?;
        let mut w = DirWatch { fd, dirs: HashMap::new() };
        let mask = libc::IN_CREATE
            | libc::IN_CLOSE_WRITE
            | libc::IN_MODIFY
            | libc::IN_DELETE
            | libc::IN_MOVED_TO
            | libc::IN_MOVED_FROM;
        for f in files {
            let dir = f.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
            let Ok(c) = CString::new(dir.as_os_str().as_bytes()) else { continue };
            let wd = unsafe { libc::inotify_add_watch(w.fd.as_raw_fd(), c.as_ptr(), mask) };
            if wd < 0 {
                tracing::warn!(dir = %dir.display(), "cannot watch directory");
            } else {
                w.dirs.insert(wd, dir.to_path_buf());
            }
        }
        Ok(w)
    }

    pub fn fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    /// The files named by the events waiting to be read. `None` means events were lost, so
    /// anything may have changed.
    pub fn read(&self) -> Option<Vec<PathBuf>> {
        let mut buf = [0u64; 1024];
        let mut out: Vec<PathBuf> = Vec::new();
        let hdr = std::mem::size_of::<libc::inotify_event>();
        loop {
            let n = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr() as *mut _, std::mem::size_of_val(&buf)) };
            if n <= 0 {
                return Some(out);
            }
            let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, n as usize) };
            let mut off = 0;
            while off + hdr <= bytes.len() {
                let ev = unsafe { std::ptr::read_unaligned(bytes.as_ptr().add(off) as *const libc::inotify_event) };
                if ev.mask & libc::IN_Q_OVERFLOW != 0 {
                    return None;
                }
                let raw = &bytes[off + hdr..(off + hdr + ev.len as usize).min(bytes.len())];
                let name: OsString = OsStr::from_bytes(raw.split(|b| *b == 0).next().unwrap_or(&[])).into();
                if let Some(d) = self.dirs.get(&ev.wd) {
                    let p = d.join(name);
                    if !out.contains(&p) {
                        out.push(p);
                    }
                }
                off += hdr + ev.len as usize;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("panel-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn reports_writes_creations_and_renames() {
        let d = dir("inotify");
        let file = d.join("a.conf");
        let w = DirWatch::new([file.as_path()]).unwrap();
        let waker = Waker::new().unwrap();
        assert!(!wait(&waker, Some(w.fd()), 0).fd);
        std::fs::write(&file, "1").unwrap();
        assert!(wait(&waker, Some(w.fd()), 1000).fd);
        assert_eq!(w.read(), Some(vec![file.clone()]));
        std::fs::write(d.join("b.tmp"), "2").unwrap();
        std::fs::rename(d.join("b.tmp"), &file).unwrap();
        assert!(w.read().unwrap().contains(&file));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn wall_timer_fires_at_the_given_second() {
        let t = WallTimer::new().unwrap();
        let waker = Waker::new().unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        t.set(now + 3600);
        assert!(!wait(&waker, Some(t.fd()), 0).fd);
        t.set(now + 1);
        assert!(wait(&waker, Some(t.fd()), 3000).fd);
    }

    #[test]
    fn stop_wakes_a_waiting_thread() {
        let waker = Waker::new().unwrap();
        let other = waker.clone();
        let t = std::thread::spawn(move || {
            let w = wait(&other, None, 10_000);
            (w.waker, w.fd, other.is_stopped())
        });
        waker.stop();
        assert_eq!(t.join().unwrap(), (true, false, true));
        assert!(!wait(&waker, None, 0).waker);
    }
}
