//! Slow-changing facts about one network adapter: gateway, DNS servers, DHCP, MTU, traffic and
//! errors since startup, and for Wi-Fi the network, signal, channel and security. Read every few
//! seconds while the Network page is open.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wifi {
    /// empty when Windows withholds it (location access is off)
    pub ssid: String,
    /// 0 to 100
    pub signal: Option<u32>,
    pub rssi_dbm: Option<i32>,
    pub channel: Option<u32>,
    /// "Wi-Fi 6", "Wi-Fi 5" …
    pub standard: Option<String>,
    pub security: Option<String>,
    /// link rates in kilobits per second
    pub rx_kbps: Option<u32>,
    pub tx_kbps: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetDetail {
    pub gateways: Vec<String>,
    pub dns: Vec<String>,
    pub dhcp: Option<bool>,
    pub dns_suffix: String,
    pub mtu: Option<u32>,
    pub rx_total: Option<u64>,
    pub tx_total: Option<u64>,
    pub errors: Option<u64>,
    pub discards: Option<u64>,
    pub wifi: Option<Wifi>,
}

/// `name` is the adapter's friendly name, `description` its hardware description (as in `Adapter`).
pub fn details(name: &str, description: &str, wifi: bool) -> NetDetail {
    imp::details(name, description, wifi)
}

#[allow(dead_code)]
fn phy_name(p: u32) -> Option<&'static str> {
    Some(match p {
        4 => "Wi-Fi (802.11a)",
        5 => "Wi-Fi (802.11b)",
        6 => "Wi-Fi (802.11g)",
        7 => "Wi-Fi 4 (802.11n)",
        8 => "Wi-Fi 5 (802.11ac)",
        9 => "WiGig (802.11ad)",
        10 => "Wi-Fi 6 (802.11ax)",
        11 => "Wi-Fi 7 (802.11be)",
        _ => return None,
    })
}

#[allow(dead_code)]
fn auth_name(a: u32) -> Option<&'static str> {
    Some(match a {
        1 => "Open",
        2 => "Shared key",
        3 => "WPA-Enterprise",
        4 => "WPA-Personal",
        6 => "WPA2-Enterprise",
        7 => "WPA2-Personal",
        8 | 11 => "WPA3-Enterprise",
        9 => "WPA3-Personal",
        10 => "Enhanced Open",
        _ => return None,
    })
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use windows_sys::Win32::NetworkManagement::IpHelper::*;
    use windows_sys::Win32::Networking::WinSock::SOCKET_ADDRESS;

    #[link(name = "wlanapi")]
    unsafe extern "system" {
        fn WlanOpenHandle(version: u32, reserved: *mut c_void, negotiated: *mut u32, handle: *mut *mut c_void) -> u32;
        fn WlanCloseHandle(handle: *mut c_void, reserved: *mut c_void) -> u32;
        fn WlanEnumInterfaces(handle: *mut c_void, reserved: *mut c_void, list: *mut *mut u8) -> u32;
        fn WlanQueryInterface(handle: *mut c_void, guid: *const u8, op: u32, reserved: *mut c_void, size: *mut u32, data: *mut *mut u8, kind: *mut u32) -> u32;
        fn WlanFreeMemory(p: *mut c_void);
    }

    fn wstr(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        while unsafe { *p.add(n) } != 0 {
            n += 1;
        }
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
    }

    fn addr(a: &SOCKET_ADDRESS) -> Option<String> {
        if a.lpSockaddr.is_null() {
            return None;
        }
        let raw = unsafe { std::slice::from_raw_parts(a.lpSockaddr as *const u8, a.iSockaddrLength.max(0) as usize) };
        match u16::from_ne_bytes([*raw.first()?, *raw.get(1)?]) {
            2 if raw.len() >= 8 => Some(Ipv4Addr::new(raw[4], raw[5], raw[6], raw[7]).to_string()),
            23 if raw.len() >= 24 => {
                let mut b = [0u8; 16];
                b.copy_from_slice(&raw[8..24]);
                Some(Ipv6Addr::from(b).to_string())
            }
            _ => None,
        }
    }

    pub fn details(name: &str, description: &str, wifi: bool) -> NetDetail {
        let mut d = NetDetail::default();
        // GAA_FLAG_INCLUDE_GATEWAYS
        let flags = 0x80;
        let mut len = 16 * 1024u32;
        let mut buf: Vec<u64> = Vec::new();
        for _ in 0..3 {
            buf = vec![0u64; len as usize / 8 + 1];
            let r = unsafe { GetAdaptersAddresses(0, flags, std::ptr::null(), buf.as_mut_ptr().cast(), &mut len) };
            if r == 0 {
                break;
            }
            if r != 111 {
                buf.clear();
                break;
            }
        }
        let mut p = if buf.is_empty() { std::ptr::null() } else { buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH };
        while !p.is_null() {
            let a = unsafe { &*p };
            if wstr(a.FriendlyName) == name {
                d.mtu = Some(a.Mtu).filter(|&m| m > 0 && m != u32::MAX);
                d.dhcp = Some(unsafe { a.Anonymous2.Flags } & 0x4 != 0);
                d.dns_suffix = wstr(a.DnsSuffix);
                let mut g = a.FirstGatewayAddress;
                while !g.is_null() {
                    let x = unsafe { &*g };
                    d.gateways.extend(addr(&x.Address));
                    g = x.Next;
                }
                let mut s = a.FirstDnsServerAddress;
                while !s.is_null() {
                    let x = unsafe { &*s };
                    // fec0:0:0:ffff::1-3 are placeholder site-local resolvers Windows lists when none is set
                    d.dns.extend(addr(&x.Address).filter(|v| !v.starts_with("fec0:0:0:ffff")));
                    s = x.Next;
                }
                let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
                row.InterfaceIndex = unsafe { a.Anonymous1.Anonymous.IfIndex };
                if unsafe { GetIfEntry2(&mut row) } == 0 {
                    d.rx_total = Some(row.InOctets);
                    d.tx_total = Some(row.OutOctets);
                    d.errors = Some(row.InErrors + row.OutErrors);
                    d.discards = Some(row.InDiscards + row.OutDiscards);
                }
                break;
            }
            p = a.Next;
        }
        if wifi {
            d.wifi = wlan(description);
        }
        d
    }

    fn wlan(description: &str) -> Option<Wifi> {
        let (mut ver, mut h) = (0u32, std::ptr::null_mut());
        if unsafe { WlanOpenHandle(2, std::ptr::null_mut(), &mut ver, &mut h) } != 0 {
            return None;
        }
        let mut list: *mut u8 = std::ptr::null_mut();
        let mut out = None;
        if unsafe { WlanEnumInterfaces(h, std::ptr::null_mut(), &mut list) } == 0 && !list.is_null() {
            let n = unsafe { *(list as *const u32) } as usize;
            // WLAN_INTERFACE_INFO: a GUID, a 256-character description, a state; the list has an 8-byte header
            let infos: Vec<(*const u8, String)> = (0..n)
                .map(|i| {
                    let e = unsafe { list.add(8 + i * 532) };
                    let desc = unsafe { std::slice::from_raw_parts(e.add(16) as *const u16, 256) };
                    let end = desc.iter().position(|&c| c == 0).unwrap_or(256);
                    (e as *const u8, String::from_utf16_lossy(&desc[..end]))
                })
                .collect();
            let pick = infos.iter().find(|i| i.1 == description).or(if infos.len() == 1 { infos.first() } else { None });
            if let Some((guid, _)) = pick {
                let query = |op: u32| -> Option<(Vec<u8>, u32)> {
                    let (mut size, mut data, mut kind) = (0u32, std::ptr::null_mut::<u8>(), 0u32);
                    if unsafe { WlanQueryInterface(h, *guid, op, std::ptr::null_mut(), &mut size, &mut data, &mut kind) } != 0 || data.is_null() {
                        return None;
                    }
                    let v = unsafe { std::slice::from_raw_parts(data, size as usize) }.to_vec();
                    unsafe { WlanFreeMemory(data.cast()) };
                    Some((v, size))
                };
                let u32_at = |v: &[u8], o: usize| v.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                let mut w = Wifi::default();
                // wlan_intf_opcode_current_connection
                if let Some((c, _)) = query(7) {
                    if c.len() >= 604 {
                        let n = (u32_at(&c, 520).unwrap_or(0) as usize).min(32);
                        w.ssid = String::from_utf8_lossy(&c[524..524 + n]).to_string();
                        w.standard = phy_name(u32_at(&c, 568).unwrap_or(0)).map(String::from);
                        w.signal = u32_at(&c, 576);
                        w.rx_kbps = u32_at(&c, 580);
                        w.tx_kbps = u32_at(&c, 584);
                        if u32_at(&c, 588) == Some(0) {
                            w.security = Some("None".into());
                        } else {
                            w.security = auth_name(u32_at(&c, 596).unwrap_or(0)).map(String::from);
                        }
                    }
                }
                // channel number, then RSSI
                w.channel = query(8).and_then(|(v, _)| u32_at(&v, 0)).filter(|&c| c > 0);
                w.rssi_dbm = query(0x1000_0102).and_then(|(v, _)| u32_at(&v, 0)).map(|x| x as i32).filter(|&r| r < 0);
                out = Some(w);
            }
            unsafe { WlanFreeMemory(list.cast()) };
        }
        unsafe { WlanCloseHandle(h, std::ptr::null_mut()) };
        out
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::fs;

    fn num(path: String) -> Option<u64> {
        fs::read_to_string(path).ok()?.trim().parse().ok()
    }

    pub fn details(name: &str, _description: &str, wifi: bool) -> NetDetail {
        let mut d = NetDetail::default();
        let base = format!("/sys/class/net/{name}");
        d.mtu = num(format!("{base}/mtu")).map(|m| m as u32);
        let st = |k: &str| num(format!("{base}/statistics/{k}"));
        d.rx_total = st("rx_bytes");
        d.tx_total = st("tx_bytes");
        d.errors = st("rx_errors").zip(st("tx_errors")).map(|(a, b)| a + b);
        d.discards = st("rx_dropped").zip(st("tx_dropped")).map(|(a, b)| a + b);
        // default routes: destination 0, gateway in little-endian hex
        if let Ok(t) = fs::read_to_string("/proc/net/route") {
            for l in t.lines().skip(1) {
                let f: Vec<&str> = l.split_whitespace().collect();
                if f.len() > 2 && f[0] == name && f[1] == "00000000" {
                    if let Ok(g) = u32::from_str_radix(f[2], 16) {
                        d.gateways.push(std::net::Ipv4Addr::from(g.swap_bytes()).to_string());
                    }
                }
            }
        }
        if let Ok(t) = fs::read_to_string("/etc/resolv.conf") {
            d.dns = t.lines().filter_map(|l| l.strip_prefix("nameserver")).map(|s| s.trim().to_string()).collect();
            d.dns_suffix = t.lines().find_map(|l| l.strip_prefix("search")).map(|s| s.trim().to_string()).unwrap_or_default();
        }
        if wifi {
            // /proc/net/wireless: "wlan0: 0000   70.  -40.  -256 …" (link quality out of 70, level in dBm)
            if let Ok(t) = fs::read_to_string("/proc/net/wireless") {
                if let Some(l) = t.lines().find(|l| l.trim_start().starts_with(&format!("{name}:"))) {
                    let f: Vec<f32> = l.split_whitespace().skip(2).take(2).filter_map(|x| x.trim_end_matches('.').parse().ok()).collect();
                    let mut w = Wifi::default();
                    w.signal = f.first().map(|q| (q / 70.0 * 100.0).round().clamp(0.0, 100.0) as u32);
                    w.rssi_dbm = f.get(1).map(|r| *r as i32).filter(|&r| r < 0);
                    d.wifi = Some(w);
                }
            }
        }
        d
    }
}
