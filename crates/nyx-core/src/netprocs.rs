//! Network traffic per process.
//!
//! Windows reports it only to event tracing, which needs administrator rights (Task Manager
//! gets them silently; other programs cannot). With them, Nyx runs a small private trace session
//! on the Microsoft-Windows-Kernel-Network provider and adds up the bytes of each send and
//! receive. Without them there is nothing, and `NetProcs::available` says so.
//!
//! Linux: `ss` reports the bytes sent and received on each TCP socket and which process owns it,
//! without root for the user's own processes. UDP is not counted there.

use std::collections::HashMap;
use std::time::Instant;

/// bytes a second, received and sent
pub type Rates = HashMap<u32, (f64, f64)>;

pub struct NetProcs {
    last: Option<(Instant, HashMap<u32, (u64, u64)>)>,
    #[cfg(not(windows))]
    sockets: HashMap<String, (u32, u64, u64)>,
    ok: bool,
}

impl Default for NetProcs {
    fn default() -> Self {
        Self::new()
    }
}

impl NetProcs {
    pub fn new() -> Self {
        Self {
            last: None,
            #[cfg(not(windows))]
            sockets: HashMap::new(),
            ok: imp::start(),
        }
    }

    /// whether the numbers mean anything (on Windows: Nyx runs with administrator rights)
    pub fn available(&self) -> bool {
        self.ok
    }

    /// Each process's rates since the previous call.
    pub fn sample(&mut self) -> Rates {
        if !self.ok {
            return Rates::new();
        }
        #[cfg(windows)]
        let totals = imp::totals();
        #[cfg(not(windows))]
        let totals = imp::totals(&mut self.sockets);
        let now = Instant::now();
        let mut out = Rates::new();
        if let Some((t, prev)) = &self.last {
            let dt = now.duration_since(*t).as_secs_f64().max(0.05);
            for (pid, &(rx, tx)) in &totals {
                let (prx, ptx) = prev.get(pid).copied().unwrap_or((0, 0));
                let (drx, dtx) = (rx.saturating_sub(prx), tx.saturating_sub(ptx));
                if drx > 0 || dtx > 0 {
                    out.insert(*pid, (drx as f64 / dt, dtx as f64 / dt));
                }
            }
        }
        self.last = Some((now, totals));
        out
    }
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::System::Diagnostics::Etw::{
        CONTROLTRACE_HANDLE, ControlTraceW, EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES,
        EVENT_TRACE_REAL_TIME_MODE, EnableTraceEx2, OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, ProcessTrace, StartTraceW,
        TRACE_LEVEL_VERBOSE, WNODE_FLAG_TRACED_GUID,
    };
    use windows_sys::core::GUID;

    /// Microsoft-Windows-Kernel-Network
    const PROVIDER: GUID = GUID::from_u128(0x7dd42a49_5329_4832_8dfd_43d979153a88);
    /// its IPv4 and IPv6 keywords
    const KEYWORDS: u64 = 0x10 | 0x20;
    const SESSION: &str = "Nyx network use";

    /// bytes received and sent by each process since the session started
    fn counts() -> &'static Mutex<HashMap<u32, (u64, u64)>> {
        static C: OnceLock<Mutex<HashMap<u32, (u64, u64)>>> = OnceLock::new();
        C.get_or_init(Default::default)
    }

    unsafe extern "system" fn on_event(r: *mut EVENT_RECORD) {
        let r = unsafe { &*r };
        // TCP and UDP send and receive over IPv4 and IPv6; each starts with the process id and the size
        let recv = match r.EventHeader.EventDescriptor.Id {
            10 | 26 | 42 | 58 => false,
            11 | 27 | 43 | 59 => true,
            _ => return,
        };
        if r.UserDataLength < 8 || r.UserData.is_null() {
            return;
        }
        let d = r.UserData as *const u8;
        let pid = unsafe { (d as *const u32).read_unaligned() };
        let size = unsafe { (d.add(4) as *const u32).read_unaligned() } as u64;
        if let Ok(mut m) = counts().lock() {
            let e = m.entry(pid).or_insert((0, 0));
            if recv { e.0 += size } else { e.1 += size }
        }
    }

    fn props() -> (Vec<u8>, *mut EVENT_TRACE_PROPERTIES) {
        let name: Vec<u16> = SESSION.encode_utf16().chain(Some(0)).collect();
        let size = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() + name.len() * 2;
        let mut buf = vec![0u8; size + 8];
        let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
        unsafe {
            (*p).Wnode.BufferSize = size as u32;
            (*p).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
            // QPC timestamps
            (*p).Wnode.ClientContext = 1;
            (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
            (*p).BufferSize = 64;
            (*p).MinimumBuffers = 4;
            (*p).MaximumBuffers = 16;
            (*p).FlushTimer = 1;
            (*p).LoggerNameOffset = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() as u32;
        }
        (buf, p)
    }

    /// Starts the trace session and its reader thread; false without administrator rights.
    pub fn start() -> bool {
        if !crate::clean::is_elevated() {
            return false;
        }
        let name: Vec<u16> = SESSION.encode_utf16().chain(Some(0)).collect();
        unsafe {
            // a session left over from a copy of Nyx that did not close cleanly
            let (_b, p) = props();
            ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, name.as_ptr(), p, EVENT_TRACE_CONTROL_STOP);
            let (_b, p) = props();
            let mut h = CONTROLTRACE_HANDLE::default();
            if StartTraceW(&mut h, name.as_ptr(), p) != 0 {
                return false;
            }
            if EnableTraceEx2(h, &PROVIDER, EVENT_CONTROL_CODE_ENABLE_PROVIDER, TRACE_LEVEL_VERBOSE as u8, KEYWORDS, 0, 0, std::ptr::null()) != 0 {
                let (_b, p) = props();
                ControlTraceW(h, std::ptr::null(), p, EVENT_TRACE_CONTROL_STOP);
                return false;
            }
        }
        // the session ends with the process: real-time sessions without a consumer are stopped
        // at exit below, and a leftover one is stopped by the next start
        let spawned = std::thread::Builder::new().name("nyx-net-trace".into()).spawn(move || unsafe {
            let mut name: Vec<u16> = SESSION.encode_utf16().chain(Some(0)).collect();
            let mut log: EVENT_TRACE_LOGFILEW = std::mem::zeroed();
            log.LoggerName = name.as_mut_ptr();
            log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
            log.Anonymous2.EventRecordCallback = Some(on_event);
            let t = OpenTraceW(&mut log);
            if t.Value != u64::MAX {
                ProcessTrace(&t, 1, std::ptr::null(), std::ptr::null());
            }
        });
        spawned.is_ok()
    }

    /// Stops the trace session; called when Nyx closes.
    pub fn stop() {
        let name: Vec<u16> = SESSION.encode_utf16().chain(Some(0)).collect();
        let (_b, p) = props();
        unsafe { ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, name.as_ptr(), p, EVENT_TRACE_CONTROL_STOP) };
    }

    pub fn totals() -> HashMap<u32, (u64, u64)> {
        counts().lock().map(|m| m.clone()).unwrap_or_default()
    }
}

#[cfg(not(windows))]
mod imp {
    use std::collections::HashMap;

    pub fn start() -> bool {
        std::process::Command::new("ss").arg("-V").output().is_ok_and(|o| o.status.success())
    }

    pub fn stop() {}

    /// Adds the sockets' byte counts to `sockets` (key: the two addresses) and sums them per
    /// process. A socket opened since the last call counts in full, so a short download shows.
    pub fn totals(sockets: &mut HashMap<String, (u32, u64, u64)>) -> HashMap<u32, (u64, u64)> {
        let Ok(o) = std::process::Command::new("ss").args(["-tinpH"]).output() else { return HashMap::new() };
        let text = String::from_utf8_lossy(&o.stdout);
        let seen = super::parse_ss(&text);
        // sockets that closed keep counting toward their process until it is gone, so totals never go back
        for (key, (pid, rx, tx)) in seen {
            sockets.entry(key).and_modify(|e| *e = (pid, rx.max(e.1), tx.max(e.2))).or_insert((pid, rx, tx));
        }
        let mut per: HashMap<u32, (u64, u64)> = HashMap::new();
        for (pid, rx, tx) in sockets.values() {
            let e = per.entry(*pid).or_default();
            e.0 += rx;
            e.1 += tx;
        }
        // forget sockets of processes that ended
        sockets.retain(|_, (pid, _, _)| std::path::Path::new(&format!("/proc/{pid}")).exists());
        per
    }
}

/// `ss -tinpH` output to (addresses, (pid, bytes received, bytes sent)) per socket.
#[allow(dead_code)]
fn parse_ss(text: &str) -> HashMap<String, (u32, u64, u64)> {
    let mut out = HashMap::new();
    let mut cur: Option<(String, u32)> = None;
    for line in text.lines() {
        if !line.starts_with(char::is_whitespace) {
            // State Recv-Q Send-Q Local Peer users:(("name",pid=123,fd=4))
            let cols: Vec<&str> = line.split_whitespace().collect();
            let pid = line.find("pid=").and_then(|i| line[i + 4..].split(|c: char| !c.is_ascii_digit()).next()?.parse().ok());
            cur = match (cols.get(3), cols.get(4), pid) {
                (Some(l), Some(p), Some(pid)) => Some((format!("{l} {p}"), pid)),
                _ => None,
            };
        } else if let Some((key, pid)) = cur.take() {
            let field = |name: &str| {
                line.split_whitespace().find_map(|w| w.strip_prefix(name)).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
            };
            out.insert(key, (pid, field("bytes_received:"), field("bytes_sent:")));
        }
    }
    out
}

/// Ends the Windows trace session; call when Nyx closes.
pub fn stop() {
    imp::stop();
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_ss_sockets() {
        let t = "ESTAB 0 0 192.168.1.5:51234 140.82.112.4:443 users:((\"firefox\",pid=4321,fd=88))\n\t cubic wscale:7,7 rto:204 bytes_sent:1500 bytes_acked:1500 bytes_received:98000 segs_out:20\nESTAB 0 0 127.0.0.1:631 127.0.0.1:40000\n\t cubic bytes_sent:1\n";
        let m = super::parse_ss(t);
        assert_eq!(m.len(), 1);
        assert_eq!(m["192.168.1.5:51234 140.82.112.4:443"], (4321, 98000, 1500));
    }
}
