//! Startup apps and services: listing them and the few changes Nyx makes.
//!
//! Disabling a startup app never deletes it: on Windows Nyx writes the same "StartupApproved" flag Task
//! Manager and Settings use, and on Linux it sets `Hidden=true` in the user's copy of the autostart file,
//! so either can be turned back on from Nyx or from the OS.

#[derive(Clone, Debug, PartialEq)]
pub struct StartupApp {
    pub name: String,
    pub command: String,
    /// "Registry, current user", "Startup folder, all users", "Autostart, system" …
    pub source: String,
    pub enabled: bool,
    /// Whether changing it needs administrator or root rights.
    pub system_wide: bool,
    key: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    /// Short name (Windows) or unit name (Linux).
    pub name: String,
    pub display: String,
    /// "Running", "Stopped", "Starting" …
    pub state: String,
    pub running: bool,
    /// "Automatic", "Manual", "Disabled", "enabled", "static" …
    pub start: String,
    pub pid: u32,
    pub description: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceAction {
    Start,
    Stop,
    Restart,
}

pub use imp::{services, set_startup, startup_apps, service_action};

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::System::Services::*;

    fn wz(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    fn from_w(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        unsafe {
            while *p.add(n) != 0 {
                n += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
        }
    }

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const RUN32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

    fn values(root: HKEY, path: &str) -> Vec<(String, Vec<u8>, u32)> {
        let mut out = Vec::new();
        let mut k: HKEY = std::ptr::null_mut();
        let p = wz(path);
        if unsafe { RegOpenKeyExW(root, p.as_ptr(), 0, KEY_READ, &mut k) } != 0 {
            return out;
        }
        for i in 0.. {
            let mut name = [0u16; 512];
            let mut nlen = name.len() as u32;
            let mut data = vec![0u8; 8192];
            let mut dlen = data.len() as u32;
            let mut ty = 0u32;
            let r = unsafe { RegEnumValueW(k, i, name.as_mut_ptr(), &mut nlen, std::ptr::null(), &mut ty, data.as_mut_ptr(), &mut dlen) };
            if r != 0 {
                break;
            }
            data.truncate(dlen as usize);
            out.push((String::from_utf16_lossy(&name[..nlen as usize]), data, ty));
        }
        unsafe { RegCloseKey(k) };
        out
    }

    fn reg_string(data: &[u8]) -> String {
        let w: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let s = String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]);
        // expand %VARS%
        let mut out = String::new();
        let mut rest = s.as_str();
        while let Some(a) = rest.find('%') {
            out.push_str(&rest[..a]);
            let tail = &rest[a + 1..];
            match tail.find('%') {
                Some(b) => {
                    let var = &tail[..b];
                    out.push_str(&std::env::var(var).unwrap_or_else(|_| format!("%{var}%")));
                    rest = &tail[b + 1..];
                }
                None => {
                    out.push('%');
                    rest = tail;
                }
            }
        }
        out.push_str(rest);
        out
    }

    pub fn startup_apps() -> Vec<StartupApp> {
        let mut out = Vec::new();
        let enabled = |root: HKEY, sub: &str, name: &str| -> bool {
            values(root, &format!(r"{APPROVED}\{sub}")).iter().find(|v| v.0.eq_ignore_ascii_case(name)).map(|v| v.1.first().is_none_or(|b| b & 1 == 0)).unwrap_or(true)
        };
        for (root, path, sub, src, sys, tag) in [
            (HKEY_CURRENT_USER, RUN, "Run", "Registry, current user", false, "hkcu-run"),
            (HKEY_LOCAL_MACHINE, RUN, "Run", "Registry, all users", true, "hklm-run"),
            (HKEY_LOCAL_MACHINE, RUN32, "Run32", "Registry, all users (32-bit)", true, "hklm-run32"),
        ] {
            for (name, data, ty) in values(root, path) {
                if ty != REG_SZ && ty != REG_EXPAND_SZ {
                    continue;
                }
                out.push(StartupApp { enabled: enabled(root, sub, &name), command: reg_string(&data), source: src.into(), system_wide: sys, key: format!("{tag}|{name}"), name });
            }
        }
        let folders = [
            (std::env::var("APPDATA").ok().map(|a| format!(r"{a}\Microsoft\Windows\Start Menu\Programs\Startup")), HKEY_CURRENT_USER, "Startup folder, current user", false, "hkcu-folder"),
            (std::env::var("ProgramData").ok().map(|a| format!(r"{a}\Microsoft\Windows\Start Menu\Programs\StartUp")), HKEY_LOCAL_MACHINE, "Startup folder, all users", true, "hklm-folder"),
        ];
        for (dir, root, src, sys, tag) in folders {
            let Some(dir) = dir else { continue };
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let file = e.file_name().to_string_lossy().into_owned();
                if file.eq_ignore_ascii_case("desktop.ini") {
                    continue;
                }
                let name = file.rsplit_once('.').map(|(a, _)| a.to_string()).unwrap_or_else(|| file.clone());
                out.push(StartupApp { enabled: enabled(root, "StartupFolder", &file), command: e.path().to_string_lossy().into_owned(), source: src.into(), system_wide: sys, key: format!("{tag}|{file}"), name });
            }
        }
        out.sort_by_key(|a| a.name.to_lowercase());
        out
    }

    pub fn set_startup(app: &StartupApp, enable: bool) -> Result<(), String> {
        let (tag, value) = app.key.split_once('|').ok_or("Unknown entry")?;
        let (root, sub) = match tag {
            "hkcu-run" => (HKEY_CURRENT_USER, "Run"),
            "hklm-run" => (HKEY_LOCAL_MACHINE, "Run"),
            "hklm-run32" => (HKEY_LOCAL_MACHINE, "Run32"),
            "hkcu-folder" => (HKEY_CURRENT_USER, "StartupFolder"),
            "hklm-folder" => (HKEY_LOCAL_MACHINE, "StartupFolder"),
            _ => return Err("Unknown entry".into()),
        };
        // 12 bytes: a flag (2 = on, 3 = off) and, when off, the time it was turned off
        let mut data = [0u8; 12];
        data[0] = if enable { 2 } else { 3 };
        if !enable {
            let ft = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() / 100).unwrap_or(0) as u64) + 116_444_736_000_000_000;
            data[4..].copy_from_slice(&ft.to_le_bytes());
        }
        let path = wz(&format!(r"{APPROVED}\{sub}"));
        let mut k: HKEY = std::ptr::null_mut();
        let r = unsafe { RegCreateKeyExW(root, path.as_ptr(), 0, std::ptr::null(), 0, KEY_SET_VALUE, std::ptr::null(), &mut k, std::ptr::null_mut()) };
        if r != 0 {
            return Err(if r == ERROR_ACCESS_DENIED { "This entry is for all users. Run Nyx as administrator to change it.".into() } else { format!("Windows refused the change (error {r}).") });
        }
        let name = wz(value);
        let r = unsafe { RegSetValueExW(k, name.as_ptr(), 0, REG_BINARY, data.as_ptr(), data.len() as u32) };
        unsafe { RegCloseKey(k) };
        if r == 0 { Ok(()) } else { Err(format!("Windows refused the change (error {r}).")) }
    }

    struct Scm(SC_HANDLE);
    impl Drop for Scm {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CloseServiceHandle(self.0) };
            }
        }
    }

    fn state_text(s: u32) -> &'static str {
        match s {
            1 => "Stopped",
            2 => "Starting",
            3 => "Stopping",
            4 => "Running",
            5 => "Resuming",
            6 => "Pausing",
            7 => "Paused",
            _ => "Unknown",
        }
    }

    /// Every Win32 service. With `details`, also each one's start type and description (one extra open
    /// per service, so callers cache them).
    pub fn services(details: bool) -> Vec<Service> {
        let scm = Scm(unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE) });
        if scm.0.is_null() {
            return Vec::new();
        }
        let mut need = 0u32;
        let mut count = 0u32;
        let mut resume = 0u32;
        unsafe { EnumServicesStatusExW(scm.0, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, std::ptr::null_mut(), 0, &mut need, &mut count, &mut resume, std::ptr::null()) };
        let mut buf = vec![0u64; need as usize / 8 + 1024];
        resume = 0;
        if unsafe { EnumServicesStatusExW(scm.0, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut need, &mut count, &mut resume, std::ptr::null()) } == 0 {
            return Vec::new();
        }
        let rows = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count as usize) };
        let mut out: Vec<Service> = rows
            .iter()
            .map(|r| {
                let st = r.ServiceStatusProcess.dwCurrentState;
                Service {
                    name: from_w(r.lpServiceName),
                    display: from_w(r.lpDisplayName),
                    state: state_text(st).into(),
                    running: st == 4,
                    start: String::new(),
                    pid: r.ServiceStatusProcess.dwProcessId,
                    description: String::new(),
                }
            })
            .collect();
        if details {
            for s in &mut out {
                let n = wz(&s.name);
                let h = Scm(unsafe { OpenServiceW(scm.0, n.as_ptr(), SERVICE_QUERY_CONFIG) });
                if h.0.is_null() {
                    continue;
                }
                let mut cfg = vec![0u64; 1024];
                let mut need = 0u32;
                if unsafe { QueryServiceConfigW(h.0, cfg.as_mut_ptr().cast(), (cfg.len() * 8) as u32, &mut need) } != 0 {
                    let c = unsafe { &*(cfg.as_ptr() as *const QUERY_SERVICE_CONFIGW) };
                    s.start = match c.dwStartType {
                        0 | 1 => "Boot",
                        2 => "Automatic",
                        3 => "Manual",
                        4 => "Disabled",
                        _ => "",
                    }
                    .into();
                }
                let mut d = vec![0u64; 1024];
                if unsafe { QueryServiceConfig2W(h.0, SERVICE_CONFIG_DESCRIPTION, d.as_mut_ptr().cast(), (d.len() * 8) as u32, &mut need) } != 0 {
                    let desc = unsafe { &*(d.as_ptr() as *const SERVICE_DESCRIPTIONW) };
                    let text = from_w(desc.lpDescription);
                    // some descriptions are resource references ("@%SystemRoot%\…dll,-100"); skip those
                    if !text.starts_with('@') {
                        s.description = text;
                    }
                }
            }
        }
        out.sort_by_key(|s| s.display.to_lowercase());
        out
    }

    pub fn service_action(name: &str, action: ServiceAction) -> Result<(), String> {
        let scm = Scm(unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) });
        if scm.0.is_null() {
            return Err("Could not reach the service manager.".into());
        }
        let n = wz(name);
        let h = Scm(unsafe { OpenServiceW(scm.0, n.as_ptr(), SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS) });
        if h.0.is_null() {
            return Err("Windows only lets administrators control this service. Run Nyx as administrator.".into());
        }
        let stop = || -> Result<(), String> {
            let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
            if unsafe { ControlService(h.0, SERVICE_CONTROL_STOP, &mut st) } == 0 {
                return Err(format!("The service did not stop: {}.", std::io::Error::last_os_error()));
            }
            Ok(())
        };
        let start = || -> Result<(), String> {
            if unsafe { StartServiceW(h.0, 0, std::ptr::null()) } == 0 {
                return Err(format!("The service did not start: {}.", std::io::Error::last_os_error()));
            }
            Ok(())
        };
        match action {
            ServiceAction::Start => start(),
            ServiceAction::Stop => stop(),
            ServiceAction::Restart => {
                stop()?;
                // wait up to ten seconds for it to stop
                for _ in 0..100 {
                    let mut st: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
                    let mut need = 0u32;
                    unsafe { QueryServiceStatusEx(h.0, SC_STATUS_PROCESS_INFO, (&mut st as *mut SERVICE_STATUS_PROCESS).cast(), std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32, &mut need) };
                    if st.dwCurrentState == 1 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                start()
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn user_dir() -> Option<PathBuf> {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"))).map(|p| p.join("autostart"))
    }

    fn parse(text: &str) -> (String, String, bool) {
        let (mut name, mut exec, mut on) = (String::new(), String::new(), true);
        let mut in_entry = false;
        for l in text.lines() {
            let l = l.trim();
            if l.starts_with('[') {
                in_entry = l == "[Desktop Entry]";
                continue;
            }
            if !in_entry {
                continue;
            }
            if let Some(v) = l.strip_prefix("Name=") {
                name = v.into();
            } else if let Some(v) = l.strip_prefix("Exec=") {
                exec = v.into();
            } else if l == "Hidden=true" || l == "X-GNOME-Autostart-enabled=false" {
                on = false;
            }
        }
        (name, exec, on)
    }

    pub fn startup_apps() -> Vec<StartupApp> {
        let mut out: Vec<StartupApp> = Vec::new();
        let user = user_dir();
        let mut seen = std::collections::HashSet::new();
        // system entries are switched off through the user's own copy, so nothing here needs root
        for (dir, src) in [(user.clone(), "Autostart, current user"), (Some(PathBuf::from("/etc/xdg/autostart")), "Autostart, system")] {
            let Some(dir) = dir else { continue };
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let file = e.file_name().to_string_lossy().into_owned();
                if !file.ends_with(".desktop") || !seen.insert(file.clone()) {
                    continue; // the user's copy overrides the system one
                }
                let (name, exec, on) = parse(&fs::read_to_string(e.path()).unwrap_or_default());
                out.push(StartupApp { name: if name.is_empty() { file.clone() } else { name }, command: exec, source: src.into(), enabled: on, system_wide: false, key: e.path().to_string_lossy().into_owned() });
            }
        }
        out.sort_by_key(|a| a.name.to_lowercase());
        out
    }

    pub fn set_startup(app: &StartupApp, enable: bool) -> Result<(), String> {
        let src = PathBuf::from(&app.key);
        let dir = user_dir().ok_or("No home folder")?;
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let dst = dir.join(src.file_name().ok_or("Bad entry")?);
        let text = fs::read_to_string(&src).map_err(|e| e.to_string())?;
        let mut lines: Vec<String> = text.lines().filter(|l| !l.trim().starts_with("Hidden=") && !l.trim().starts_with("X-GNOME-Autostart-enabled=")).map(String::from).collect();
        let at = lines.iter().position(|l| l.trim() == "[Desktop Entry]").map(|i| i + 1).unwrap_or(lines.len());
        lines.insert(at, format!("Hidden={}", !enable));
        fs::write(&dst, lines.join("\n") + "\n").map_err(|e| e.to_string())
    }

    pub fn services(details: bool) -> Vec<Service> {
        let run = |args: &[&str]| Command::new("systemctl").args(args).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let units = run(&["list-units", "--type=service", "--all", "--no-legend", "--plain", "--no-pager"]);
        let files = if details { run(&["list-unit-files", "--type=service", "--no-legend", "--no-pager"]) } else { String::new() };
        let start: std::collections::HashMap<&str, &str> = files.lines().filter_map(|l| {
            let mut f = l.split_whitespace();
            Some((f.next()?, f.next()?))
        }).collect();
        let mut out: Vec<Service> = units
            .lines()
            .filter_map(|l| {
                let mut f = l.split_whitespace();
                let unit = f.next()?;
                let _load = f.next()?;
                let active = f.next()?;
                let sub = f.next()?;
                let desc: Vec<&str> = f.collect();
                let name = unit.trim_end_matches(".service").to_string();
                let mut s = sub.to_string();
                if let Some(c) = s.get_mut(0..1) {
                    c.make_ascii_uppercase();
                }
                Some(Service {
                    display: if desc.is_empty() { name.clone() } else { desc.join(" ") },
                    name: unit.into(),
                    state: s,
                    running: active == "active",
                    start: start.get(unit).map(|s| s.to_string()).unwrap_or_default(),
                    pid: 0,
                    description: String::new(),
                })
            })
            .collect();
        out.sort_by_key(|s| s.display.to_lowercase());
        out
    }

    pub fn service_action(name: &str, action: ServiceAction) -> Result<(), String> {
        let verb = match action {
            ServiceAction::Start => "start",
            ServiceAction::Stop => "stop",
            ServiceAction::Restart => "restart",
        };
        let o = Command::new("systemctl").args([verb, name]).output().map_err(|e| e.to_string())?;
        if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
    }
}
