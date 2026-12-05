//! Which processes have a file (or anything inside a folder) open, and which files.
//!
//! Windows, with administrator rights: every open file handle in the system is looked at, the way
//! Process Explorer does it, so nothing is missed and each holder's files are known. Without them,
//! the Restart Manager answers (the service Explorer uses for "the file is open in another
//! program"); it misses some holders and does not say which file. Linux reads each process's
//! open files under /proc, which without root covers the user's own processes.

#[derive(Clone, Debug, PartialEq)]
pub struct Locker {
    pub pid: u32,
    pub name: String,
    /// the service's name, when the process is a service
    pub service: String,
    /// for a folder, what inside it the process holds open, relative to the folder ("" for the
    /// folder itself); for a file, empty
    pub files: Vec<String>,
    /// how it has it: holding it open (which keeps it from being moved or deleted), or only showing
    /// it in a window, which editors such as Notepad do after reading the file and letting go
    pub how: How,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum How {
    #[default]
    Holds,
    /// a window title has the full path
    Shows,
    /// a window title has the name only
    ProbablyShows,
}

/// Whether a window title shows `path`: Some(true) when it has the full path, Some(false) when it
/// has the file or folder name as a whole word (Notepad shows only the name), None otherwise.
pub fn title_shows(title: &str, path: &str, name: &str) -> Option<bool> {
    let t = title.to_lowercase();
    if t.contains(&path.to_lowercase()) {
        return Some(true);
    }
    let n = name.to_lowercase();
    if n.len() < 3 {
        return None;
    }
    let mut from = 0;
    while let Some(i) = t[from..].find(&n) {
        let a = from + i;
        let b = a + n.len();
        let before = t[..a].chars().next_back();
        let after = t[b..].chars().next();
        // a word of its own: not part of "ping.csv.bak" or "myping.csv"
        let edge = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '.' || c == '_' || c == '-'));
        if edge(before) && edge(after) {
            return Some(false);
        }
        from = b;
    }
    None
}

/// at most this many files of a folder are checked
#[cfg(windows)]
const FOLDER_FILES: usize = 4000;

#[cfg(windows)]
/// The files to check for `path`: the file itself, or the files in a folder and its subfolders.
fn files_of(path: &std::path::Path) -> Vec<std::path::PathBuf> {
    if !path.is_dir() {
        return vec![path.to_path_buf()];
    }
    let mut out = Vec::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                stack.push(e.path());
            } else if t.is_file() {
                out.push(e.path());
                if out.len() >= FOLDER_FILES {
                    return out;
                }
            }
        }
    }
    out
}

/// Everything holding `path` open; for a folder, anything holding a file inside it.
pub fn who_uses(path: &str) -> Result<Vec<Locker>, String> {
    let p = std::path::Path::new(path.trim().trim_matches('"'));
    if !p.exists() {
        return Err("No file or folder at that path.".into());
    }
    let found = imp::who_uses(p)?;
    // one entry per process, with all its files
    let mut v: Vec<Locker> = Vec::new();
    for l in found {
        match v.iter_mut().find(|x| x.pid == l.pid) {
            Some(x) => {
                if x.name.is_empty() {
                    x.name = l.name;
                }
                if x.service.is_empty() {
                    x.service = l.service;
                }
                for f in l.files {
                    if !x.files.contains(&f) {
                        x.files.push(f);
                    }
                }
            }
            None => v.push(l),
        }
    }
    // programs showing it in a window (editors read the file and let go of it)
    let full = p.to_string_lossy().to_string();
    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    for (pid, pname, title) in imp::windows() {
        let Some(certain) = title_shows(&title, &full, &name) else { continue };
        if v.iter().any(|x| x.pid == pid) {
            continue;
        }
        v.push(Locker { pid, name: pname, service: String::new(), files: Vec::new(), how: if certain { How::Shows } else { How::ProbablyShows } });
    }
    for l in &mut v {
        l.files.sort();
    }
    v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.pid.cmp(&b.pid)));
    Ok(v)
}

#[cfg(windows)]
mod imp {
    use super::{Locker, files_of};
    use windows_sys::Win32::Foundation::ERROR_MORE_DATA;
    use windows_sys::Win32::System::RestartManager::{CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources, RmStartSession};

    fn text(w: &[u16]) -> String {
        String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])
    }

    pub fn who_uses(path: &std::path::Path) -> Result<Vec<Locker>, String> {
        // The handle scan sees every process with administrator rights and the user's own without;
        // the Restart Manager adds services and other users' programs for a single file (for a
        // folder it would have to register every file, which takes seconds).
        let mut v = super::handles::scan(path);
        if !path.is_dir() {
            match restart_manager(path) {
                Ok(r) => v.extend(r),
                Err(e) if v.is_empty() => return Err(e),
                Err(_) => {}
            }
        }
        Ok(v)
    }

    type Hwnd = *mut core::ffi::c_void;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(cb: unsafe extern "system" fn(Hwnd, isize) -> i32, lparam: isize) -> i32;
        fn IsWindowVisible(h: Hwnd) -> i32;
        fn GetWindowTextW(h: Hwnd, buf: *mut u16, len: i32) -> i32;
        fn GetWindowThreadProcessId(h: Hwnd, pid: *mut u32) -> u32;
    }

    unsafe extern "system" fn each(h: Hwnd, lp: isize) -> i32 {
        unsafe {
            if IsWindowVisible(h) == 0 {
                return 1;
            }
            let mut buf = [0u16; 512];
            let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
            if n <= 0 {
                return 1;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            let out = &mut *(lp as *mut Vec<(u32, String)>);
            out.push((pid, String::from_utf16_lossy(&buf[..n as usize])));
        }
        1
    }

    /// every visible top-level window: its process id, the program's name, and the title
    pub fn windows() -> Vec<(u32, String, String)> {
        let mut list: Vec<(u32, String)> = Vec::new();
        unsafe { EnumWindows(each, &mut list as *mut _ as isize) };
        let me = std::process::id();
        list.into_iter()
            .filter(|(pid, _)| *pid != me && *pid != 0)
            .map(|(pid, title)| {
                use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
                let mut name = String::new();
                unsafe {
                    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if !h.is_null() {
                        let mut buf = [0u16; 1024];
                        let mut n = buf.len() as u32;
                        if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0 {
                            let p = String::from_utf16_lossy(&buf[..n as usize]);
                            name = p.rsplit('\\').next().unwrap_or(&p).trim_end_matches(".exe").to_string();
                        }
                        windows_sys::Win32::Foundation::CloseHandle(h);
                    }
                }
                (pid, name, title)
            })
            .collect()
    }

    fn restart_manager(path: &std::path::Path) -> Result<Vec<Locker>, String> {
        let files: Vec<Vec<u16>> = files_of(path).iter().map(|f| f.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect()).collect();
        if files.is_empty() {
            return Ok(Vec::new());
        }
        let ptrs: Vec<*const u16> = files.iter().map(|f| f.as_ptr()).collect();
        unsafe {
            let mut session = 0u32;
            let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
            let e = RmStartSession(&mut session, 0, key.as_mut_ptr());
            if e != 0 {
                return Err(format!("Windows could not check the file (error {e})."));
            }
            let result = (|| {
                // registered in chunks; the Restart Manager takes many files per call
                for chunk in ptrs.chunks(500) {
                    let e = RmRegisterResources(session, chunk.len() as u32, chunk.as_ptr(), 0, std::ptr::null(), 0, std::ptr::null());
                    if e != 0 {
                        return Err(format!("Windows could not check the file (error {e})."));
                    }
                }
                let mut list: Vec<RM_PROCESS_INFO> = Vec::new();
                for _ in 0..4 {
                    let (mut needed, mut n, mut reasons) = (0u32, list.len() as u32, 0u32);
                    let e = RmGetList(session, &mut needed, &mut n, if list.is_empty() { std::ptr::null_mut() } else { list.as_mut_ptr() }, &mut reasons);
                    if e == 0 {
                        list.truncate(n as usize);
                        return Ok(list
                            .iter()
                            .map(|i| Locker { pid: i.Process.dwProcessId, name: text(&i.strAppName), service: text(&i.strServiceShortName), files: Vec::new(), how: super::How::Holds })
                            .collect());
                    }
                    if e != ERROR_MORE_DATA {
                        return Err(format!("Windows could not list what uses the file (error {e})."));
                    }
                    list = vec![RM_PROCESS_INFO::default(); needed as usize + 4];
                }
                Err("The list of programs kept changing; try again.".into())
            })();
            RmEndSession(session);
            result
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Locker;

    /// window titles are not read on Linux
    pub fn windows() -> Vec<(u32, String, String)> {
        Vec::new()
    }

    pub fn who_uses(path: &std::path::Path) -> Result<Vec<Locker>, String> {
        let target = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
        let dir = target.is_dir();
        let hit = |p: &std::path::Path| if dir { p.starts_with(&target) } else { p == target };
        let mut out = Vec::new();
        let Ok(procs) = std::fs::read_dir("/proc") else { return Ok(out) };
        for e in procs.flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
            let base = e.path();
            // for a folder, each hit relative to it ("" for the folder itself)
            let rel = |p: &std::path::Path| p.strip_prefix(&target).map(|r| r.to_string_lossy().to_string()).unwrap_or_default();
            let mut files: Vec<String> = Vec::new();
            let mut uses = false;
            let links = std::fs::read_link(base.join("cwd")).into_iter().chain(std::fs::read_dir(base.join("fd")).into_iter().flatten().flatten().filter_map(|fd| std::fs::read_link(fd.path()).ok()));
            for l in links {
                if hit(&l) {
                    uses = true;
                    let r = rel(&l);
                    if dir && !files.contains(&r) {
                        files.push(r);
                    }
                }
            }
            if uses {
                let name = std::fs::read_to_string(base.join("comm")).unwrap_or_default().trim().to_string();
                out.push(Locker { pid, name, service: String::new(), files, how: super::How::Holds });
            }
        }
        Ok(out)
    }
}

/// Every open file handle in the system, the way Process Explorer finds them: the system's
/// handle table, each file handle copied into Nyx and asked for its path. Other users' processes
/// and services can be opened for this only with administrator rights; without them, the scan
/// covers the user's own programs.
#[cfg(windows)]
mod handles {
    use super::Locker;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK, GetFileType, GetFinalPathNameByHandleW, OPEN_EXISTING};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcess, PROCESS_DUP_HANDLE, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Entry {
        object: *mut c_void,
        pid: usize,
        handle: usize,
        access: u32,
        backtrace: u16,
        type_index: u16,
        attributes: u32,
        reserved: u32,
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
    }
    /// SystemExtendedHandleInformation
    const EXTENDED_HANDLES: u32 = 64;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;

    /// the system's handle table: (count, entries)
    fn table() -> Vec<Entry> {
        let mut len: usize = 8 << 20;
        for _ in 0..6 {
            let mut buf = vec![0u8; len];
            let mut ret = 0u32;
            let st = unsafe { NtQuerySystemInformation(EXTENDED_HANDLES, buf.as_mut_ptr().cast(), len as u32, &mut ret) };
            if st == STATUS_INFO_LENGTH_MISMATCH {
                len = (ret as usize).max(len * 2) + (1 << 20);
                continue;
            }
            if st < 0 {
                return Vec::new();
            }
            let count = unsafe { (buf.as_ptr() as *const usize).read_unaligned() };
            let head = 2 * std::mem::size_of::<usize>();
            let max = (buf.len() - head) / std::mem::size_of::<Entry>();
            let base = unsafe { buf.as_ptr().add(head) as *const Entry };
            return (0..count.min(max)).map(|i| unsafe { base.add(i).read_unaligned() }).collect();
        }
        Vec::new()
    }

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn final_path(h: HANDLE) -> Option<String> {
        let mut buf = [0u16; 1024];
        let n = unsafe { GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
        if n == 0 || n >= buf.len() {
            return None;
        }
        let p = String::from_utf16_lossy(&buf[..n]);
        Some(p.strip_prefix(r"\\?\UNC\").map(|r| format!(r"\\{r}")).or_else(|| p.strip_prefix(r"\\?\").map(String::from)).unwrap_or(p))
    }

    fn exe_name(proc_handle: HANDLE) -> String {
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        if unsafe { QueryFullProcessImageNameW(proc_handle, 0, buf.as_mut_ptr(), &mut n) } == 0 {
            return String::new();
        }
        let p = String::from_utf16_lossy(&buf[..n as usize]);
        p.rsplit('\\').next().unwrap_or(&p).trim_end_matches(".exe").to_string()
    }

    pub fn scan(target: &std::path::Path) -> Vec<Locker> {
        // the target as Windows writes final paths, to compare without regard to case
        let Some(want) = ({
            let t = w(&target.to_string_lossy());
            let h = unsafe { CreateFileW(t.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE | 4, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, std::ptr::null_mut()) };
            if h.is_null() || h == -1isize as HANDLE {
                None
            } else {
                let p = final_path(h);
                // this handle also tells which type number files have in the handle table
                unsafe { CloseHandle(h) };
                p
            }
        }) else {
            return Vec::new();
        };
        let want_l = want.to_lowercase();
        let dir = target.is_dir();
        let under = |p: &str| {
            let l = p.to_lowercase();
            l == want_l || (dir && l.starts_with(&want_l) && l[want_l.len()..].starts_with('\\'))
        };
        // the "File" type's number: from a handle Nyx opens itself
        let me = unsafe { GetCurrentProcessId() } as usize;
        let probe_path = w(&std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_default());
        let probe = unsafe { CreateFileW(probe_path.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE | 4, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
        let entries = table();
        let file_type = entries.iter().find(|e| e.pid == me && e.handle == probe as usize).map(|e| e.type_index);
        unsafe { CloseHandle(probe) };
        let Some(file_type) = file_type else { return Vec::new() };

        let this = unsafe { GetCurrentProcess() };
        let mut procs: HashMap<usize, HANDLE> = HashMap::new();
        let mut found: HashMap<usize, Vec<String>> = HashMap::new();
        for e in entries.iter().filter(|e| e.type_index == file_type && e.pid > 4) {
            // these access masks mark synchronous named pipes, which can hang whatever asks about them;
            // everything else is asked its type first, which does not block
            if e.access == 0x0012_019F || e.access == 0x001A_019F {
                continue;
            }
            let ph = *procs.entry(e.pid).or_insert_with(|| unsafe { OpenProcess(PROCESS_DUP_HANDLE | PROCESS_QUERY_LIMITED_INFORMATION, 0, e.pid as u32) });
            if ph.is_null() {
                continue;
            }
            let mut dup: HANDLE = std::ptr::null_mut();
            if unsafe { DuplicateHandle(ph, e.handle as HANDLE, this, &mut dup, 0, 0, DUPLICATE_SAME_ACCESS) } == 0 {
                continue;
            }
            if unsafe { GetFileType(dup) } == FILE_TYPE_DISK
                && let Some(p) = final_path(dup)
                && under(&p)
            {
                let rel = if dir { p.get(want.len()..).unwrap_or("").trim_start_matches('\\').to_string() } else { String::new() };
                let v = found.entry(e.pid).or_default();
                if (dir || v.is_empty()) && !v.contains(&rel) {
                    v.push(rel);
                }
            }
            unsafe { CloseHandle(dup) };
        }
        let out = found
            .into_iter()
            .map(|(pid, files)| Locker {
                pid: pid as u32,
                name: procs.get(&pid).map(|&h| exe_name(h)).unwrap_or_default(),
                service: String::new(),
                files: if dir { files } else { Vec::new() },
                how: super::How::Holds,
            })
            .collect();
        for h in procs.into_values().filter(|h| !h.is_null()) {
            unsafe { CloseHandle(h) };
        }
        out
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_window_titles() {
        let full = r"C:\Users\me\Downloads\ping.csv";
        assert_eq!(super::title_shows(r"C:\Users\me\Downloads\ping.csv - Notepad++", full, "ping.csv"), Some(true));
        assert_eq!(super::title_shows("ping.csv - Notepad", full, "ping.csv"), Some(false));
        assert_eq!(super::title_shows("*ping.csv - Notepad", full, "ping.csv"), Some(false));
        assert_eq!(super::title_shows("myping.csv - Notepad", full, "ping.csv"), None);
        assert_eq!(super::title_shows("ping.csv.bak - Notepad", full, "ping.csv"), None);
    }

    #[test]
    fn finds_this_process_holding_a_file() {
        let dir = std::env::temp_dir().join(format!("nyx-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("held.txt");
        let held = std::fs::File::create(&f).unwrap();
        let me = std::process::id();
        let by_file = super::who_uses(&f.to_string_lossy()).unwrap();
        let by_dir = super::who_uses(&dir.to_string_lossy()).unwrap();
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(by_file.iter().any(|l| l.pid == me), "{by_file:?}");
        assert!(by_dir.iter().any(|l| l.pid == me), "{by_dir:?}");
        assert!(super::who_uses("/no/such/file/anywhere").is_err());
    }
}
