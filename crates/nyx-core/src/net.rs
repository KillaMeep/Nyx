//! Network adapters (throughput, link speed, addresses) and the connection table: which process is
//! listening on or talking through which port.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Adapter {
    pub name: String,
    pub description: String,
    /// "Wi-Fi", "Ethernet", "Cellular" or "Network".
    pub kind: String,
    /// Bits per second the link negotiated, if reported.
    pub link_bps: u64,
    pub mac: String,
    pub ipv4: Vec<String>,
    pub ipv6: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NetReading {
    /// Bytes per second received and sent.
    pub rx: f64,
    pub tx: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conn {
    pub tcp: bool,
    pub local_addr: String,
    pub local_port: u16,
    pub remote_addr: String,
    pub remote_port: u16,
    /// "Listening", "Established", "Time wait" … ; "" for UDP.
    pub state: &'static str,
    pub pid: u32,
}

#[allow(dead_code)]
fn tcp_state(s: u32) -> &'static str {
    // Windows MIB_TCP_STATE numbering
    match s {
        1 => "Closed",
        2 => "Listening",
        3 => "SYN sent",
        4 => "SYN received",
        5 => "Established",
        6 => "FIN wait 1",
        7 => "FIN wait 2",
        8 => "Close wait",
        9 => "Closing",
        10 => "Last ACK",
        11 => "Time wait",
        _ => "Closing",
    }
}

#[allow(dead_code)]
fn mac_text(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join("-")
}

pub use imp::Network;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::time::Instant;
    use windows_sys::Win32::NetworkManagement::IpHelper::*;

    struct Prev {
        index: u32,
        rx: u64,
        tx: u64,
    }

    pub struct Network {
        pub adapters: Vec<Adapter>,
        prev: Vec<Prev>,
        at: Instant,
        listed_at: Instant,
    }

    fn wide(s: &[u16]) -> String {
        String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
    }

    /// Rows of the interface table that are real, connected hardware.
    fn rows(f: &mut dyn FnMut(&MIB_IF_ROW2)) {
        let mut t: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if unsafe { GetIfTable2(&mut t) } != 0 || t.is_null() {
            return;
        }
        let n = unsafe { (*t).NumEntries } as usize;
        let rows = unsafe { std::slice::from_raw_parts((*t).Table.as_ptr(), n) };
        for r in rows {
            let flags = r.InterfaceAndOperStatusFlags._bitfield;
            let hardware = flags & 1 != 0;
            let filter = flags & 2 != 0;
            if r.Type == 24 || !hardware || filter || r.OperStatus != 1 {
                continue; // loopback, virtual, filter drivers and disconnected adapters
            }
            f(r);
        }
        unsafe { FreeMibTable(t.cast()) };
    }

    fn addresses() -> Vec<(u32, String, bool)> {
        let mut out = Vec::new();
        let mut t: *mut MIB_UNICASTIPADDRESS_TABLE = std::ptr::null_mut();
        if unsafe { GetUnicastIpAddressTable(0, &mut t) } != 0 || t.is_null() {
            return out;
        }
        let n = unsafe { (*t).NumEntries } as usize;
        for r in unsafe { std::slice::from_raw_parts((*t).Table.as_ptr(), n) } {
            let raw = unsafe { std::slice::from_raw_parts((&r.Address as *const _) as *const u8, 28) };
            let family = u16::from_ne_bytes([raw[0], raw[1]]);
            if family == 2 {
                out.push((r.InterfaceIndex, Ipv4Addr::new(raw[4], raw[5], raw[6], raw[7]).to_string(), false));
            } else if family == 23 {
                let mut b = [0u8; 16];
                b.copy_from_slice(&raw[8..24]);
                out.push((r.InterfaceIndex, Ipv6Addr::from(b).to_string(), true));
            }
        }
        unsafe { FreeMibTable(t.cast()) };
        out
    }

    impl Network {
        pub fn new() -> Self {
            let mut s = Self { adapters: Vec::new(), prev: Vec::new(), at: Instant::now(), listed_at: Instant::now() };
            s.relist();
            s
        }

        fn relist(&mut self) {
            let addrs = addresses();
            let mut adapters = Vec::new();
            let mut prev = Vec::new();
            rows(&mut |r| {
                let kind = match r.Type {
                    71 => "Wi-Fi",
                    6 => "Ethernet",
                    243 | 244 => "Cellular",
                    _ => "Network",
                };
                adapters.push(Adapter {
                    name: wide(&r.Alias),
                    description: wide(&r.Description),
                    kind: kind.into(),
                    link_bps: r.ReceiveLinkSpeed.max(r.TransmitLinkSpeed),
                    mac: mac_text(&r.PhysicalAddress[..(r.PhysicalAddressLength as usize).min(32)]),
                    ipv4: addrs.iter().filter(|a| a.0 == r.InterfaceIndex && !a.2).map(|a| a.1.clone()).collect(),
                    ipv6: addrs.iter().filter(|a| a.0 == r.InterfaceIndex && a.2).map(|a| a.1.clone()).collect(),
                });
                let old = self.prev.iter().find(|p| p.index == r.InterfaceIndex);
                prev.push(Prev { index: r.InterfaceIndex, rx: old.map(|p| p.rx).unwrap_or(r.InOctets), tx: old.map(|p| p.tx).unwrap_or(r.OutOctets) });
            });
            self.adapters = adapters;
            self.prev = prev;
            self.listed_at = Instant::now();
        }

        /// Adapters come and go (Wi-Fi drops, a cable is plugged in); the list is rebuilt every five seconds.
        /// Returns true when it changed.
        pub fn maybe_relist(&mut self) -> bool {
            if self.listed_at.elapsed().as_secs() < 5 {
                return false;
            }
            let before = self.adapters.clone();
            self.relist();
            before != self.adapters
        }

        pub fn read(&mut self) -> Vec<NetReading> {
            let now = Instant::now();
            let wall = now.duration_since(self.at).as_secs_f64().max(1e-3);
            self.at = now;
            let mut out = vec![NetReading::default(); self.prev.len()];
            let prev = &mut self.prev;
            rows(&mut |r| {
                if let Some(i) = prev.iter().position(|p| p.index == r.InterfaceIndex) {
                    let p = &mut prev[i];
                    out[i] = NetReading { rx: r.InOctets.saturating_sub(p.rx) as f64 / wall, tx: r.OutOctets.saturating_sub(p.tx) as f64 / wall };
                    p.rx = r.InOctets;
                    p.tx = r.OutOctets;
                }
            });
            out
        }

        pub fn connections(&mut self) -> Vec<Conn> {
            let mut out = Vec::new();
            fn table(f: impl Fn(*mut core::ffi::c_void, *mut u32) -> u32) -> Vec<u8> {
                let mut size = 0u32;
                f(std::ptr::null_mut(), &mut size);
                for _ in 0..4 {
                    let mut buf = vec![0u8; size as usize + 4096];
                    size = buf.len() as u32;
                    if f(buf.as_mut_ptr().cast(), &mut size) == 0 {
                        return buf;
                    }
                }
                Vec::new()
            }
            let port = |p: u32| u16::from_be(p as u16);
            let v4 = |a: u32| Ipv4Addr::from(a.to_ne_bytes()).to_string();
            let v6 = |a: [u8; 16]| Ipv6Addr::from(a).to_string();
            for (af, tcp) in [(2u32, true), (23, true), (2, false), (23, false)] {
                let buf = if tcp {
                    table(|p, s| unsafe { GetExtendedTcpTable(p, s, 0, af, TCP_TABLE_OWNER_PID_ALL, 0) })
                } else {
                    table(|p, s| unsafe { GetExtendedUdpTable(p, s, 0, af, UDP_TABLE_OWNER_PID, 0) })
                };
                if buf.len() < 4 {
                    continue;
                }
                let n = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
                // rows start after the count, aligned to 4 bytes
                let rows = unsafe { buf.as_ptr().add(4) };
                match (af, tcp) {
                    (2, true) => {
                        for r in unsafe { std::slice::from_raw_parts(rows as *const MIB_TCPROW_OWNER_PID, n) } {
                            out.push(Conn { tcp: true, local_addr: v4(r.dwLocalAddr), local_port: port(r.dwLocalPort), remote_addr: v4(r.dwRemoteAddr), remote_port: port(r.dwRemotePort), state: tcp_state(r.dwState), pid: r.dwOwningPid });
                        }
                    }
                    (_, true) => {
                        for r in unsafe { std::slice::from_raw_parts(rows as *const MIB_TCP6ROW_OWNER_PID, n) } {
                            out.push(Conn { tcp: true, local_addr: v6(r.ucLocalAddr), local_port: port(r.dwLocalPort), remote_addr: v6(r.ucRemoteAddr), remote_port: port(r.dwRemotePort), state: tcp_state(r.dwState), pid: r.dwOwningPid });
                        }
                    }
                    (2, false) => {
                        for r in unsafe { std::slice::from_raw_parts(rows as *const MIB_UDPROW_OWNER_PID, n) } {
                            out.push(Conn { tcp: false, local_addr: v4(r.dwLocalAddr), local_port: port(r.dwLocalPort), remote_addr: String::new(), remote_port: 0, state: "", pid: r.dwOwningPid });
                        }
                    }
                    _ => {
                        for r in unsafe { std::slice::from_raw_parts(rows as *const MIB_UDP6ROW_OWNER_PID, n) } {
                            out.push(Conn { tcp: false, local_addr: v6(r.ucLocalAddr), local_port: port(r.dwLocalPort), remote_addr: String::new(), remote_port: 0, state: "", pid: r.dwOwningPid });
                        }
                    }
                }
            }
            out
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::time::Instant;

    pub struct Network {
        pub adapters: Vec<Adapter>,
        names: Vec<String>,
        prev: Vec<(u64, u64)>,
        at: Instant,
        listed_at: Instant,
    }

    fn counters() -> HashMap<String, (u64, u64)> {
        let mut m = HashMap::new();
        for line in fs::read_to_string("/proc/net/dev").unwrap_or_default().lines().skip(2) {
            let Some((name, rest)) = line.split_once(':') else { continue };
            let f: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            if f.len() >= 9 {
                m.insert(name.trim().to_string(), (f[0], f[8]));
            }
        }
        m
    }

    fn addrs() -> Vec<(String, String, bool)> {
        let mut out = Vec::new();
        let mut ifa: *mut libc::ifaddrs = std::ptr::null_mut();
        if unsafe { libc::getifaddrs(&mut ifa) } != 0 {
            return out;
        }
        let mut p = ifa;
        while !p.is_null() {
            let a = unsafe { &*p };
            if !a.ifa_addr.is_null() {
                let name = unsafe { std::ffi::CStr::from_ptr(a.ifa_name) }.to_string_lossy().into_owned();
                let fam = unsafe { (*a.ifa_addr).sa_family } as i32;
                if fam == libc::AF_INET {
                    let s = unsafe { &*(a.ifa_addr as *const libc::sockaddr_in) };
                    out.push((name, Ipv4Addr::from(u32::from_be(s.sin_addr.s_addr)).to_string(), false));
                } else if fam == libc::AF_INET6 {
                    let s = unsafe { &*(a.ifa_addr as *const libc::sockaddr_in6) };
                    out.push((name, Ipv6Addr::from(s.sin6_addr.s6_addr).to_string(), true));
                }
            }
            p = a.ifa_next;
        }
        unsafe { libc::freeifaddrs(ifa) };
        out
    }

    impl Network {
        pub fn new() -> Self {
            let mut s = Self { adapters: Vec::new(), names: Vec::new(), prev: Vec::new(), at: Instant::now(), listed_at: Instant::now() };
            s.relist();
            s
        }

        fn relist(&mut self) {
            let c = counters();
            let ad = addrs();
            let mut names: Vec<String> = c
                .keys()
                .filter(|n| {
                    let base = format!("/sys/class/net/{n}");
                    *n != "lo"
                        && std::path::Path::new(&format!("{base}/device")).exists()
                        && fs::read_to_string(format!("{base}/operstate")).map(|s| s.trim() == "up").unwrap_or(false)
                })
                .cloned()
                .collect();
            names.sort();
            self.adapters = names
                .iter()
                .map(|n| {
                    let base = format!("/sys/class/net/{n}");
                    let wifi = std::path::Path::new(&format!("{base}/wireless")).exists() || std::path::Path::new(&format!("{base}/phy80211")).exists();
                    let speed: i64 = fs::read_to_string(format!("{base}/speed")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
                    Adapter {
                        name: n.clone(),
                        description: fs::read_link(format!("{base}/device/driver")).ok().and_then(|p| p.file_name().map(|x| x.to_string_lossy().into_owned())).unwrap_or_default(),
                        kind: if wifi { "Wi-Fi".into() } else { "Ethernet".into() },
                        link_bps: if speed > 0 { speed as u64 * 1_000_000 } else { 0 },
                        mac: fs::read_to_string(format!("{base}/address")).map(|s| s.trim().to_uppercase().replace(':', "-")).unwrap_or_default(),
                        ipv4: ad.iter().filter(|a| &a.0 == n && !a.2).map(|a| a.1.clone()).collect(),
                        ipv6: ad.iter().filter(|a| &a.0 == n && a.2).map(|a| a.1.clone()).collect(),
                    }
                })
                .collect();
            self.prev = names.iter().map(|n| c.get(n).copied().unwrap_or_default()).collect();
            self.names = names;
            self.listed_at = Instant::now();
        }

        pub fn maybe_relist(&mut self) -> bool {
            if self.listed_at.elapsed().as_secs() < 5 {
                return false;
            }
            let before = self.adapters.clone();
            self.relist();
            before != self.adapters
        }

        pub fn read(&mut self) -> Vec<NetReading> {
            let now = Instant::now();
            let wall = now.duration_since(self.at).as_secs_f64().max(1e-3);
            self.at = now;
            let c = counters();
            self.names
                .iter()
                .zip(self.prev.iter_mut())
                .map(|(n, p)| {
                    let cur = c.get(n).copied().unwrap_or(*p);
                    let r = NetReading { rx: cur.0.saturating_sub(p.0) as f64 / wall, tx: cur.1.saturating_sub(p.1) as f64 / wall };
                    *p = cur;
                    r
                })
                .collect()
        }

        pub fn connections(&mut self) -> Vec<Conn> {
            // socket inode -> owning pid
            let mut owner: HashMap<u64, u32> = HashMap::new();
            if let Ok(d) = fs::read_dir("/proc") {
                for e in d.flatten() {
                    let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
                    let Ok(fds) = fs::read_dir(e.path().join("fd")) else { continue };
                    for fd in fds.flatten() {
                        if let Ok(t) = fs::read_link(fd.path()) {
                            let t = t.to_string_lossy();
                            if let Some(i) = t.strip_prefix("socket:[").and_then(|s| s.strip_suffix(']')).and_then(|s| s.parse().ok()) {
                                owner.insert(i, pid);
                            }
                        }
                    }
                }
            }
            let hexport = |s: &str| u16::from_str_radix(s, 16).unwrap_or(0);
            let addr = |s: &str| -> String {
                if s.len() == 8 {
                    Ipv4Addr::from(u32::from_str_radix(s, 16).unwrap_or(0).to_le_bytes()).to_string()
                } else {
                    let mut b = [0u8; 16];
                    for w in 0..4 {
                        let v = u32::from_str_radix(&s[w * 8..w * 8 + 8], 16).unwrap_or(0).to_le_bytes();
                        b[w * 4..w * 4 + 4].copy_from_slice(&v);
                    }
                    Ipv6Addr::from(b).to_string()
                }
            };
            let linux_state = |s: u32| match s {
                1 => "Established",
                2 => "SYN sent",
                3 => "SYN received",
                4 => "FIN wait 1",
                5 => "FIN wait 2",
                6 => "Time wait",
                7 => "Closed",
                8 => "Close wait",
                9 => "Last ACK",
                10 => "Listening",
                _ => "Closing",
            };
            let mut out = Vec::new();
            for (file, tcp) in [("/proc/net/tcp", true), ("/proc/net/tcp6", true), ("/proc/net/udp", false), ("/proc/net/udp6", false)] {
                for line in fs::read_to_string(file).unwrap_or_default().lines().skip(1) {
                    let f: Vec<&str> = line.split_whitespace().collect();
                    if f.len() < 10 {
                        continue;
                    }
                    let (Some((la, lp)), Some((ra, rp))) = (f[1].split_once(':'), f[2].split_once(':')) else { continue };
                    let st = u32::from_str_radix(f[3], 16).unwrap_or(0);
                    let inode: u64 = f[9].parse().unwrap_or(0);
                    out.push(Conn {
                        tcp,
                        local_addr: addr(la),
                        local_port: hexport(lp),
                        remote_addr: if tcp { addr(ra) } else { String::new() },
                        remote_port: if tcp { hexport(rp) } else { 0 },
                        state: if tcp { linux_state(st) } else { "" },
                        pid: owner.get(&inode).copied().unwrap_or(0),
                    });
                }
            }
            out
        }
    }
}
