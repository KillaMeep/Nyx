//! Memory cleaning, and Nyx's own "start at sign-in" entry.
//!
//! On Windows the cleaner can trim every process's working set (pages move to the standby list and come
//! back on demand), shrink the system file cache, write out the modified page list and empty the standby
//! list. The last three need administrator rights. On Linux it asks the kernel to drop clean caches, which
//! needs root. Nothing here frees memory a program still needs: trimmed pages are read back when touched.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CleanOptions {
    /// Trim the working set of every process Nyx may open (all of them when elevated).
    pub working_sets: bool,
    /// Shrink the system file cache working set.
    pub file_cache: bool,
    /// Write modified pages to disk so they become standby.
    pub modified: bool,
    /// Empty the whole standby list.
    pub standby: bool,
    /// Empty only the low-priority part of the standby list (used when `standby` is off).
    pub low_standby: bool,
}

impl Default for CleanOptions {
    fn default() -> Self {
        Self { working_sets: true, file_cache: true, modified: false, standby: true, low_standby: false }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CleanReport {
    pub in_use_before: u64,
    pub in_use_after: u64,
    pub cache_before: u64,
    pub cache_after: u64,
    /// How many processes had their working set trimmed, and how many bytes left their working sets.
    pub trimmed: usize,
    pub trimmed_bytes: u64,
    /// Steps that were asked for but need administrator or root rights.
    pub needs_admin: Vec<&'static str>,
}

impl CleanReport {
    pub fn summary(&self) -> String {
        let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
        let apps = self.in_use_before.saturating_sub(self.in_use_after);
        let cache = self.cache_before.saturating_sub(self.cache_after);
        let mut parts = Vec::new();
        if self.trimmed > 0 {
            parts.push(format!("Trimmed {:.2} GB from {} processes", gb(self.trimmed_bytes), self.trimmed));
        }
        if apps > 0 {
            parts.push(format!("{:.2} GB less in use", gb(apps)));
        }
        if cache > 0 {
            parts.push(format!("{:.2} GB of cache freed", gb(cache)));
        }
        let mut s = if parts.is_empty() { "Nothing to free".to_string() } else { parts.join(", ") };
        if !self.needs_admin.is_empty() {
            s += &format!(". {} needs {}", self.needs_admin.join(", "), if cfg!(windows) { "administrator rights" } else { "root" });
        }
        s
    }
}

pub use imp::{autostart, clean, is_elevated, local_time, set_autostart};

/// Whether these options include work only an administrator (or root) may do.
pub fn needs_admin(o: &CleanOptions) -> bool {
    if cfg!(windows) { o.file_cache || o.modified || o.standby || o.low_standby } else { true }
}

/// Runs the cleaner in a short-lived copy of Nyx that has administrator rights (Windows shows its
/// permission prompt), waits for it, and returns what it freed. Nyx itself keeps running as it is.
/// Ok(None) when the person said no. `dry` makes the helper skip the actual cleaning (for testing).
pub fn clean_elevated(o: &CleanOptions, dry: bool) -> Result<Option<CleanReport>, String> {
    let out = std::env::temp_dir().join(format!("nyx-clean-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let mut args = vec!["--clean-helper".to_string()];
    for (on, name) in [(o.working_sets, "ws"), (o.file_cache, "fc"), (o.modified, "mod"), (o.standby, "sb"), (o.low_standby, "lsb")] {
        if on {
            args.push(name.into());
        }
    }
    if dry {
        args.push("dry".into());
    }
    args.push(out.to_string_lossy().into_owned());
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    if !imp::run_elevated_and_wait(&refs)? {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&out).map_err(|_| "The cleaner did not report back.".to_string())?;
    let _ = std::fs::remove_file(&out);
    let n: Vec<u64> = text.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    if n.len() < 6 {
        return Err("The cleaner did not report back.".into());
    }
    Ok(Some(CleanReport { in_use_before: n[0], in_use_after: n[1], cache_before: n[2], cache_after: n[3], trimmed: n[4] as usize, trimmed_bytes: n[5], needs_admin: Vec::new() }))
}

/// The elevated helper's side of `clean_elevated`: `nyx --clean-helper [ws] [fc] [mod] [sb] [lsb] [dry] <out file>`.
/// Cleans every process it can open and writes the numbers to the file. Returns the exit code.
pub fn helper_main(args: &[String]) -> i32 {
    let Some(out) = args.last() else { return 2 };
    let has = |k: &str| args.iter().any(|a| a == k);
    let o = CleanOptions { working_sets: has("ws"), file_cache: has("fc"), modified: has("mod"), standby: has("sb"), low_standby: has("lsb") };
    let r = if has("dry") { CleanReport::default() } else { clean(o, &imp::all_pids()) };
    let s = format!("{} {} {} {} {} {}", r.in_use_before, r.in_use_after, r.cache_before, r.cache_after, r.trimmed, r.trimmed_bytes);
    if std::fs::write(out, s).is_ok() { 0 } else { 1 }
}

/// Runs this executable with administrator rights and `args`, hidden, and waits for it.
/// Ok(false) when the person said no at the prompt.
pub fn run_elevated_hidden(args: &[&str]) -> Result<bool, String> {
    imp::run_elevated_and_wait(args)
}

/// Starts Nyx again with administrator rights, which shows the Windows permission prompt.
/// Ok(true) when the new copy started; Ok(false) when the person said no. Not offered on Linux.
pub fn relaunch_elevated(args: &[&str]) -> Result<bool, String> {
    imp::relaunch_elevated(args)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::ProcessStatus::{EmptyWorkingSet, GetPerformanceInfo, GetProcessMemoryInfo, PERFORMANCE_INFORMATION, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA};

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSetSystemInformation(class: u32, info: *mut c_void, len: u32) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetSystemFileCacheSize(min: usize, max: usize, flags: u32) -> i32;
    }

    const SYSTEM_MEMORY_LIST_INFORMATION: u32 = 80;
    const MEMORY_EMPTY_WORKING_SETS: i32 = 2;
    const MEMORY_FLUSH_MODIFIED_LIST: i32 = 3;
    const MEMORY_PURGE_STANDBY_LIST: i32 = 4;
    const MEMORY_PURGE_LOW_PRIORITY_STANDBY_LIST: i32 = 5;

    fn wz(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn token() -> Option<HANDLE> {
        let mut t: HANDLE = std::ptr::null_mut();
        (unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES, &mut t) } != 0).then_some(t)
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(hwnd: *mut c_void, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
    }

    pub fn relaunch_elevated(args: &[&str]) -> Result<bool, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let params = args.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.to_string() }).collect::<Vec<_>>().join(" ");
        let (op, file, p) = (wz("runas"), wz(&exe.to_string_lossy()), wz(&params));
        let r = unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), file.as_ptr(), p.as_ptr(), std::ptr::null(), 1) };
        if r > 32 {
            return Ok(true);
        }
        // ERROR_CANCELLED: the person chose No at the prompt
        if unsafe { GetLastError() } == 1223 { Ok(false) } else { Err("Windows could not start Nyx with administrator rights.".into()) }
    }

    #[repr(C)]
    struct ShellExecuteInfo {
        size: u32,
        mask: u32,
        hwnd: *mut c_void,
        verb: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
        inst: *mut c_void,
        idlist: *mut c_void,
        class: *const u16,
        hkey: *mut c_void,
        hotkey: u32,
        icon: *mut c_void,
        process: HANDLE,
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteExW(info: *mut ShellExecuteInfo) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn WaitForSingleObject(h: HANDLE, ms: u32) -> u32;
        fn K32EnumProcesses(pids: *mut u32, bytes: u32, needed: *mut u32) -> i32;
    }

    /// Runs this executable elevated with `args`, hidden, and waits for it. Ok(false) when declined.
    pub fn run_elevated_and_wait(args: &[&str]) -> Result<bool, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let params = args.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.to_string() }).collect::<Vec<_>>().join(" ");
        let (op, file, p) = (wz("runas"), wz(&exe.to_string_lossy()), wz(&params));
        let mut info: ShellExecuteInfo = unsafe { std::mem::zeroed() };
        info.size = size_of::<ShellExecuteInfo>() as u32;
        // SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC
        info.mask = 0x40 | 0x100;
        info.verb = op.as_ptr();
        info.file = file.as_ptr();
        info.params = p.as_ptr();
        info.show = 0;
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            return if unsafe { GetLastError() } == 1223 { Ok(false) } else { Err("Windows could not start the cleaner with administrator rights.".into()) };
        }
        if !info.process.is_null() {
            // the deep steps take a few seconds at most; don't hang forever on a stuck helper
            unsafe { WaitForSingleObject(info.process, 120_000) };
            unsafe { CloseHandle(info.process) };
        }
        Ok(true)
    }

    pub fn all_pids() -> Vec<u32> {
        let mut v = vec![0u32; 4096];
        let mut needed = 0u32;
        if unsafe { K32EnumProcesses(v.as_mut_ptr(), (v.len() * 4) as u32, &mut needed) } == 0 {
            return Vec::new();
        }
        v.truncate(needed as usize / 4);
        v
    }

    pub fn is_elevated() -> bool {
        let Some(t) = token() else { return false };
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut n = 0u32;
        let ok = unsafe { GetTokenInformation(t, TokenElevation, (&mut e as *mut TOKEN_ELEVATION).cast(), size_of::<TOKEN_ELEVATION>() as u32, &mut n) } != 0;
        unsafe { CloseHandle(t) };
        ok && e.TokenIsElevated != 0
    }

    /// Turns on a privilege the token holds but has disabled. False when the token does not hold it.
    fn enable(name: &str) -> bool {
        let Some(t) = token() else { return false };
        let mut tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: unsafe { std::mem::zeroed() }, Attributes: SE_PRIVILEGE_ENABLED }] };
        let n = wz(name);
        let mut ok = unsafe { LookupPrivilegeValueW(std::ptr::null(), n.as_ptr(), &mut tp.Privileges[0].Luid) } != 0;
        if ok {
            ok = unsafe { AdjustTokenPrivileges(t, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut()) } != 0 && unsafe { GetLastError() } == 0;
        }
        unsafe { CloseHandle(t) };
        ok
    }

    fn list_command(cmd: i32) -> bool {
        let mut c = cmd;
        unsafe { NtSetSystemInformation(SYSTEM_MEMORY_LIST_INFORMATION, (&mut c as *mut i32).cast(), 4) >= 0 }
    }

    /// (bytes in use, bytes of cache)
    fn snapshot() -> (u64, u64) {
        let mut p: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
        p.cb = size_of::<PERFORMANCE_INFORMATION>() as u32;
        if unsafe { GetPerformanceInfo(&mut p, p.cb) } == 0 {
            return (0, 0);
        }
        let page = p.PageSize as u64;
        ((p.PhysicalTotal - p.PhysicalAvailable) as u64 * page, p.SystemCache as u64 * page)
    }

    pub fn clean(o: CleanOptions, pids: &[u32]) -> CleanReport {
        let (in_use_before, cache_before) = snapshot();
        let mut r = CleanReport { in_use_before, cache_before, ..Default::default() };
        let lists = enable("SeProfileSingleProcessPrivilege");
        let quota = enable("SeIncreaseQuotaPrivilege");

        if o.working_sets {
            let ws = |h| {
                let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
                c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                if unsafe { GetProcessMemoryInfo(h, &mut c, c.cb) } != 0 { c.WorkingSetSize as u64 } else { 0 }
            };
            let me = std::process::id();
            for &pid in pids.iter().filter(|&&p| p > 4 && p != me) {
                let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, 0, pid) };
                if h.is_null() {
                    continue;
                }
                let before = ws(h);
                if unsafe { EmptyWorkingSet(h) } != 0 {
                    r.trimmed += 1;
                    r.trimmed_bytes += before.saturating_sub(ws(h));
                }
                unsafe { CloseHandle(h) };
            }
            // elevated: also trims what Nyx cannot open, such as protected services and the system
            if lists {
                list_command(MEMORY_EMPTY_WORKING_SETS);
            }
        }
        if o.file_cache && !(quota && unsafe { SetSystemFileCacheSize(usize::MAX, usize::MAX, 0) } != 0) {
            r.needs_admin.push("Shrinking the file cache");
        }
        if o.modified && !(lists && list_command(MEMORY_FLUSH_MODIFIED_LIST)) {
            r.needs_admin.push("Writing out modified pages");
        }
        if o.standby || o.low_standby {
            let cmd = if o.standby { MEMORY_PURGE_STANDBY_LIST } else { MEMORY_PURGE_LOW_PRIORITY_STANDBY_LIST };
            if !(lists && list_command(cmd)) {
                r.needs_admin.push("Emptying the standby list");
            }
        }
        (r.in_use_after, r.cache_after) = snapshot();
        r
    }

    /// Local wall-clock time as "3:41 PM".
    pub fn local_time() -> String {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
        let h = t.wHour % 12;
        format!("{}:{:02} {}", if h == 0 { 12 } else { h }, t.wMinute, if t.wHour < 12 { "AM" } else { "PM" })
    }

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    pub fn autostart() -> bool {
        let (p, n) = (wz(RUN), wz("Nyx"));
        let mut size = 0u32;
        unsafe { RegGetValueW(HKEY_CURRENT_USER, p.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) == 0 }
    }

    pub fn set_autostart(on: bool) -> Result<(), String> {
        let p = wz(RUN);
        let mut k: HKEY = std::ptr::null_mut();
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, p.as_ptr(), 0, KEY_SET_VALUE, &mut k) } != 0 {
            return Err("Could not open the Run key.".into());
        }
        let n = wz("Nyx");
        let r = if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let v = wz(&format!("\"{}\" --minimized", exe.display()));
            unsafe { RegSetValueExW(k, n.as_ptr(), 0, REG_SZ, v.as_ptr().cast(), (v.len() * 2) as u32) }
        } else {
            let r = unsafe { RegDeleteValueW(k, n.as_ptr()) };
            if r == 2 { 0 } else { r } // already absent
        };
        unsafe { RegCloseKey(k) };
        if r == 0 { Ok(()) } else { Err(format!("Windows refused the change (error {r}).")) }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::path::PathBuf;

    pub fn run_elevated_and_wait(_args: &[&str]) -> Result<bool, String> {
        Err("Run Nyx as root to use these steps.".into())
    }

    pub fn all_pids() -> Vec<u32> {
        Vec::new()
    }

    pub fn relaunch_elevated(_args: &[&str]) -> Result<bool, String> {
        Err("Run Nyx as root to clean caches.".into())
    }

    pub fn is_elevated() -> bool {
        unsafe { libc::geteuid() == 0 }
    }

    /// (bytes in use, bytes of cache) from /proc/meminfo
    fn snapshot() -> (u64, u64) {
        let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let get = |k: &str| text.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) * 1024;
        (get("MemTotal:").saturating_sub(get("MemAvailable:")), get("Cached:") + get("Buffers:"))
    }

    pub fn clean(o: CleanOptions, _pids: &[u32]) -> CleanReport {
        let (in_use_before, cache_before) = snapshot();
        let mut r = CleanReport { in_use_before, cache_before, ..Default::default() };
        if o.file_cache || o.standby || o.low_standby || o.modified {
            let _ = std::process::Command::new("sync").status();
            // 1 drops the page cache; 3 also drops reclaimable dentries and inodes
            let level = if o.file_cache { "3" } else { "1" };
            if std::fs::write("/proc/sys/vm/drop_caches", level).is_err() {
                r.needs_admin.push("Dropping caches");
            }
        }
        (r.in_use_after, r.cache_after) = snapshot();
        r
    }

    pub fn local_time() -> String {
        let out = std::process::Command::new("date").arg("+%-I:%M %p").output().ok();
        out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
    }

    fn entry() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("autostart").join("nyx.desktop"))
    }

    pub fn autostart() -> bool {
        entry().is_some_and(|p| p.exists())
    }

    pub fn set_autostart(on: bool) -> Result<(), String> {
        let p = entry().ok_or("No home folder.")?;
        if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::write(&p, format!("[Desktop Entry]\nType=Application\nName=Nyx\nIcon=nyx\nExec=\"{}\" --minimized\nX-GNOME-Autostart-enabled=true\n", exe.display())).map_err(|e| e.to_string())
        } else {
            match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            }
        }
    }
}
