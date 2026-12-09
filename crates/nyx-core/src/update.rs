//! Updates Nyx in place from the release server (updates.fluxure.org/nyx/latest.json, written by
//! `nyx-release`). A build is installed only if it is newer and carries a valid signature from
//! the Nyx release key, whose public half is built in (`update.pub`). The download replaces the
//! running executable: Windows lets a running exe be renamed, so it is moved aside to `nyx.old`
//! (removed on the next start) and the new file takes its name; Linux renames over it.
//! Runs on its own threads; the UI polls [`Update`].

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const MANIFEST: &str = "https://updates.fluxure.org/nyx/latest.json";
const PUBKEY: &str = include_str!("update.pub");
#[cfg(windows)]
const PLATFORM: &str = "windows-x86_64";
#[cfg(not(windows))]
const PLATFORM: &str = "linux-x86_64";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    /// this is the newest version
    Current,
    Available,
    Downloading,
    /// the new version is in place; restarting runs it
    Ready,
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct Update {
    pub phase: Phase,
    /// the newest version on the server, once checked
    pub latest: String,
    /// 0 to 1 while downloading, when the size is known
    pub progress: f32,
    pub error: String,
    /// the executable that was replaced, to start again
    exe: Option<PathBuf>,
    /// bumped on every change
    pub version: u64,
}

pub type Shared = Arc<Mutex<Update>>;

fn set(shared: &Shared, f: impl FnOnce(&mut Update)) {
    let mut u = shared.lock().unwrap();
    f(&mut u);
    u.version += 1;
}

fn manifest_url() -> String {
    std::env::var("NYX_UPDATE_URL").unwrap_or_else(|_| MANIFEST.to_string())
}

/// Asks the server for the newest version, on a background thread.
pub fn check(shared: &Shared) {
    {
        let u = shared.lock().unwrap();
        if matches!(u.phase, Phase::Checking | Phase::Downloading | Phase::Ready) {
            return;
        }
    }
    set(shared, |u| {
        u.phase = Phase::Checking;
        u.error.clear();
    });
    let s = shared.clone();
    let _ = std::thread::Builder::new().name("nyx-update".into()).spawn(move || match fetch_manifest() {
        Ok(m) => set(&s, |u| {
            u.phase = if newer(&m.version, CURRENT) { Phase::Available } else { Phase::Current };
            u.latest = m.version;
        }),
        Err(e) => set(&s, |u| {
            u.phase = Phase::Failed;
            u.error = e;
        }),
    });
}

/// Downloads, verifies and puts the new version in place, on a background thread.
pub fn install(shared: &Shared) {
    if shared.lock().unwrap().phase != Phase::Available {
        return;
    }
    set(shared, |u| {
        u.phase = Phase::Downloading;
        u.progress = 0.0;
    });
    let s = shared.clone();
    let _ = std::thread::Builder::new().name("nyx-update".into()).spawn(move || {
        let progress = |done: u64, total: u64| {
            if total > 0 {
                set(&s, |u| u.progress = done as f32 / total as f32);
            }
        };
        match download_and_replace(&progress) {
            Ok((version, exe)) => set(&s, |u| {
                u.phase = Phase::Ready;
                u.latest = version;
                u.exe = Some(exe);
            }),
            Err(e) => set(&s, |u| {
                u.phase = Phase::Failed;
                u.error = e;
            }),
        }
    });
}

/// Starts the new version with the same arguments. The caller quits right after.
pub fn restart(shared: &Shared) -> Result<(), String> {
    let exe = shared.lock().unwrap().exe.clone().ok_or("No update has been installed.")?;
    std::process::Command::new(&exe)
        .args(std::env::args_os().skip(1))
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not start the new version: {e}"))
}

/// Removes the executable a previous update moved aside. It stays locked until the old process
/// has exited, so this retries for a while on a background thread.
pub fn cleanup() {
    let Ok(exe) = std::env::current_exe() else { return };
    let old = aside(&exe);
    if !old.exists() {
        return;
    }
    let _ = std::thread::Builder::new().name("nyx-update-cleanup".into()).spawn(move || {
        for _ in 0..30 {
            if std::fs::remove_file(&old).is_ok() || !old.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
}

fn aside(exe: &Path) -> PathBuf {
    exe.with_extension("old")
}

/// "1.2.10" is newer than "1.2.9"
pub fn newer(a: &str, b: &str) -> bool {
    let n = |v: &str| v.trim().split('.').map(|x| x.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    n(a) > n(b)
}

struct Manifest {
    version: String,
    url: String,
    signature: String,
}

fn fetch_manifest() -> Result<Manifest, String> {
    let body = http::get(&manifest_url(), &|_, _| {})?;
    parse_manifest(&String::from_utf8_lossy(&body)).ok_or_else(|| "The update server sent something Nyx could not read.".into())
}

/// The manifest is ours (written by nyx-release) and its values never contain quotes or
/// escapes, so the three needed strings are picked out directly.
fn parse_manifest(text: &str) -> Option<Manifest> {
    let version = string_after(text, "version")?.to_string();
    let platform = &text[text.find(&format!("\"{PLATFORM}\""))?..];
    let platform = &platform[..platform.find('}')?];
    Some(Manifest { version, url: string_after(platform, "url")?.to_string(), signature: string_after(platform, "signature")?.to_string() })
}

/// the string value of `"key": "value"`
fn string_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let rest = &text[text.find(&format!("\"{key}\""))? + key.len() + 2..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    Some(&rest[..rest.find('"')?])
}

fn download_and_replace(progress: &dyn Fn(u64, u64)) -> Result<(String, PathBuf), String> {
    let m = fetch_manifest()?;
    if !newer(&m.version, CURRENT) {
        return Err("There is no newer version.".into());
    }
    let bytes = http::get(&m.url, progress)?;
    verify(&bytes, &m.signature, &m.version)?;

    let exe = std::env::current_exe().map_err(|e| format!("Could not find Nyx's own file: {e}"))?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let dir = exe.parent().ok_or("Could not find Nyx's folder.")?;
    let fresh = dir.join(format!(".{}.update", exe.file_name().and_then(|n| n.to_str()).unwrap_or("nyx")));
    std::fs::write(&fresh, &bytes).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            format!("Nyx can't write to its folder ({}). Move nyx out of a protected folder, or replace it by hand.", dir.display())
        } else {
            format!("Could not save the update: {e}")
        }
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o755));
    }
    #[cfg(windows)]
    {
        let old = aside(&exe);
        let _ = std::fs::remove_file(&old);
        if let Err(e) = std::fs::rename(&exe, &old) {
            let _ = std::fs::remove_file(&fresh);
            return Err(format!("Could not move the running version aside: {e}"));
        }
        if let Err(e) = std::fs::rename(&fresh, &exe) {
            // put the running version back where it was
            let _ = std::fs::rename(&old, &exe);
            let _ = std::fs::remove_file(&fresh);
            return Err(format!("Could not put the new version in place: {e}"));
        }
        installed_version(&exe, &m.version);
    }
    #[cfg(not(windows))]
    if let Err(e) = std::fs::rename(&fresh, &exe) {
        let _ = std::fs::remove_file(&fresh);
        return Err(format!("Could not put the new version in place: {e}"));
    }
    Ok((m.version, exe))
}

/// When the installer put Nyx here, keep the version shown under Settings > Apps current.
#[cfg(windows)]
fn installed_version(exe: &Path, version: &str) {
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW, RegSetValueExW};
    let wz = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let key = wz(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Nyx");
    let mut k: HKEY = std::ptr::null_mut();
    // the key exists only once the installer has run; a portable copy leaves the registry alone
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_SET_VALUE | KEY_QUERY_VALUE, &mut k) } != 0 {
        return;
    }
    // and only the installed copy updates it
    let (loc, mut buf, mut size) = (wz("InstallLocation"), vec![0u16; 1024], 2048u32);
    let ok = unsafe { RegGetValueW(k, std::ptr::null(), loc.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size) } == 0;
    let dir = String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]);
    let same = |a: &Path, b: &Path| std::fs::canonicalize(a).ok() == std::fs::canonicalize(b).ok();
    if !ok || !exe.parent().is_some_and(|p| same(p, Path::new(&dir))) {
        unsafe { RegCloseKey(k) };
        return;
    }
    let (name, value) = (wz("DisplayVersion"), wz(version));
    unsafe {
        RegSetValueExW(k, name.as_ptr(), 0, REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32);
        RegCloseKey(k);
    }
}

/// The signature must come from the Nyx release key and name this version and platform in its
/// signed comment, so an old signed build can't be passed off as a newer one.
fn verify(bytes: &[u8], signature_b64: &str, version: &str) -> Result<(), String> {
    let bad = |why: &str| format!("The download failed its signature check ({why}); it was not installed.");
    let pk = minisign_verify::PublicKey::from_base64(PUBKEY.trim()).map_err(|_| bad("no valid key built in"))?;
    let text = String::from_utf8(base64_decode(signature_b64).ok_or_else(|| bad("unreadable signature"))?).map_err(|_| bad("unreadable signature"))?;
    let sig = minisign_verify::Signature::decode(&text).map_err(|_| bad("unreadable signature"))?;
    pk.verify(bytes, &sig, false).map_err(|_| bad("wrong signature"))?;
    if sig.trusted_comment() != format!("nyx {version} {PLATFORM}") {
        return Err(bad("signed for another version"));
    }
    Ok(())
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let s = s.trim().trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for &c in s {
        acc = (acc << 6) | val(c)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(windows)]
pub(crate) mod http {
    use std::ffi::c_void;

    type H = *mut c_void;

    #[link(name = "winhttp")]
    unsafe extern "system" {
        fn WinHttpOpen(agent: *const u16, access: u32, proxy: *const u16, bypass: *const u16, flags: u32) -> H;
        fn WinHttpConnect(session: H, server: *const u16, port: u16, reserved: u32) -> H;
        fn WinHttpOpenRequest(conn: H, verb: *const u16, object: *const u16, version: *const u16, referrer: *const u16, accept: *const *const u16, flags: u32) -> H;
        fn WinHttpSendRequest(req: H, headers: *const u16, headers_len: u32, optional: *const c_void, optional_len: u32, total: u32, context: usize) -> i32;
        fn WinHttpReceiveResponse(req: H, reserved: *mut c_void) -> i32;
        fn WinHttpReadData(req: H, buf: *mut c_void, len: u32, read: *mut u32) -> i32;
        fn WinHttpQueryHeaders(req: H, level: u32, name: *const u16, buf: *mut c_void, len: *mut u32, index: *mut u32) -> i32;
        fn WinHttpSetTimeouts(h: H, resolve: i32, connect: i32, send: i32, receive: i32) -> i32;
        fn WinHttpCloseHandle(h: H) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLastError() -> u32;
    }

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    struct Handle(H);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }

    fn fail() -> String {
        match unsafe { GetLastError() } {
            12007 => "Could not find the update server. Check the internet connection.".into(),
            12002 => "The update server did not answer in time.".into(),
            12029 | 12030 => "Could not connect to the update server.".into(),
            code => format!("Could not reach the update server (error {code})."),
        }
    }

    fn query_number(req: &Handle, what: u32) -> u32 {
        let (mut v, mut len) = (0u32, 4u32);
        // | WINHTTP_QUERY_FLAG_NUMBER
        unsafe { WinHttpQueryHeaders(req.0, what | 0x2000_0000, std::ptr::null(), (&mut v as *mut u32).cast(), &mut len, std::ptr::null_mut()) };
        v
    }

    /// GET an http or https URL; follows redirects and uses the system proxy settings.
    pub fn get(url: &str, progress: &dyn Fn(u64, u64)) -> Result<Vec<u8>, String> {
        let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(format!("Not a web address: {url}"));
        };
        let (hostport, path) = rest.find('/').map_or((rest, "/"), |i| (&rest[..i], &rest[i..]));
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().map_err(|_| format!("Bad port in {url}"))?),
            None => (hostport, if secure { 443 } else { 80 }),
        };
        let agent = w(&format!("Nyx/{}", super::CURRENT));
        // WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
        let session = Handle(unsafe { WinHttpOpen(agent.as_ptr(), 4, std::ptr::null(), std::ptr::null(), 0) });
        if session.0.is_null() {
            return Err(fail());
        }
        unsafe { WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 60_000) };
        let h = w(host);
        let conn = Handle(unsafe { WinHttpConnect(session.0, h.as_ptr(), port, 0) });
        if conn.0.is_null() {
            return Err(fail());
        }
        let (verb, p) = (w("GET"), w(path));
        // WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH (skip any cache, the manifest must be fresh)
        let flags = if secure { 0x0080_0000 } else { 0 } | 0x0000_0100;
        let req = Handle(unsafe { WinHttpOpenRequest(conn.0, verb.as_ptr(), p.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), flags) });
        if req.0.is_null() {
            return Err(fail());
        }
        if unsafe { WinHttpSendRequest(req.0, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) } == 0 || unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) } == 0 {
            return Err(fail());
        }
        // WINHTTP_QUERY_STATUS_CODE
        let code = query_number(&req, 19);
        if code == 404 {
            return Err("The update server has no Nyx release yet.".into());
        }
        if code >= 400 {
            return Err(format!("The update server refused the request (HTTP {code})."));
        }
        // WINHTTP_QUERY_CONTENT_LENGTH
        let total = query_number(&req, 5) as u64;
        let mut out = Vec::with_capacity(total as usize);
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut n = 0u32;
            if unsafe { WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n) } == 0 {
                return Err(fail());
            }
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n as usize]);
            progress(out.len() as u64, total);
        }
        if total > 0 && out.len() as u64 != total {
            return Err("The download was cut short. Try again.".into());
        }
        Ok(out)
    }
}

#[cfg(not(windows))]
pub(crate) mod http {
    use std::process::{Command, Stdio};

    pub fn get(url: &str, _progress: &dyn Fn(u64, u64)) -> Result<Vec<u8>, String> {
        let o = Command::new("curl")
            .args(["-sSfL", "--max-time", "300", "-H", "Cache-Control: no-cache", "-A", &format!("Nyx/{}", super::CURRENT), url])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "Updating needs the curl command. Install curl and try again.".to_string() } else { e.to_string() })?;
        if !o.status.success() {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            return Err(if e.contains("404") { "The update server has no Nyx release yet.".into() } else { format!("Could not reach the update server: {e}") });
        }
        Ok(o.stdout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("0.1.10", "0.1.9"));
        assert!(newer("1.0.0", "0.9.99"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.0.9", "0.1.0"));
    }

    #[test]
    fn reads_the_manifest() {
        let text = format!(
            "{{\n  \"version\": \"0.2.0\",\n  \"pub_date\": \"2026-12-02T00:00:00Z\",\n  \"platforms\": {{\n    \"{}\": {{\n      \"signature\": \"c2ln\",\n      \"url\": \"https://x/a.bin\"\n    }}\n  }}\n}}\n",
            PLATFORM
        );
        let m = parse_manifest(&text).unwrap();
        assert_eq!((m.version.as_str(), m.url.as_str(), m.signature.as_str()), ("0.2.0", "https://x/a.bin", "c2ln"));
    }

    #[test]
    fn decodes_base64() {
        assert_eq!(base64_decode("aGVsbG8gd29ybGQ=").unwrap(), b"hello world");
    }

    #[test]
    fn the_built_in_key_is_valid() {
        assert!(minisign_verify::PublicKey::from_base64(PUBKEY.trim()).is_ok());
    }
}
