//! A speed test against Cloudflare's free speed test endpoints (speed.cloudflare.com): latency,
//! download and upload, each over several parallel connections. Windows uses WinHTTP, which ships
//! with the system; Linux uses the `curl` command. Runs on its own threads; the UI polls `Speed`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HOST: &str = "speed.cloudflare.com";
const STREAMS: usize = 4;
/// Upload needs more parallel streams than download to fill a multi-gigabit line.
const UP_STREAMS: usize = 8;
const PHASE_SECS: f64 = 8.0;
/// the first moments of a transfer are slow start; they do not count toward the result
const RAMP_SECS: f64 = 1.5;
/// stop a phase early once this much has moved, to spare metered connections
const DOWN_CAP: u64 = 1000 << 20;
const UP_CAP: u64 = 750 << 20;
// the sizes Cloudflare accepts (100 MB downloads are refused); it also limits requests per address
const CHUNK: u64 = 25_000_000;
const UP_CHUNK: u64 = 8_000_000;
const LIMITED: &str = "Cloudflare is limiting speed tests from this address right now. Try again in a few minutes.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Latency,
    Download,
    Upload,
    Done,
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct Speed {
    pub phase: Phase,
    /// 0 to 1 through the current phase
    pub progress: f32,
    pub latency_ms: Option<f32>,
    pub jitter_ms: Option<f32>,
    /// megabits per second; `live` is the current reading while a phase runs
    pub down: Option<f32>,
    pub up: Option<f32>,
    pub live: f32,
    pub ip: String,
    /// the Cloudflare data center (airport code) and the country it saw the test come from
    pub colo: String,
    pub country: String,
    pub used_bytes: u64,
    pub error: String,
    /// bumped on every change
    pub version: u64,
}

pub type Shared = Arc<Mutex<Speed>>;

pub fn start(shared: &Shared) {
    {
        let mut s = shared.lock().unwrap();
        if matches!(s.phase, Phase::Latency | Phase::Download | Phase::Upload) {
            return;
        }
        *s = Speed { phase: Phase::Latency, version: s.version + 1, ..Default::default() };
    }
    let shared = shared.clone();
    let _ = std::thread::Builder::new().name("nyx-speedtest".into()).spawn(move || {
        if let Err(e) = run(&shared) {
            let mut s = shared.lock().unwrap();
            s.phase = Phase::Failed;
            s.error = e;
            s.version += 1;
        }
    });
}

fn set(shared: &Shared, f: impl FnOnce(&mut Speed)) {
    let mut s = shared.lock().unwrap();
    f(&mut s);
    s.version += 1;
}

fn run(shared: &Shared) -> Result<(), String> {
    // who and where: the public address and the data center that answers
    let trace = http::get_text("/cdn-cgi/trace")?;
    let field = |k: &str| trace.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).unwrap_or("").to_string();
    set(shared, |s| {
        s.ip = field("ip");
        s.colo = field("colo");
        s.country = field("loc");
    });

    // latency: time to the first byte of an empty download, over a warm connection
    let mut times = http::latency(12)?;
    times.drain(..times.len().min(2));
    if times.is_empty() {
        return Err("The latency test got no answers.".into());
    }
    let mut sorted = times.clone();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    // a request that stalled (a dropped packet, a new connection) is not jitter
    times.retain(|&t| t <= median * 3.0);
    let jitter = times.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (times.len().max(2) - 1) as f64;
    set(shared, |s| {
        s.latency_ms = Some((median * 1000.0) as f32);
        s.jitter_ms = Some((jitter * 1000.0) as f32);
        s.phase = Phase::Download;
        s.progress = 0.0;
    });

    let down = transfer(shared, false)?;
    set(shared, |s| {
        s.down = Some(down);
        s.phase = Phase::Upload;
        s.progress = 0.0;
        s.live = 0.0;
    });
    let up = transfer(shared, true)?;
    set(shared, |s| {
        s.up = Some(up);
        s.phase = Phase::Done;
        s.progress = 1.0;
        s.live = 0.0;
    });
    Ok(())
}

/// Runs one direction over several connections and returns megabits per second.
fn transfer(shared: &Shared, upload: bool) -> Result<f32, String> {
    let bytes = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let cap = if upload { UP_CAP } else { DOWN_CAP };
    let threads: Vec<_> = (0..if upload { UP_STREAMS } else { STREAMS })
        .map(|_| {
            let (bytes, stop, errors) = (bytes.clone(), stop.clone(), errors.clone());
            std::thread::spawn(move || {
                // one connection per stream, kept open across requests: a new TLS handshake for every chunk
                // costs a round trip or two and kept fast uploads well below the line's speed
                let mut link = match http::Link::open() {
                    Ok(l) => l,
                    Err(e) => {
                        errors.lock().unwrap().push(e);
                        return;
                    }
                };
                let mut retried = false;
                while !stop.load(Ordering::Relaxed) {
                    let r = if upload { http::upload(&link, UP_CHUNK, &bytes, &stop) } else { http::download(&link, CHUNK, &bytes, &stop) };
                    if r.is_ok() {
                        retried = false;
                        continue;
                    }
                    // the server may close a kept-open connection; reconnect once before giving up
                    if !retried && r.as_ref().err().map(|e| e.as_str()) != Some(LIMITED) {
                        if let Ok(l) = http::Link::open() {
                            link = l;
                            retried = true;
                            continue;
                        }
                    }
                    if let Err(e) = r {
                        if std::env::var_os("NYX_DEBUG").is_some() { eprintln!("speed test stream: {e}"); }
                        errors.lock().unwrap().push(e);
                        break;
                    }
                }
            })
        })
        .collect();
    let t0 = Instant::now();
    let mut samples: Vec<(f64, u64)> = vec![(0.0, 0)];
    let mut live = 0.0f64;
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let t = t0.elapsed().as_secs_f64();
        let b = bytes.load(Ordering::Relaxed);
        let (lt, lb) = *samples.last().unwrap();
        let inst = (b - lb) as f64 * 8.0 / 1e6 / (t - lt).max(1e-3);
        live = if live == 0.0 { inst } else { live + (inst - live) * 0.35 };
        samples.push((t, b));
        let done_threads = threads.iter().all(|h| h.is_finished());
        set(shared, |s| {
            s.live = live as f32;
            s.progress = (t / PHASE_SECS).max(b as f64 / cap as f64).min(1.0) as f32;
        });
        if t >= PHASE_SECS || b >= cap || done_threads {
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    for h in threads {
        let _ = h.join();
    }
    let total = bytes.load(Ordering::Relaxed);
    set(shared, |s| s.used_bytes += total);
    if total == 0 {
        let e = errors.lock().unwrap().first().cloned().unwrap_or_else(|| "No data moved.".into());
        return Err(e);
    }
    // leave out the slow start: the first moments, or the first third on a fast line that hit the cap early
    let (t_end, b_end) = *samples.last().unwrap();
    let skip = RAMP_SECS.min(t_end * 0.3);
    let (t_s, b_s) = *samples.iter().find(|s| s.0 >= skip).unwrap_or(&samples[0]);
    Ok(((b_end - b_s) as f64 * 8.0 / 1e6 / (t_end - t_s).max(0.2)) as f32)
}

#[cfg(windows)]
mod http {
    use super::*;
    use std::ffi::c_void;

    type H = *mut c_void;

    #[link(name = "winhttp")]
    unsafe extern "system" {
        fn WinHttpOpen(agent: *const u16, access: u32, proxy: *const u16, bypass: *const u16, flags: u32) -> H;
        fn WinHttpConnect(session: H, server: *const u16, port: u16, reserved: u32) -> H;
        fn WinHttpOpenRequest(conn: H, verb: *const u16, object: *const u16, version: *const u16, referrer: *const u16, accept: *const *const u16, flags: u32) -> H;
        fn WinHttpSendRequest(req: H, headers: *const u16, headers_len: u32, optional: *const c_void, optional_len: u32, total: u32, context: usize) -> i32;
        fn WinHttpWriteData(req: H, buf: *const c_void, len: u32, written: *mut u32) -> i32;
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

    fn fail(what: &str) -> String {
        let code = unsafe { GetLastError() };
        match code {
            12007 => "Could not find speed.cloudflare.com. Check the internet connection.".into(),
            12002 => "The speed test server did not answer in time.".into(),
            12029 | 12030 => "Could not connect to the speed test server.".into(),
            _ => format!("The speed test failed while {what} (error {code})."),
        }
    }

    struct Conn {
        _session: Handle,
        conn: Handle,
    }

    fn connect() -> Result<Conn, String> {
        let agent = w("Nyx");
        // WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY uses the system's proxy settings
        let session = Handle(unsafe { WinHttpOpen(agent.as_ptr(), 4, std::ptr::null(), std::ptr::null(), 0) });
        if session.0.is_null() {
            return Err(fail("starting"));
        }
        unsafe { WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 15_000) };
        let host = w(HOST);
        let conn = Handle(unsafe { WinHttpConnect(session.0, host.as_ptr(), 443, 0) });
        if conn.0.is_null() {
            return Err(fail("connecting"));
        }
        Ok(Conn { _session: session, conn })
    }

    fn request(c: &Conn, verb: &str, path: &str, body: u64) -> Result<Handle, String> {
        let (v, p) = (w(verb), w(path));
        // WINHTTP_FLAG_SECURE
        let req = Handle(unsafe { WinHttpOpenRequest(c.conn.0, v.as_ptr(), p.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0x0080_0000) });
        if req.0.is_null() {
            return Err(fail("opening a request"));
        }
        let headers = if body > 0 { w("Content-Type: application/octet-stream\r\n") } else { w("") };
        let hl = if body > 0 { u32::MAX } else { 0 };
        if unsafe { WinHttpSendRequest(req.0, headers.as_ptr(), hl, std::ptr::null(), 0, body as u32, 0) } == 0 {
            return Err(fail("sending"));
        }
        Ok(req)
    }

    fn receive(req: &Handle) -> Result<(), String> {
        if unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) } == 0 {
            return Err(fail("waiting for the answer"));
        }
        let (mut code, mut len) = (0u32, 4u32);
        // WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER
        unsafe { WinHttpQueryHeaders(req.0, 19 | 0x2000_0000, std::ptr::null(), (&mut code as *mut u32).cast(), &mut len, std::ptr::null_mut()) };
        if code == 429 || code == 403 {
            return Err(LIMITED.into());
        }
        if code >= 400 {
            return Err(format!("The speed test server refused the request (HTTP {code})."));
        }
        Ok(())
    }

    /// Reads the body; counts bytes into `count` and stops early when `stop` is set.
    fn drain(req: &Handle, count: Option<&AtomicU64>, stop: Option<&AtomicBool>, keep: Option<&mut Vec<u8>>) -> Result<(), String> {
        let mut buf = vec![0u8; 64 * 1024];
        let mut keep = keep;
        loop {
            if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
                return Ok(());
            }
            let mut n = 0u32;
            if unsafe { WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n) } == 0 {
                return Err(fail("downloading"));
            }
            if n == 0 {
                return Ok(());
            }
            if let Some(c) = count {
                c.fetch_add(n as u64, Ordering::Relaxed);
            }
            if let Some(k) = keep.as_deref_mut() {
                k.extend_from_slice(&buf[..n as usize]);
            }
        }
    }

    pub fn get_text(path: &str) -> Result<String, String> {
        let c = connect()?;
        let req = request(&c, "GET", path, 0)?;
        receive(&req)?;
        let mut out = Vec::new();
        drain(&req, None, None, Some(&mut out))?;
        Ok(String::from_utf8_lossy(&out).to_string())
    }

    pub fn latency(n: usize) -> Result<Vec<f64>, String> {
        let c = connect()?;
        let mut out = Vec::new();
        for _ in 0..n {
            let t = Instant::now();
            let req = request(&c, "GET", "/__down?bytes=0", 0)?;
            receive(&req)?;
            out.push(t.elapsed().as_secs_f64());
            drain(&req, None, None, None)?;
        }
        Ok(out)
    }

    /// A connection reused for many requests.
    pub struct Link(Conn);

    impl Link {
        pub fn open() -> Result<Link, String> {
            connect().map(Link)
        }
    }

    pub fn download(link: &Link, size: u64, count: &AtomicU64, stop: &AtomicBool) -> Result<(), String> {
        let c = &link.0;
        let req = request(c, "GET", &format!("/__down?bytes={size}"), 0)?;
        receive(&req)?;
        drain(&req, Some(count), Some(stop), None)
    }

    pub fn upload(link: &Link, size: u64, count: &AtomicU64, stop: &AtomicBool) -> Result<(), String> {
        let req = request(&link.0, "POST", "/__up", size)?;
        let buf = vec![0u8; 256 * 1024];
        let mut left = size;
        while left > 0 {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let n = left.min(buf.len() as u64) as u32;
            let mut wrote = 0u32;
            if unsafe { WinHttpWriteData(req.0, buf.as_ptr().cast(), n, &mut wrote) } == 0 {
                return Err(fail("uploading"));
            }
            count.fetch_add(wrote as u64, Ordering::Relaxed);
            left -= wrote as u64;
        }
        receive(&req)?;
        drain(&req, None, None, None)
    }
}

#[cfg(not(windows))]
mod http {
    use super::*;
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};

    fn curl() -> Command {
        let mut c = Command::new("curl");
        c.args(["-s", "-S", "--fail", "--max-time", "30"]).stdin(Stdio::null()).stderr(Stdio::piped());
        c
    }

    fn missing(e: std::io::Error) -> String {
        if e.kind() == std::io::ErrorKind::NotFound { "The speed test needs the curl command. Install curl and try again.".into() } else { e.to_string() }
    }

    fn url(path: &str) -> String {
        format!("https://{HOST}{path}")
    }

    pub fn get_text(path: &str) -> Result<String, String> {
        let o = curl().arg(url(path)).output().map_err(missing)?;
        if !o.status.success() {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            return Err(if e.contains("429") { LIMITED.into() } else { e });
        }
        Ok(String::from_utf8_lossy(&o.stdout).to_string())
    }

    pub fn latency(n: usize) -> Result<Vec<f64>, String> {
        // one curl run reuses its connection for every listed address
        let mut c = curl();
        c.args(["-w", "%{time_starttransfer} %{time_pretransfer}\\n", "-o", "/dev/null"]);
        for _ in 0..n {
            c.arg(url("/__down?bytes=0"));
        }
        let o = c.output().map_err(missing)?;
        let t = String::from_utf8_lossy(&o.stdout);
        Ok(t.lines()
            .filter_map(|l| {
                let mut f = l.split_whitespace().filter_map(|x| x.parse::<f64>().ok());
                Some(f.next()? - f.next()?)
            })
            .collect())
    }

    /// curl opens its own connection per transfer.
    pub struct Link;

    impl Link {
        pub fn open() -> Result<Link, String> {
            Ok(Link)
        }
    }

    pub fn download(_link: &Link, size: u64, count: &AtomicU64, stop: &AtomicBool) -> Result<(), String> {
        let mut child = curl().arg(url(&format!("/__down?bytes={size}"))).stdout(Stdio::piped()).spawn().map_err(missing)?;
        let mut out = child.stdout.take().unwrap();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if stop.load(Ordering::Relaxed) {
                let _ = child.kill();
                break;
            }
            match out.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    count.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        let _ = child.wait();
        Ok(())
    }

    pub fn upload(_link: &Link, size: u64, count: &AtomicU64, stop: &AtomicBool) -> Result<(), String> {
        let mut child = curl()
            .args(["-X", "POST", "-H", "Content-Type: application/octet-stream", "--data-binary", "@-", "-o", "/dev/null"])
            .arg(url("/__up"))
            .stdin(Stdio::piped())
            .spawn()
            .map_err(missing)?;
        let mut input = child.stdin.take().unwrap();
        let buf = vec![0u8; 64 * 1024];
        let mut left = size;
        while left > 0 && !stop.load(Ordering::Relaxed) {
            let n = left.min(buf.len() as u64) as usize;
            if input.write_all(&buf[..n]).is_err() {
                break;
            }
            count.fetch_add(n as u64, Ordering::Relaxed);
            left -= n as u64;
        }
        drop(input);
        if stop.load(Ordering::Relaxed) {
            let _ = child.kill();
        }
        let _ = child.wait();
        Ok(())
    }
}
