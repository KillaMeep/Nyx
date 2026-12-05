//! Recent problems, in plain words: app crashes and hangs, blue screens, restarts without a
//! proper shutdown, display driver resets, disk and hardware errors. Windows reads them from the
//! Application and System event logs (readable without administrator rights); Linux from the
//! systemd journal (errors and worse, and core dumps). Read on demand, off the UI thread.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Crash,
    Hang,
    BlueScreen,
    Restart,
    Driver,
    Disk,
    Hardware,
    Error,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Crash => "Crashes",
            Kind::Hang => "Not responding",
            Kind::BlueScreen => "Blue screens",
            Kind::Restart => "Unexpected restarts",
            Kind::Driver => "Driver resets",
            Kind::Disk => "Disk errors",
            Kind::Hardware => "Hardware errors",
            Kind::Error => "System errors",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub kind: Kind,
    pub title: String,
    pub detail: String,
    /// seconds since 1970, UTC
    pub when: u64,
}

pub use imp::recent;

/// A moment in local time: year, month, day, hour, minute, and weekday (0 is Sunday).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub weekday: u32,
}

/// seconds since 1970 (UTC) in the computer's time zone, daylight saving included
pub fn local(unix: u64) -> Option<Local> {
    imp::local(unix)
}

/// One event-log record, from its XML, as a problem; None for records Nyx does not report.
pub fn from_event_xml(xml: &str) -> Option<Problem> {
    let provider = attr(xml, "Provider", "Name")?;
    let id: u32 = tag_text(xml, "EventID")?.trim().parse().ok()?;
    let when = iso_to_unix(&attr(xml, "TimeCreated", "SystemTime")?)?;
    let data = event_data(xml);
    let named = |n: &str| data.iter().find(|(k, _)| k.as_deref() == Some(n)).map(|(_, v)| v.clone());
    let nth = |i: usize| data.get(i).map(|(_, v)| v.clone()).unwrap_or_default();
    let app = |raw: String| raw.trim().trim_end_matches(".exe").trim_end_matches(".EXE").to_string();
    let p = |kind, title: String, detail: String| Some(Problem { kind, title, detail, when });
    match (provider.as_str(), id) {
        ("Application Error", 1000) => {
            let name = app(named("AppName").unwrap_or_else(|| nth(0)));
            let module = named("ModuleName").unwrap_or_else(|| nth(3));
            let code = named("ExceptionCode").unwrap_or_else(|| nth(6));
            let module = module.trim();
            let detail = if module.is_empty() || module.eq_ignore_ascii_case(&format!("{name}.exe")) {
                format!("Exception {}", hexcode(&code))
            } else {
                format!("Crashed in {module}, exception {}", hexcode(&code))
            };
            p(Kind::Crash, format!("{name} stopped working"), detail)
        }
        ("Application Hang", 1002) => {
            let name = app(nth(0));
            p(Kind::Hang, format!("{name} stopped responding"), "Windows closed it after it stopped responding.".into())
        }
        ("Microsoft-Windows-Kernel-Power", 41) => p(
            Kind::Restart,
            "Windows restarted without shutting down".into(),
            "Power was lost, the PC was reset, or it stopped responding.".into(),
        ),
        ("Microsoft-Windows-WER-SystemErrorReporting", 1001) => {
            let code = nth(0);
            let code = code.split_whitespace().next().unwrap_or("").to_string();
            p(Kind::BlueScreen, "Blue screen".into(), if code.is_empty() { "Windows stopped with an error.".into() } else { format!("Stop code {code}") })
        }
        ("Display", 4101) => {
            let driver = nth(0);
            p(Kind::Driver, "Display driver stopped responding and recovered".into(), if driver.trim().is_empty() { String::new() } else { format!("Driver {}", driver.trim()) })
        }
        ("disk", 7 | 11 | 51 | 153) => {
            let dev = nth(0);
            let what = match id {
                7 => "A bad block",
                11 => "A controller error",
                51 => "An error while paging",
                _ => "A read or write had to be retried",
            };
            p(Kind::Disk, "Disk error".into(), format!("{what} on {}", dev.trim()))
        }
        ("Microsoft-Windows-WHEA-Logger", _) => {
            let fatal = matches!(id, 1 | 18 | 20 | 46);
            p(Kind::Hardware, if fatal { "Fatal hardware error".into() } else { "Corrected hardware error".into() }, format!("Reported by the processor or a device (event {id})"))
        }
        _ => None,
    }
}

/// "0xc0000005" from "c0000005" or "0xc0000005"
fn hexcode(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() { "unknown".into() } else if t.starts_with("0x") { t.into() } else { format!("0x{t}") }
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// the value of `name='...'` (or "...") inside the first <tag ...>
fn attr(xml: &str, tag: &str, name: &str) -> Option<String> {
    let start = xml.find(&format!("<{tag} "))?;
    let el = &xml[start..start + xml[start..].find('>')?];
    let at = el.find(&format!("{name}="))? + name.len() + 1;
    let q = el[at..].chars().next()?;
    let rest = &el[at + 1..];
    Some(unescape(&rest[..rest.find(q)?]))
}

fn tag_text(xml: &str, tag: &str) -> Option<String> {
    let start = xml.find(&format!("<{tag}"))?;
    let open_end = start + xml[start..].find('>')? + 1;
    let close = open_end + xml[open_end..].find(&format!("</{tag}>"))?;
    Some(unescape(&xml[open_end..close]))
}

/// the <Data> items of <EventData>, with their Name when they have one
fn event_data(xml: &str) -> Vec<(Option<String>, String)> {
    let Some(s) = xml.find("<EventData") else { return Vec::new() };
    let body = &xml[s..xml[s..].find("</EventData>").map(|e| s + e).unwrap_or(xml.len())];
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(i) = rest.find("<Data") {
        rest = &rest[i..];
        let Some(gt) = rest.find('>') else { break };
        let head = &rest[..gt];
        let name = attr(head, "Data", "Name").or_else(|| attr(&format!("{head}>"), "Data", "Name"));
        if head.ends_with('/') {
            out.push((name, String::new()));
            rest = &rest[gt + 1..];
            continue;
        }
        let Some(end) = rest.find("</Data>") else { break };
        out.push((name, unescape(&rest[gt + 1..end])));
        rest = &rest[end + 7..];
    }
    out
}

/// "2026-12-03T19:40:12.1234567Z" to seconds since 1970
fn iso_to_unix(s: &str) -> Option<u64> {
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?, n(17, 19)?);
    // days from civil (Howard Hinnant)
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + se).ok()
}

/// One `journalctl -o short-unix` line ("1701612345.123456 host ident[pid]: message") as a
/// problem, from the journal's errors and core dumps.
pub fn from_journal_line(line: &str) -> Option<Problem> {
    let (ts, rest) = line.split_once(' ')?;
    let when = ts.split('.').next()?.parse::<u64>().ok()?;
    let (_host, rest) = rest.split_once(' ')?;
    let (ident, msg) = rest.split_once(": ")?;
    let ident = ident.split('[').next().unwrap_or(ident);
    let msg = msg.trim();
    if ident == "systemd-coredump" {
        // "Process 1234 (firefox) of user 1000 dumped core."
        let name = msg.split_once('(').and_then(|(_, r)| r.split_once(')')).map(|(n, _)| n.to_string())?;
        return Some(Problem { kind: Kind::Crash, title: format!("{name} stopped working"), detail: "It crashed and left a core dump.".into(), when });
    }
    let lower = msg.to_lowercase();
    let kind = if lower.contains("machine check") || lower.contains("mce:") || lower.contains("hardware error") {
        Kind::Hardware
    } else if lower.contains("i/o error") || lower.contains("ata") && lower.contains("error") || lower.contains("nvme") && lower.contains("error") {
        Kind::Disk
    } else if lower.contains("gpu hang") || lower.contains("ring timeout") || lower.contains("nvrm: xid") {
        Kind::Driver
    } else {
        Kind::Error
    };
    let short: String = msg.chars().take(160).collect();
    Some(Problem { kind, title: if ident.is_empty() { "System error".into() } else { format!("{ident} reported an error") }, detail: short, when })
}

#[cfg(windows)]
mod imp {
    use super::{Problem, from_event_xml};
    use windows_sys::Win32::System::EventLog::{EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRender, EvtRenderEventXml};

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    pub fn local(unix: u64) -> Option<super::Local> {
        use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
        // FILETIME counts 100 ns steps since 1601
        let ft = (unix + 11_644_473_600) * 10_000_000;
        let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
        unsafe {
            let (mut utc, mut loc): (SYSTEMTIME, SYSTEMTIME) = (std::mem::zeroed(), std::mem::zeroed());
            if FileTimeToSystemTime(&f, &mut utc) == 0 || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut loc) == 0 {
                return None;
            }
            Some(super::Local { year: loc.wYear as i32, month: loc.wMonth as u32, day: loc.wDay as u32, hour: loc.wHour as u32, minute: loc.wMinute as u32, weekday: loc.wDayOfWeek as u32 })
        }
    }

    fn query(log: &str, xpath: &str, max: usize, out: &mut Vec<Problem>) {
        unsafe {
            let (l, q) = (w(log), w(xpath));
            let h = EvtQuery(0, l.as_ptr(), q.as_ptr(), EvtQueryChannelPath | EvtQueryReverseDirection);
            if h == 0 {
                return;
            }
            let mut seen = 0;
            let mut buf: Vec<u16> = vec![0; 8192];
            while seen < max {
                let mut evs = [0isize; 32];
                let mut got = 0u32;
                if EvtNext(h, evs.len() as u32, evs.as_mut_ptr(), 2000, 0, &mut got) == 0 || got == 0 {
                    break;
                }
                for &e in &evs[..got as usize] {
                    // every handle of the batch is closed, read or not
                    if seen < max {
                        seen += 1;
                        let (mut used, mut props) = (0u32, 0u32);
                        let mut ok = EvtRender(0, e, EvtRenderEventXml, (buf.len() * 2) as u32, buf.as_mut_ptr().cast(), &mut used, &mut props) != 0;
                        if !ok && used as usize > buf.len() * 2 {
                            buf.resize(used as usize / 2 + 1, 0);
                            ok = EvtRender(0, e, EvtRenderEventXml, (buf.len() * 2) as u32, buf.as_mut_ptr().cast(), &mut used, &mut props) != 0;
                        }
                        if ok {
                            let n = (used as usize / 2).saturating_sub(1).min(buf.len());
                            if let Some(p) = from_event_xml(&String::from_utf16_lossy(&buf[..n])) {
                                out.push(p);
                            }
                        }
                    }
                    EvtClose(e);
                }
            }
            EvtClose(h);
        }
    }

    /// The last `days` days, newest first.
    pub fn recent(days: u32) -> Vec<Problem> {
        let ms = days as u64 * 86_400_000;
        let mut out = Vec::new();
        query("Application", &format!("*[System[(EventID=1000 or EventID=1002) and TimeCreated[timediff(@SystemTime) <= {ms}]]]"), 400, &mut out);
        query(
            "System",
            &format!(
                "*[System[(EventID=41 or EventID=1001 or EventID=4101 or EventID=7 or EventID=11 or EventID=51 or EventID=153 or Provider[@Name='Microsoft-Windows-WHEA-Logger']) and TimeCreated[timediff(@SystemTime) <= {ms}]]]"
            ),
            400,
            &mut out,
        );
        out.sort_by(|a, b| b.when.cmp(&a.when));
        out
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{Problem, from_journal_line};

    pub fn local(unix: u64) -> Option<super::Local> {
        let t = unix as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
            return None;
        }
        Some(super::Local { year: tm.tm_year + 1900, month: tm.tm_mon as u32 + 1, day: tm.tm_mday as u32, hour: tm.tm_hour as u32, minute: tm.tm_min as u32, weekday: tm.tm_wday as u32 })
    }

    pub fn recent(days: u32) -> Vec<Problem> {
        let since = format!("-{}d", days);
        let Ok(o) = std::process::Command::new("journalctl").args(["--since", &since, "-p", "0..3", "-o", "short-unix", "--no-pager", "-q", "-n", "500"]).output() else {
            return Vec::new();
        };
        let mut out: Vec<Problem> = String::from_utf8_lossy(&o.stdout).lines().filter_map(from_journal_line).collect();
        out.sort_by(|a, b| b.when.cmp(&a.when));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_app_crash() {
        let xml = r#"<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Application Error' Guid='{a0e9b465}'/><EventID Qualifiers='0'>1000</EventID><TimeCreated SystemTime='2026-12-03T19:40:12.1234567Z'/></System><EventData><Data Name='AppName'>Discord.exe</Data><Data Name='AppVersion'>1.0</Data><Data Name='AppTimeStamp'>0</Data><Data Name='ModuleName'>ntdll.dll</Data><Data Name='ModuleVersion'>10.0</Data><Data Name='ModuleTimeStamp'>0</Data><Data Name='ExceptionCode'>c0000005</Data></EventData></Event>"#;
        let p = from_event_xml(xml).unwrap();
        assert_eq!(p.kind, Kind::Crash);
        assert_eq!(p.title, "Discord stopped working");
        assert_eq!(p.detail, "Crashed in ntdll.dll, exception 0xc0000005");
        assert_eq!(p.when, 1796326812);
    }

    #[test]
    fn reads_a_hang_and_a_restart() {
        let hang = "<Event><System><Provider Name='Application Hang'/><EventID>1002</EventID><TimeCreated SystemTime='2026-12-01T08:00:00.0Z'/></System><EventData><Data>firefox.exe</Data><Data>146.0</Data></EventData></Event>";
        assert_eq!(from_event_xml(hang).unwrap().title, "firefox stopped responding");
        let power = "<Event><System><Provider Name='Microsoft-Windows-Kernel-Power' Guid='{x}'/><EventID>41</EventID><TimeCreated SystemTime='2026-12-01T08:00:00.0Z'/></System></Event>";
        assert_eq!(from_event_xml(power).unwrap().kind, Kind::Restart);
        let other = "<Event><System><Provider Name='Service Control Manager'/><EventID>7</EventID><TimeCreated SystemTime='2026-12-01T08:00:00.0Z'/></System></Event>";
        assert!(from_event_xml(other).is_none());
    }

    #[test]
    fn reads_journal_lines() {
        let p = from_journal_line("1796413212.123456 box systemd-coredump[811]: Process 4321 (firefox) of user 1000 dumped core.").unwrap();
        assert_eq!((p.kind, p.title.as_str(), p.when), (Kind::Crash, "firefox stopped working", 1796413212));
        let d = from_journal_line("1796413212.1 box kernel: blk_update_request: I/O error, dev sda, sector 123").unwrap();
        assert_eq!(d.kind, Kind::Disk);
    }
}
