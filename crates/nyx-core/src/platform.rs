//! OS-specific readings and actions that the cross-platform base does not cover.

/// Extra memory and system figures. Fields a platform cannot report stay `None`
/// and the UI shows them as unavailable instead of guessing.
#[derive(Clone, Debug, Default)]
pub struct OsExtra {
    pub cached: Option<u64>,
    pub committed: Option<u64>,
    pub commit_limit: Option<u64>,
    pub paged_pool: Option<u64>,
    pub nonpaged_pool: Option<u64>,
    pub modified: Option<u64>,
    /// cached pages ready to be handed out (Windows' standby list)
    pub standby: Option<u64>,
    /// pages holding nothing (free plus zeroed)
    pub free: Option<u64>,
    /// how fast the processors run against their base speed, in percent (Windows' "% Processor Performance")
    pub perf_pct: Option<f64>,
    pub threads: Option<u64>,
    pub handles: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcAction {
    End,
    Suspend,
    Resume,
}

pub fn proc_action(pid: u32, action: ProcAction) -> Result<(), String> {
    imp::proc_action(pid, action)
}

/// Parts of the Windows desktop that are restarted rather than ended: without them there is no
/// taskbar, Start menu, search or typing until they come back.
pub fn restartable(name: &str) -> bool {
    const SHELL: [&str; 7] = [
        "explorer.exe",
        "startmenuexperiencehost.exe",
        "searchhost.exe",
        "shellexperiencehost.exe",
        "textinputhost.exe",
        "widgets.exe",
        "ctfmon.exe",
    ];
    cfg!(windows) && SHELL.contains(&name.to_ascii_lowercase().as_str())
}

/// Ends the processes (every process of one program), then starts the program again unless Windows
/// brings it back by itself within a few seconds. Explorer counts as back only when the taskbar is,
/// since a second explorer.exe may just be a folder window. Start, Search and the other packaged
/// hosts are reactivated by Windows, so only Explorer and ctfmon are started by hand.
pub fn restart(pids: &[u32], name: &str, exe: &str) -> Result<(), String> {
    // Explorer goes through the Restart Manager, the way installers restart it: it asks Explorer to
    // close and starts it again as the signed-in user, even when Nyx runs as administrator
    #[cfg(windows)]
    if name.eq_ignore_ascii_case("explorer.exe") && imp::restart_with_manager(pids) {
        return Ok(());
    }
    let mut err = None;
    for &pid in pids {
        if let Err(e) = proc_action(pid, ProcAction::End) {
            err.get_or_insert(e);
        }
    }
    if let (Some(e), 1) = (err, pids.len()) {
        return Err(e);
    }
    let (name, exe) = (name.to_ascii_lowercase(), exe.to_string());
    if name != "explorer.exe" && name != "ctfmon.exe" {
        return Ok(());
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(2500));
        let back = if name == "explorer.exe" {
            imp::taskbar_exists()
        } else {
            sysinfo::System::new().ok().is_some_and(|mut sys| {
                sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
                sys.processes().values().any(|p| p.name().eq_ignore_ascii_case(&name))
            })
        };
        if !back && !exe.is_empty() {
            let _ = std::process::Command::new(&exe).spawn();
        }
    });
    Ok(())
}

pub fn open_location(path: &str) -> Result<(), String> {
    imp::open_location(path)
}

pub(crate) fn os_extra() -> OsExtra {
    imp::os_extra()
}

#[cfg(windows)]
mod imp {
    use super::{OsExtra, ProcAction};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, HANDLE};
    use windows_sys::Win32::System::ProcessStatus::{K32GetPerformanceInfo, PERFORMANCE_INFORMATION};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME, PROCESS_TERMINATE};

    #[link(name = "user32")]
    unsafe extern "system" {
        fn FindWindowW(class: *const u16, title: *const u16) -> *mut core::ffi::c_void;
    }

    /// Whether the taskbar window exists, which is how one tells Explorer's shell is running.
    pub(super) fn taskbar_exists() -> bool {
        let class: Vec<u16> = "Shell_TrayWnd".encode_utf16().chain(Some(0)).collect();
        !unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) }.is_null()
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSuspendProcess(process: HANDLE) -> i32;
        fn NtResumeProcess(process: HANDLE) -> i32;
        fn NtTerminateProcess(process: HANDLE, status: i32) -> i32;
    }

    pub fn os_extra() -> OsExtra {
        let mut pi: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
        if unsafe { K32GetPerformanceInfo(&mut pi, size) } == 0 {
            return OsExtra::default();
        }
        let page = pi.PageSize as u64;
        let pdh = PDH.with(|p| p.borrow_mut().get_or_insert_with(Counters::open).read());
        OsExtra {
            cached: Some(pi.SystemCache as u64 * page),
            committed: Some(pi.CommitTotal as u64 * page),
            commit_limit: Some(pi.CommitLimit as u64 * page),
            paged_pool: Some(pi.KernelPaged as u64 * page),
            nonpaged_pool: Some(pi.KernelNonpaged as u64 * page),
            modified: pdh.0,
            standby: pdh.1,
            free: pdh.2,
            perf_pct: pdh.3,
            threads: Some(pi.ThreadCount as u64),
            handles: Some(pi.HandleCount as u64),
        }
    }

    use std::cell::RefCell;
    use windows_sys::Win32::System::Performance::{
        PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
    };

    thread_local! {
        static PDH: RefCell<Option<Counters>> = const { RefCell::new(None) };
    }

    /// Performance counters for the memory lists and the processor's real speed. They need no
    /// administrator rights (unlike the memory list query the cleaner uses). English names, so they
    /// work on every display language.
    struct Counters {
        query: PDH_HQUERY,
        c: Vec<PDH_HCOUNTER>,
    }

    impl Counters {
        const PATHS: [&str; 7] = [
            r"\Memory\Modified Page List Bytes",
            r"\Memory\Standby Cache Core Bytes",
            r"\Memory\Standby Cache Normal Priority Bytes",
            r"\Memory\Standby Cache Reserve Bytes",
            r"\Memory\Free & Zero Page List Bytes",
            r"\Processor Information(_Total)\% Processor Performance",
            r"\Memory\Available Bytes",
        ];

        fn open() -> Self {
            let mut query: PDH_HQUERY = std::ptr::null_mut();
            let mut c = Vec::new();
            if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } == 0 {
                for p in Self::PATHS {
                    let w: Vec<u16> = p.encode_utf16().chain(Some(0)).collect();
                    let mut h: PDH_HCOUNTER = std::ptr::null_mut();
                    unsafe { PdhAddEnglishCounterW(query, w.as_ptr(), 0, &mut h) };
                    c.push(h);
                }
                unsafe { PdhCollectQueryData(query) };
            }
            Self { query, c }
        }

        fn value(&self, i: usize) -> Option<f64> {
            let h = *self.c.get(i)?;
            if h.is_null() {
                return None;
            }
            let mut v = PDH_FMT_COUNTERVALUE::default();
            if unsafe { PdhGetFormattedCounterValue(h, PDH_FMT_DOUBLE, std::ptr::null_mut(), &mut v) } != 0 {
                return None;
            }
            Some(unsafe { v.Anonymous.doubleValue })
        }

        /// (modified, standby, free, processor performance %)
        fn read(&mut self) -> (Option<u64>, Option<u64>, Option<u64>, Option<f64>) {
            if self.query.is_null() || unsafe { PdhCollectQueryData(self.query) } != 0 {
                return (None, None, None, None);
            }
            let b = |i| self.value(i).map(|v| v as u64);
            let standby = match (b(1), b(2), b(3)) {
                (None, None, None) => None,
                (a, n, r) => Some(a.unwrap_or(0) + n.unwrap_or(0) + r.unwrap_or(0)),
            };
            (b(0), standby, b(4), self.value(5).filter(|&p| p > 0.0))
        }
    }

    /// What Windows answers when the process is already on its way out: ended, as far as Nyx is concerned.
    const STATUS_PROCESS_IS_TERMINATING: i32 = 0xC000_010A_u32 as i32;

    #[cfg(test)]
    #[test]
    fn ending_an_ended_process_is_fine() {
        let mut c = std::process::Command::new("cmd.exe").args(["/c", "pause"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
        assert_eq!(proc_action(c.id(), ProcAction::End), Ok(()));
        c.wait().unwrap();
        // the child's handle is still open here, so its number still leads to it
        assert_eq!(proc_action(c.id(), ProcAction::End), Ok(()));
        // far above any number Windows gives out
        assert_eq!(proc_action(u32::MAX - 3, ProcAction::End), Ok(()));
        assert!(proc_action(u32::MAX - 3, ProcAction::Suspend).is_err());
    }

    pub fn proc_action(pid: u32, action: ProcAction) -> Result<(), String> {
        let access = match action {
            ProcAction::End => PROCESS_TERMINATE,
            _ => PROCESS_SUSPEND_RESUME,
        };
        let h = unsafe { OpenProcess(access, 0, pid) };
        if h.is_null() {
            if unsafe { GetLastError() } == ERROR_INVALID_PARAMETER {
                // no process has this number any more
                return if matches!(action, ProcAction::End) { Ok(()) } else { Err(format!("Process {pid} has already ended.")) };
            }
            return Err(format!("Windows denied access to process {pid}. It may need Nyx to run as administrator."));
        }
        let ok = unsafe {
            match action {
                ProcAction::End => matches!(NtTerminateProcess(h, 1), 0.. | STATUS_PROCESS_IS_TERMINATING),
                ProcAction::Suspend => NtSuspendProcess(h) >= 0,
                ProcAction::Resume => NtResumeProcess(h) >= 0,
            }
        };
        unsafe { CloseHandle(h) };
        if ok { Ok(()) } else { Err(format!("Windows refused the request for process {pid}.")) }
    }

    /// opens the folder in File Explorer with the file selected
    /// Closes the processes and starts them again with the Restart Manager. False when it could
    /// not, and the caller falls back to ending them.
    pub fn restart_with_manager(pids: &[u32]) -> bool {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::RestartManager::{RM_UNIQUE_PROCESS, RmEndSession, RmForceShutdown, RmRegisterResources, RmRestart, RmShutdown, RmStartSession};
        use windows_sys::Win32::System::Threading::{GetProcessTimes, PROCESS_QUERY_LIMITED_INFORMATION};
        // the Restart Manager tells processes apart by id and start time
        let procs: Vec<RM_UNIQUE_PROCESS> = pids
            .iter()
            .filter_map(|&pid| unsafe {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if h.is_null() {
                    return None;
                }
                let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
                let (mut created, mut a, mut b, mut c) = (z, z, z, z);
                let ok = GetProcessTimes(h, &mut created, &mut a, &mut b, &mut c) != 0;
                CloseHandle(h);
                ok.then_some(RM_UNIQUE_PROCESS { dwProcessId: pid, ProcessStartTime: created })
            })
            .collect();
        if procs.is_empty() {
            return false;
        }
        let mut session = 0u32;
        let mut key = [0u16; 33];
        if unsafe { RmStartSession(&mut session, 0, key.as_mut_ptr()) } != 0 {
            return false;
        }
        let ok = unsafe {
            RmRegisterResources(session, 0, std::ptr::null(), procs.len() as u32, procs.as_ptr(), 0, std::ptr::null()) == 0
                && RmShutdown(session, RmForceShutdown as u32, None) == 0
                && RmRestart(session, 0, None) == 0
        };
        unsafe { RmEndSession(session) };
        ok
    }

    pub fn open_location(path: &str) -> Result<(), String> {
        use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
        use windows_sys::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};
        let p: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let init = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let item = ILCreateFromPathW(p.as_ptr());
            let ok = !item.is_null() && SHOpenFolderAndSelectItems(item, 0, std::ptr::null(), 0) >= 0;
            if !item.is_null() {
                ILFree(item);
            }
            if init >= 0 {
                CoUninitialize();
            }
            if ok { Ok(()) } else { Err("Could not open the folder.".into()) }
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{OsExtra, ProcAction};

    pub(super) fn taskbar_exists() -> bool {
        true
    }

    pub fn os_extra() -> OsExtra {
        let mut x = OsExtra::default();
        if let Ok(s) = std::fs::read_to_string("/proc/meminfo") {
            let get = |k: &str| -> Option<u64> {
                s.lines().find(|l| l.starts_with(k) && l[k.len()..].starts_with(':')).and_then(|l| {
                    l[k.len() + 1..].trim().trim_end_matches("kB").trim().parse::<u64>().ok().map(|v| v * 1024)
                })
            };
            let cached = get("Cached").unwrap_or(0) + get("Buffers").unwrap_or(0) + get("SReclaimable").unwrap_or(0);
            x.cached = Some(cached);
            x.committed = get("Committed_AS");
            x.commit_limit = get("CommitLimit");
            x.modified = Some(get("Dirty").unwrap_or(0) + get("Writeback").unwrap_or(0));
            x.free = get("MemFree");
        x.free = get("MemFree");
            x.nonpaged_pool = get("Unevictable");
            x.paged_pool = get("Slab");
        }
        if let Ok(s) = std::fs::read_to_string("/proc/loadavg") {
            x.threads = s.split_whitespace().nth(3).and_then(|f| f.split('/').nth(1)).and_then(|n| n.parse().ok());
        }
        x
    }

    pub fn proc_action(pid: u32, action: ProcAction) -> Result<(), String> {
        let sig = match action {
            ProcAction::End => libc::SIGTERM,
            ProcAction::Suspend => libc::SIGSTOP,
            ProcAction::Resume => libc::SIGCONT,
        };
        if unsafe { libc::kill(pid as libc::pid_t, sig) } == 0 {
            Ok(())
        } else {
            Err(format!("Could not signal process {pid}: {}", std::io::Error::last_os_error()))
        }
    }

    pub fn open_location(path: &str) -> Result<(), String> {
        let dir = std::path::Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        std::process::Command::new("xdg-open").arg(dir).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::{OsExtra, ProcAction};
    pub fn os_extra() -> OsExtra { OsExtra::default() }
    pub(super) fn taskbar_exists() -> bool { true }
    pub fn proc_action(_: u32, _: ProcAction) -> Result<(), String> { Err("Not supported on this OS".into()) }
    pub fn open_location(_: &str) -> Result<(), String> { Err("Not supported on this OS".into()) }
}
