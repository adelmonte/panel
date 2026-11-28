use std::ffi::CStr;
use std::time::Duration;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetState {
    pub ifname: String,
    pub ifindex: i32,
    pub carrier: bool,
    pub wireless: bool,
    pub ipaddr: String,
    pub ipaddr6: String,
    pub netmask: String,
    pub netmask6: String,
    pub cidr: i32,
    pub cidr6: i32,
    pub gwaddr: String,
    pub essid: String,
    pub bssid: String,
    pub signal_dbm: i32,
    pub signal_strength: u8,
    pub frequency: f64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub link_speed: u64,
}

fn read_sys(ifname: &str, file: &str) -> Option<String> {
    std::fs::read_to_string(format!("/sys/class/net/{ifname}/{file}")).ok().map(|s| s.trim().to_string())
}

fn ifindex(name: &str) -> i32 {
    read_sys(name, "ifindex").and_then(|s| s.parse().ok()).unwrap_or(-1)
}

/// Finds the interface carrying the default route (lowest metric) and its gateway, IPv4
/// first, then IPv6. With `only`, considers that interface's routes alone.
fn default_route(only: Option<&str>) -> Option<(String, String)> {
    let wanted = |dev: &str| only.is_none_or(|o| o == dev);
    let mut best: Option<(u32, String, String)> = None;
    if let Ok(src) = std::fs::read_to_string("/proc/net/route") {
        for line in src.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 8 || f[1] != "00000000" || f[7] != "00000000" || !wanted(f[0]) {
                continue;
            }
            let flags = u32::from_str_radix(f[3], 16).unwrap_or(0);
            if flags & 1 == 0 {
                continue;
            }
            let metric: u32 = f[6].parse().unwrap_or(0);
            let gw = u32::from_str_radix(f[2], 16).unwrap_or(0).to_le_bytes();
            let gw = format!("{}.{}.{}.{}", gw[0], gw[1], gw[2], gw[3]);
            if best.as_ref().is_none_or(|b| metric < b.0) {
                best = Some((metric, f[0].to_string(), gw));
            }
        }
    }
    if best.is_none()
        && let Ok(src) = std::fs::read_to_string("/proc/net/ipv6_route")
    {
        for line in src.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 10 || f[0] != "00000000000000000000000000000000" || f[1] != "00" || f[9] == "lo" || !wanted(f[9]) {
                continue;
            }
            let metric = u32::from_str_radix(f[5], 16).unwrap_or(u32::MAX);
            if best.as_ref().is_none_or(|b| metric < b.0) {
                let gw = u128::from_str_radix(f[4], 16).ok().filter(|g| *g != 0).map(|g| std::net::Ipv6Addr::from(g).to_string());
                best = Some((metric, f[9].to_string(), gw.unwrap_or_default()));
            }
        }
    }
    best.map(|(_, i, g)| (i, g))
}

/// waybar's wildcard match: `*` matches any run of characters.
fn wildcard_match(pattern: &str, name: &str) -> bool {
    let Some((head, rest)) = pattern.split_once('*') else { return pattern == name };
    let Some(mut name) = name.strip_prefix(head) else { return false };
    let mut parts: Vec<&str> = rest.split('*').collect();
    let tail = parts.pop().unwrap_or("");
    for p in parts {
        match name.find(p) {
            Some(i) => name = &name[i + p.len()..],
            None => return false,
        }
    }
    name.len() >= tail.len() && name.ends_with(tail)
}

/// Resolves a configured `interface`, which may contain `*`. Among several matches the one
/// carrying the default route wins, then one with a carrier, then the first by name.
fn resolve_interface(pattern: &str) -> Option<String> {
    if !pattern.contains('*') {
        return Some(pattern.to_string());
    }
    let mut names: Vec<String> = std::fs::read_dir("/sys/class/net")
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| wildcard_match(pattern, n))
        .collect();
    names.sort();
    if let Some((dev, _)) = default_route(None).filter(|(d, _)| names.contains(d)) {
        return Some(dev);
    }
    names.iter().find(|n| read_sys(n, "carrier").as_deref() == Some("1")).or(names.first()).cloned()
}

type Addr = (String, String, i32);

fn addresses(ifname: &str) -> (Option<Addr>, Option<Addr>) {
    let mut v4 = None;
    let mut v6 = None;
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 {
            return (None, None);
        }
        let mut cur = ifap;
        while !cur.is_null() {
            let ifa = &*cur;
            cur = ifa.ifa_next;
            if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
                continue;
            }
            if CStr::from_ptr(ifa.ifa_name).to_string_lossy() != ifname {
                continue;
            }
            let fam = (*ifa.ifa_addr).sa_family as i32;
            if fam == libc::AF_INET && v4.is_none() {
                let a = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                let ip = std::net::Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr));
                let (mask, prefix) = if ifa.ifa_netmask.is_null() {
                    (String::new(), 0)
                } else {
                    let m = &*(ifa.ifa_netmask as *const libc::sockaddr_in);
                    let mv = u32::from_be(m.sin_addr.s_addr);
                    (std::net::Ipv4Addr::from(mv).to_string(), mv.count_ones() as i32)
                };
                v4 = Some((ip.to_string(), mask, prefix));
            } else if fam == libc::AF_INET6 && v6.is_none() {
                let a = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                let ip = std::net::Ipv6Addr::from(a.sin6_addr.s6_addr);
                if ip.segments()[0] & 0xffc0 == 0xfe80 {
                    continue;
                }
                let (mask, prefix) = if ifa.ifa_netmask.is_null() {
                    (String::new(), 0)
                } else {
                    let m = &*(ifa.ifa_netmask as *const libc::sockaddr_in6);
                    let mb = m.sin6_addr.s6_addr;
                    (std::net::Ipv6Addr::from(mb).to_string(), mb.iter().map(|b| b.count_ones()).sum::<u32>() as i32)
                };
                v6 = Some((ip.to_string(), mask, prefix));
            }
        }
        libc::freeifaddrs(ifap);
    }
    (v4, v6)
}

// ---------------------------------------------------------------- netlink

const NLMSG_HDRLEN: usize = 16;
const GENL_HDRLEN: usize = 4;
const NLM_F_REQUEST: u16 = 1;
const NLM_F_DUMP: u16 = 0x300;
const NLMSG_DONE: u16 = 3;
const NLMSG_ERROR: u16 = 2;
const GENL_ID_CTRL: u16 = 16;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;
const NL80211_CMD_GET_SCAN: u8 = 32;
const NL80211_ATTR_IFINDEX: u16 = 3;
const NL80211_ATTR_BSS: u16 = 47;
const BSS_BSSID: u16 = 1;
const BSS_FREQUENCY: u16 = 2;
const BSS_IES: u16 = 6;
const BSS_SIGNAL_MBM: u16 = 7;
const BSS_STATUS: u16 = 9;

struct Nl {
    fd: i32,
    seq: u32,
}

impl Drop for Nl {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.fd);
        }
    }
}

fn align4(n: usize) -> usize {
    (n + 3) & !3
}

fn push_attr(buf: &mut Vec<u8>, ty: u16, data: &[u8]) {
    let len = 4 + data.len();
    buf.extend_from_slice(&(len as u16).to_ne_bytes());
    buf.extend_from_slice(&ty.to_ne_bytes());
    buf.extend_from_slice(data);
    buf.resize(align4(buf.len()), 0);
}

fn attrs(mut data: &[u8]) -> Vec<(u16, &[u8])> {
    let mut out = Vec::new();
    while data.len() >= 4 {
        let len = u16::from_ne_bytes([data[0], data[1]]) as usize;
        let ty = u16::from_ne_bytes([data[2], data[3]]) & 0x3fff;
        if len < 4 || len > data.len() {
            break;
        }
        out.push((ty, &data[4..len]));
        data = &data[align4(len).min(data.len())..];
    }
    out
}

impl Nl {
    fn open(proto: i32, groups: u32) -> Option<Nl> {
        unsafe {
            let fd = libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, proto);
            if fd < 0 {
                return None;
            }
            let mut addr: libc::sockaddr_nl = std::mem::zeroed();
            addr.nl_family = libc::AF_NETLINK as u16;
            addr.nl_groups = groups;
            if libc::bind(fd, &addr as *const _ as *const libc::sockaddr, std::mem::size_of::<libc::sockaddr_nl>() as u32) < 0 {
                libc::close(fd);
                return None;
            }
            let tv = libc::timeval { tv_sec: 2, tv_usec: 0 };
            libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVTIMEO, &tv as *const _ as *const libc::c_void, std::mem::size_of::<libc::timeval>() as u32);
            Some(Nl { fd, seq: 1 })
        }
    }

    /// Sends a generic netlink request and collects the payloads (after the genl header).
    fn genl(&mut self, family: u16, cmd: u8, flags: u16, payload: &[u8]) -> Vec<Vec<u8>> {
        self.seq += 1;
        let mut msg = Vec::with_capacity(64);
        let total = NLMSG_HDRLEN + GENL_HDRLEN + payload.len();
        msg.extend_from_slice(&(total as u32).to_ne_bytes());
        msg.extend_from_slice(&family.to_ne_bytes());
        msg.extend_from_slice(&(NLM_F_REQUEST | flags).to_ne_bytes());
        msg.extend_from_slice(&self.seq.to_ne_bytes());
        msg.extend_from_slice(&0u32.to_ne_bytes());
        msg.extend_from_slice(&[cmd, 1, 0, 0]);
        msg.extend_from_slice(payload);
        let mut out = Vec::new();
        unsafe {
            if libc::send(self.fd, msg.as_ptr() as *const libc::c_void, msg.len(), 0) < 0 {
                return out;
            }
        }
        let mut buf = vec![0u8; 65536];
        'outer: loop {
            let n = unsafe { libc::recv(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0) };
            if n <= 0 {
                break;
            }
            let mut data = &buf[..n as usize];
            while data.len() >= NLMSG_HDRLEN {
                let len = u32::from_ne_bytes(data[0..4].try_into().unwrap()) as usize;
                let ty = u16::from_ne_bytes([data[4], data[5]]);
                let mflags = u16::from_ne_bytes([data[6], data[7]]);
                if len < NLMSG_HDRLEN || len > data.len() {
                    break 'outer;
                }
                match ty {
                    NLMSG_DONE | NLMSG_ERROR => break 'outer,
                    _ => {
                        if len >= NLMSG_HDRLEN + GENL_HDRLEN {
                            out.push(data[NLMSG_HDRLEN + GENL_HDRLEN..len].to_vec());
                        }
                    }
                }
                if flags & NLM_F_DUMP == 0 && mflags & 2 == 0 {
                    break 'outer;
                }
                data = &data[align4(len).min(data.len())..];
            }
        }
        out
    }
}

fn nl80211_family(nl: &mut Nl) -> Option<u16> {
    let mut p = Vec::new();
    push_attr(&mut p, CTRL_ATTR_FAMILY_NAME, b"nl80211\0");
    let replies = nl.genl(GENL_ID_CTRL, CTRL_CMD_GETFAMILY, 0, &p);
    for r in replies {
        for (ty, d) in attrs(&r) {
            if ty == CTRL_ATTR_FAMILY_ID && d.len() >= 2 {
                return Some(u16::from_ne_bytes([d[0], d[1]]));
            }
        }
    }
    None
}

/// Takes network snapshots, keeping the nl80211 socket open between them.
#[derive(Default)]
pub struct Probe {
    genl: Option<(Nl, u16)>,
}

impl Probe {
    pub fn snapshot(&mut self, iface: Option<&str>) -> NetState {
        let mut st = NetState { ifindex: -1, ..Default::default() };
        let route = match iface {
            Some(pattern) => resolve_interface(pattern).map(|i| {
                let gw = default_route(Some(&i)).map(|(_, g)| g).unwrap_or_default();
                (i, gw)
            }),
            None => default_route(None),
        };
        let Some((ifname, gw)) = route else { return st };
        st.ifindex = ifindex(&ifname);
        if st.ifindex < 0 {
            return st;
        }
        st.gwaddr = gw;
        st.carrier = read_sys(&ifname, "carrier").as_deref() == Some("1");
        st.wireless = std::path::Path::new(&format!("/sys/class/net/{ifname}/wireless")).exists()
            || std::path::Path::new(&format!("/sys/class/net/{ifname}/phy80211")).exists();
        let (v4, v6) = addresses(&ifname);
        if let Some((ip, mask, cidr)) = v4 {
            st.ipaddr = ip;
            st.netmask = mask;
            st.cidr = cidr;
        }
        if let Some((ip, mask, cidr)) = v6 {
            st.ipaddr6 = ip;
            st.netmask6 = mask;
            st.cidr6 = cidr;
        }
        st.rx_bytes = read_sys(&ifname, "statistics/rx_bytes").and_then(|s| s.parse().ok()).unwrap_or(0);
        st.tx_bytes = read_sys(&ifname, "statistics/tx_bytes").and_then(|s| s.parse().ok()).unwrap_or(0);
        st.link_speed = read_sys(&ifname, "speed").and_then(|s| s.parse::<i64>().ok()).filter(|v| *v > 0).unwrap_or(0) as u64;
        st.ifname = ifname;
        if st.wireless && st.carrier {
            self.wifi_info(&mut st);
        }
        st
    }

    fn wifi_info(&mut self, st: &mut NetState) {
        if self.genl.is_none() {
            let Some(mut nl) = Nl::open(libc::NETLINK_GENERIC, 0) else { return };
            let Some(fam) = nl80211_family(&mut nl) else { return };
            self.genl = Some((nl, fam));
        }
        let Some((nl, fam)) = &mut self.genl else { return };
        let replies = wifi_scan(nl, *fam, st.ifindex);
        // An empty dump may mean a timed out request; start afresh next time.
        if replies.is_empty() {
            self.genl = None;
        }
        apply_scan(st, &replies);
    }
}

fn wifi_scan(nl: &mut Nl, fam: u16, ifindex: i32) -> Vec<Vec<u8>> {
    let mut p = Vec::new();
    push_attr(&mut p, NL80211_ATTR_IFINDEX, &(ifindex as u32).to_ne_bytes());
    nl.genl(fam, NL80211_CMD_GET_SCAN, NLM_F_DUMP, &p)
}

fn apply_scan(st: &mut NetState, replies: &[Vec<u8>]) {
    for r in replies {
        for (ty, d) in attrs(r) {
            if ty != NL80211_ATTR_BSS {
                continue;
            }
            let bss = attrs(d);
            let get = |t: u16| bss.iter().find(|(x, _)| *x == t).map(|(_, v)| *v);
            let status = get(BSS_STATUS).filter(|v| v.len() >= 4).map(|v| u32::from_ne_bytes(v[..4].try_into().unwrap()));
            // ASSOCIATED = 1, IBSS_JOINED = 2, AUTHENTICATED = 0
            if !matches!(status, Some(0..=2)) {
                continue;
            }
            if let Some(ies) = get(BSS_IES) {
                let mut i = 0;
                while i + 2 <= ies.len() {
                    let len = ies[i + 1] as usize;
                    if i + 2 + len > ies.len() {
                        break;
                    }
                    if ies[i] == 0 {
                        let ssid = String::from_utf8_lossy(&ies[i + 2..i + 2 + len]).replace(['\n', '\r'], " ");
                        st.essid = crate::markup::escape(&ssid);
                        break;
                    }
                    i += 2 + len;
                }
            }
            if let Some(v) = get(BSS_SIGNAL_MBM).filter(|v| v.len() >= 4) {
                let dbm = i32::from_ne_bytes(v[..4].try_into().unwrap()) / 100;
                st.signal_dbm = dbm;
                // Hardware usually works between -90 and -20 dBm; map that range to 0-100%.
                st.signal_strength = (100.0 - 100.0 * ((-20 - dbm.clamp(-90, -20)) as f32 / 70.0)).round() as u8;
            }
            if let Some(v) = get(BSS_FREQUENCY).filter(|v| v.len() >= 4) {
                st.frequency = u32::from_ne_bytes(v[..4].try_into().unwrap()) as f64 / 1000.0;
            }
            if let Some(v) = get(BSS_BSSID).filter(|v| v.len() == 6) {
                st.bssid = format!("{:x}:{:x}:{:x}:{:x}:{:x}:{:x}", v[0], v[1], v[2], v[3], v[4], v[5]);
            }
            return;
        }
    }
}

/// Calls `on_change` with a fresh snapshot every `interval` and on rtnetlink events.
pub fn watch(iface: Option<String>, interval: Duration, mut on_change: impl FnMut(NetState) -> bool) {
    // RTMGRP_LINK | RTMGRP_IPV4_IFADDR | RTMGRP_IPV4_ROUTE | RTMGRP_IPV6_IFADDR | RTMGRP_IPV6_ROUTE
    let events = Nl::open(libc::NETLINK_ROUTE, 0x1 | 0x10 | 0x40 | 0x100 | 0x400);
    let mut buf = vec![0u8; 16384];
    let mut next_tick = std::time::Instant::now();
    let mut probe = Probe::default();
    loop {
        if !on_change(probe.snapshot(iface.as_deref())) {
            return;
        }
        next_tick += interval;
        let now = std::time::Instant::now();
        if next_tick < now {
            next_tick = now + interval;
        }
        loop {
            let wait = next_tick.saturating_duration_since(std::time::Instant::now());
            if wait.is_zero() {
                break;
            }
            match &events {
                Some(nl) => {
                    let mut pfd = libc::pollfd { fd: nl.fd, events: libc::POLLIN, revents: 0 };
                    let r = unsafe { libc::poll(&mut pfd, 1, wait.as_millis().min(i32::MAX as u128) as i32) };
                    if r > 0 {
                        unsafe {
                            libc::recv(nl.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), libc::MSG_DONTWAIT);
                        }
                        // Let bursts settle before taking the snapshot.
                        std::thread::sleep(Duration::from_millis(50));
                        while unsafe { libc::recv(nl.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), libc::MSG_DONTWAIT) } > 0 {}
                        if !on_change(probe.snapshot(iface.as_deref())) {
                            return;
                        }
                    }
                }
                None => std::thread::sleep(wait),
            }
        }
    }
}
