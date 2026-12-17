//! GPUs on Linux, from sysfs, the DRM statistics each process's GPU file handles carry (fdinfo),
//! and NVIDIA's management library when NVIDIA's driver is installed.
//!
//! - AMD (amdgpu): load from gpu_busy_percent, the other engines and per-process use from fdinfo,
//!   memory, temperature, power, fan and clocks from sysfs.
//! - Intel (i915, xe): load and per-process use from fdinfo (summed over the programs using the
//!   GPU), clock and temperature from sysfs where the driver has them.
//! - NVIDIA (proprietary driver): everything from NVML (libnvidia-ml.so.1), loaded at run time.
//! - Others (nouveau, virtio, ...): name and memory when sysfs has them.

use super::*;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Family {
    Amd,
    Intel,
    Nvidia,
    Other,
}

/// The engines shown for each family, in order; fdinfo engine names map onto these slots.
fn engines_for(f: Family) -> Vec<(String, EngineKind)> {
    let e = |n: &str, k| (n.to_string(), k);
    match f {
        Family::Amd => vec![
            e("3D", EngineKind::Graphics),
            e("Compute", EngineKind::Compute),
            e("Copy", EngineKind::Copy),
            e("Video Decode", EngineKind::Decode),
            e("Video Encode", EngineKind::Encode),
        ],
        Family::Intel => vec![
            e("3D", EngineKind::Graphics),
            e("Copy", EngineKind::Copy),
            e("Video", EngineKind::Decode),
            e("Video Enhance", EngineKind::VideoProcessing),
            e("Compute", EngineKind::Compute),
        ],
        Family::Nvidia => vec![e("3D", EngineKind::Graphics), e("Video Encode", EngineKind::Encode), e("Video Decode", EngineKind::Decode)],
        Family::Other => Vec::new(),
    }
}

/// Which slot of `engines_for` an fdinfo engine name counts toward.
fn slot(f: Family, name: &str) -> Option<usize> {
    match f {
        Family::Amd => {
            if name.starts_with("gfx") {
                Some(0)
            } else if name.starts_with("compute") {
                Some(1)
            } else if name.starts_with("dma") || name.starts_with("sdma") {
                Some(2)
            } else if name.starts_with("dec") || name.starts_with("jpeg") || name.starts_with("vcn") || name.starts_with("uvd") {
                Some(3)
            } else if name.starts_with("enc") || name.starts_with("vce") {
                Some(4)
            } else {
                None
            }
        }
        Family::Intel => match name {
            "render" | "rcs" => Some(0),
            "copy" | "bcs" => Some(1),
            "video" | "vcs" => Some(2),
            "video-enhance" | "vecs" => Some(3),
            "compute" | "ccs" => Some(4),
            _ => None,
        },
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// fdinfo

/// One DRM client as one fdinfo file describes it.
#[derive(Debug, Default, PartialEq)]
struct Raw {
    pdev: String,
    client: u64,
    /// engine -> (busy, total): busy nanoseconds with total 0, or busy cycles with the total
    /// cycles that passed (xe)
    engines: Vec<(String, u64, u64)>,
    capacity: Vec<(String, u64)>,
    vram: u64,
    sys: u64,
}

fn bytes(v: &str) -> u64 {
    let mut it = v.split_whitespace();
    let n: u64 = it.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    match it.next() {
        Some("KiB") => n << 10,
        Some("MiB") => n << 20,
        Some("GiB") => n << 30,
        _ => n,
    }
}

fn parse_fdinfo(text: &str) -> Option<Raw> {
    let mut r = Raw::default();
    let (mut resident, mut memory) = ((0u64, 0u64), (0u64, 0u64));
    let mut cycles: HashMap<String, (u64, u64)> = HashMap::new();
    let mut has_client = false;
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim();
        let Some(k) = k.trim().strip_prefix("drm-") else { continue };
        let region = |name: &str, acc: &mut (u64, u64)| {
            let b = bytes(v);
            if name.starts_with("vram") || name.starts_with("local") {
                acc.0 += b;
            } else if name.starts_with("gtt") || name.starts_with("system") || name.starts_with("stolen") {
                acc.1 += b;
            }
        };
        if k == "pdev" {
            r.pdev = v.to_ascii_lowercase();
        } else if k == "client-id" {
            r.client = v.parse().ok()?;
            has_client = true;
        } else if let Some(e) = k.strip_prefix("engine-capacity-") {
            r.capacity.push((e.to_string(), v.parse().unwrap_or(1)));
        } else if let Some(e) = k.strip_prefix("engine-") {
            let ns = v.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0);
            r.engines.push((e.to_string(), ns, 0));
        } else if let Some(e) = k.strip_prefix("total-cycles-") {
            cycles.entry(e.to_string()).or_default().1 = v.parse().unwrap_or(0);
        } else if let Some(e) = k.strip_prefix("cycles-") {
            cycles.entry(e.to_string()).or_default().0 = v.parse().unwrap_or(0);
        } else if let Some(m) = k.strip_prefix("resident-") {
            region(m, &mut resident);
        } else if let Some(m) = k.strip_prefix("memory-") {
            region(m, &mut memory);
        }
    }
    if !has_client || r.pdev.is_empty() {
        return None;
    }
    let mut c: Vec<_> = cycles.into_iter().map(|(e, (b, t))| (e, b, t)).collect();
    c.sort();
    r.engines.extend(c);
    // drm-memory-* is the older name for what drm-resident-* now reports
    (r.vram, r.sys) = if resident != (0, 0) { resident } else { memory };
    Some(r)
}

/// Busy percent of one engine between two readings.
fn busy_pct(prev: (u64, u64), now: (u64, u64), wall_ns: f64, capacity: u64) -> f32 {
    let cap = capacity.max(1) as f64;
    let pct = if now.1 > 0 {
        // cycles against the total cycles that passed
        let dt = now.1.saturating_sub(prev.1) as f64;
        if dt <= 0.0 { 0.0 } else { now.0.saturating_sub(prev.0) as f64 / dt * 100.0 }
    } else if wall_ns > 0.0 {
        now.0.saturating_sub(prev.0) as f64 / wall_ns * 100.0
    } else {
        0.0
    };
    (pct / cap).clamp(0.0, 100.0) as f32
}

/// One process's use of one device.
#[derive(Clone, Debug, Default)]
struct Use {
    pid: u32,
    dev: usize,
    busy: Vec<f32>,
    vram: u64,
    sys: u64,
}

/// A client's engine counters at one reading: (engine, busy, total).
type Counters = Vec<(String, u64, u64)>;

/// Walks every process's DRM file handles. The handle list of each process is refreshed every
/// few seconds; in between only the known handles' fdinfo is read.
#[derive(Default)]
struct Scanner {
    fds: HashMap<u32, (Instant, Vec<u32>)>,
    prev: HashMap<(String, u64), (Instant, Counters)>,
    at: Option<Instant>,
    uses: Vec<Use>,
}

impl Scanner {
    fn fresh(&self) -> bool {
        self.at.is_some_and(|t| t.elapsed() < Duration::from_millis(900))
    }

    fn drm_fds(pid: u32) -> Vec<u32> {
        let Ok(dir) = fs::read_dir(format!("/proc/{pid}/fd")) else { return Vec::new() };
        dir.flatten()
            .filter(|e| fs::read_link(e.path()).is_ok_and(|t| t.starts_with("/dev/dri/")))
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .collect()
    }

    fn scan(&mut self, devs: &[(String, Family, usize)]) {
        let now = Instant::now();
        self.at = Some(now);
        let pids: Vec<u32> = fs::read_dir("/proc").map(|d| d.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect()).unwrap_or_default();
        self.fds.retain(|p, _| pids.contains(p));
        let mut seen = HashMap::new();
        let mut uses: HashMap<(u32, usize), Use> = HashMap::new();
        for pid in pids {
            let stale = self.fds.get(&pid).is_none_or(|(t, _)| now.duration_since(*t) > Duration::from_secs(5));
            if stale {
                self.fds.insert(pid, (now, Self::drm_fds(pid)));
            }
            let Some((_, fds)) = self.fds.get(&pid) else { continue };
            for fd in fds.clone() {
                let Ok(text) = fs::read_to_string(format!("/proc/{pid}/fdinfo/{fd}")) else { continue };
                let Some(raw) = parse_fdinfo(&text) else { continue };
                let key = (raw.pdev.clone(), raw.client);
                // a client shared between processes or handles counts once
                if seen.insert(key.clone(), ()).is_some() {
                    continue;
                }
                let Some(&(_, fam, di)) = devs.iter().find(|d| d.0 == raw.pdev) else { continue };
                let n = engines_for(fam).len();
                let u = uses.entry((pid, di)).or_insert_with(|| Use { pid, dev: di, busy: vec![0.0; n], ..Default::default() });
                u.vram += raw.vram;
                u.sys += raw.sys;
                if let Some((t, before)) = self.prev.get(&key) {
                    let wall = now.duration_since(*t).as_nanos() as f64;
                    for (e, b, tot) in &raw.engines {
                        let Some(s) = slot(fam, e) else { continue };
                        let Some(p) = before.iter().find(|x| &x.0 == e) else { continue };
                        let cap = raw.capacity.iter().find(|c| &c.0 == e).map(|c| c.1).unwrap_or(1);
                        u.busy[s] = (u.busy[s] + busy_pct((p.1, p.2), (*b, *tot), wall, cap)).min(100.0);
                    }
                }
                self.prev.insert(key, (now, raw.engines));
            }
        }
        self.prev.retain(|k, _| seen.contains_key(k));
        self.uses = uses.into_values().collect();
    }
}

// ---------------------------------------------------------------------------------------------
// NVML

mod nvml {
    use std::ffi::{c_char, c_int, c_uint, c_ulonglong, c_void};

    pub type Dev = *mut c_void;

    #[repr(C)]
    struct PciInfo {
        bus_id_legacy: [c_char; 16],
        domain: c_uint,
        bus: c_uint,
        device: c_uint,
        pci_device_id: c_uint,
        pci_subsystem_id: c_uint,
        bus_id: [c_char; 32],
    }
    #[repr(C)]
    #[derive(Default)]
    pub struct Memory {
        pub total: c_ulonglong,
        pub free: c_ulonglong,
        pub used: c_ulonglong,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Utilization {
        gpu: c_uint,
        memory: c_uint,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct ProcUtil {
        pid: c_uint,
        time_stamp: c_ulonglong,
        sm: c_uint,
        mem: c_uint,
        enc: c_uint,
        dec: c_uint,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct ProcInfo {
        pid: c_uint,
        used_gpu_memory: c_ulonglong,
        gpu_instance_id: c_uint,
        compute_instance_id: c_uint,
    }

    type Ret = c_int;
    struct Fns {
        count: unsafe extern "C" fn(*mut c_uint) -> Ret,
        by_index: unsafe extern "C" fn(c_uint, *mut Dev) -> Ret,
        pci: unsafe extern "C" fn(Dev, *mut PciInfo) -> Ret,
        name: unsafe extern "C" fn(Dev, *mut c_char, c_uint) -> Ret,
        util: unsafe extern "C" fn(Dev, *mut Utilization) -> Ret,
        enc: unsafe extern "C" fn(Dev, *mut c_uint, *mut c_uint) -> Ret,
        dec: unsafe extern "C" fn(Dev, *mut c_uint, *mut c_uint) -> Ret,
        mem: unsafe extern "C" fn(Dev, *mut Memory) -> Ret,
        temp: unsafe extern "C" fn(Dev, c_int, *mut c_uint) -> Ret,
        power: unsafe extern "C" fn(Dev, *mut c_uint) -> Ret,
        limit: unsafe extern "C" fn(Dev, *mut c_uint) -> Ret,
        clock: unsafe extern "C" fn(Dev, c_int, *mut c_uint) -> Ret,
        proc_util: unsafe extern "C" fn(Dev, *mut ProcUtil, *mut c_uint, c_ulonglong) -> Ret,
        gfx_procs: unsafe extern "C" fn(Dev, *mut c_uint, *mut ProcInfo) -> Ret,
        compute_procs: unsafe extern "C" fn(Dev, *mut c_uint, *mut ProcInfo) -> Ret,
    }

    pub struct Nvml {
        f: Fns,
    }

    // the library is thread-safe and the handles are plain identifiers
    unsafe impl Send for Nvml {}

    pub struct Reading {
        pub gpu: u32,
        pub enc: u32,
        pub dec: u32,
        pub mem: Memory,
        pub temp: Option<u32>,
        pub power_mw: Option<u32>,
        pub limit_mw: Option<u32>,
        pub core_mhz: Option<u32>,
        pub mem_mhz: Option<u32>,
    }

    impl Nvml {
        /// None when NVIDIA's driver (and with it NVML) is not installed.
        // each symbol's type comes from the field it is stored in
        #[allow(clippy::missing_transmute_annotations)]
        pub fn load() -> Option<Nvml> {
            unsafe {
                let lib = libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
                if lib.is_null() {
                    return None;
                }
                macro_rules! sym {
                    ($n:literal) => {{
                        let p = libc::dlsym(lib, concat!($n, "\0").as_ptr().cast());
                        if p.is_null() {
                            return None;
                        }
                        std::mem::transmute::<*mut c_void, _>(p)
                    }};
                }
                let init: unsafe extern "C" fn() -> Ret = sym!("nvmlInit_v2");
                if init() != 0 {
                    return None;
                }
                Some(Nvml {
                    f: Fns {
                        count: sym!("nvmlDeviceGetCount_v2"),
                        by_index: sym!("nvmlDeviceGetHandleByIndex_v2"),
                        pci: sym!("nvmlDeviceGetPciInfo_v3"),
                        name: sym!("nvmlDeviceGetName"),
                        util: sym!("nvmlDeviceGetUtilizationRates"),
                        enc: sym!("nvmlDeviceGetEncoderUtilization"),
                        dec: sym!("nvmlDeviceGetDecoderUtilization"),
                        mem: sym!("nvmlDeviceGetMemoryInfo"),
                        temp: sym!("nvmlDeviceGetTemperature"),
                        power: sym!("nvmlDeviceGetPowerUsage"),
                        limit: sym!("nvmlDeviceGetEnforcedPowerLimit"),
                        clock: sym!("nvmlDeviceGetClockInfo"),
                        proc_util: sym!("nvmlDeviceGetProcessUtilization"),
                        gfx_procs: sym!("nvmlDeviceGetGraphicsRunningProcesses_v3"),
                        compute_procs: sym!("nvmlDeviceGetComputeRunningProcesses_v3"),
                    },
                })
            }
        }

        /// Every device with its PCI address ("0000:01:00.0") and name.
        pub fn devices(&self) -> Vec<(Dev, String, String)> {
            let mut n = 0;
            if unsafe { (self.f.count)(&mut n) } != 0 {
                return Vec::new();
            }
            (0..n)
                .filter_map(|i| unsafe {
                    let mut d: Dev = std::ptr::null_mut();
                    if (self.f.by_index)(i, &mut d) != 0 {
                        return None;
                    }
                    let mut p: PciInfo = std::mem::zeroed();
                    if (self.f.pci)(d, &mut p) != 0 {
                        return None;
                    }
                    let mut name = [0 as c_char; 96];
                    let _ = (self.f.name)(d, name.as_mut_ptr(), 96);
                    let name = std::ffi::CStr::from_ptr(name.as_ptr()).to_string_lossy().into_owned();
                    Some((d, format!("{:04x}:{:02x}:{:02x}.0", p.domain, p.bus, p.device), name))
                })
                .collect()
        }

        pub fn read(&self, d: Dev) -> Reading {
            unsafe {
                let ok = |r: Ret| r == 0;
                let mut u = Utilization::default();
                let _ = (self.f.util)(d, &mut u);
                let (mut enc, mut dec, mut period) = (0, 0, 0);
                let _ = (self.f.enc)(d, &mut enc, &mut period);
                let _ = (self.f.dec)(d, &mut dec, &mut period);
                let mut mem = Memory::default();
                let _ = (self.f.mem)(d, &mut mem);
                let mut v = 0;
                let temp = ok((self.f.temp)(d, 0, &mut v)).then_some(v);
                let power_mw = ok((self.f.power)(d, &mut v)).then_some(v);
                let limit_mw = ok((self.f.limit)(d, &mut v)).then_some(v);
                let core_mhz = ok((self.f.clock)(d, 0, &mut v)).then_some(v);
                let mem_mhz = ok((self.f.clock)(d, 2, &mut v)).then_some(v);
                Reading { gpu: u.gpu, enc, dec, mem, temp, power_mw, limit_mw, core_mhz, mem_mhz }
            }
        }

        /// Per process: (pid, 3D %, encode %, decode %, memory bytes). `since` is the time of the
        /// previous call in microseconds since 1970, so each call covers the time in between.
        pub fn processes(&self, d: Dev, since: u64) -> Vec<(u32, u32, u32, u32, u64)> {
            let mut out: Vec<(u32, u32, u32, u32, u64)> = Vec::new();
            unsafe {
                let mut buf = vec![ProcUtil::default(); 256];
                let mut n = buf.len() as c_uint;
                if (self.f.proc_util)(d, buf.as_mut_ptr(), &mut n, since) == 0 {
                    for s in &buf[..(n as usize).min(buf.len())] {
                        match out.iter_mut().find(|o| o.0 == s.pid) {
                            Some(o) => (o.1, o.2, o.3) = (o.1.max(s.sm), o.2.max(s.enc), o.3.max(s.dec)),
                            None => out.push((s.pid, s.sm, s.enc, s.dec, 0)),
                        }
                    }
                }
                for list in [self.f.gfx_procs, self.f.compute_procs] {
                    let mut buf = vec![ProcInfo::default(); 256];
                    let mut n = buf.len() as c_uint;
                    if list(d, &mut n, buf.as_mut_ptr()) != 0 {
                        continue;
                    }
                    for p in &buf[..(n as usize).min(buf.len())] {
                        // "not available" when the driver can't tell, as on Windows hosts and some laptops
                        let m = if p.used_gpu_memory == u64::MAX { 0 } else { p.used_gpu_memory };
                        match out.iter_mut().find(|o| o.0 == p.pid) {
                            Some(o) => o.4 = o.4.max(m),
                            None => out.push((p.pid, 0, 0, 0, m)),
                        }
                    }
                }
            }
            out
        }
    }
}

// ---------------------------------------------------------------------------------------------

enum Src {
    /// amdgpu: gpu_busy_percent for the 3D engine
    Amd(Option<PathBuf>),
    Intel,
    Nvidia(nvml::Dev),
    /// intel_vpu: cumulative busy microseconds
    Micros(PathBuf, u64, Instant),
    /// another driver with gpu_busy_percent
    Percent(PathBuf),
    None,
}

struct Dev {
    pdev: String,
    family: Family,
    src: Src,
    vram_used: Option<PathBuf>,
    gtt_used: Option<PathBuf>,
    temp: Option<PathBuf>,
    power: Option<PathBuf>,
    fan: Option<PathBuf>,
    sclk: Option<PathBuf>,
    mclk: Option<PathBuf>,
    /// Intel's current clock, a plain MHz number
    freq: Option<PathBuf>,
}

impl Dev {
    fn bare(pdev: String, family: Family, src: Src) -> Dev {
        Dev { pdev, family, src, vram_used: None, gtt_used: None, temp: None, power: None, fan: None, sclk: None, mclk: None, freq: None }
    }
}

pub struct Devices {
    pub info: Vec<DeviceInfo>,
    devs: Vec<Dev>,
    nvml: Option<nvml::Nvml>,
    scan: Scanner,
    /// when NVML was last asked for per-process use, in microseconds since 1970
    nv_since: u64,
}

// the NVML handles are only used from the sampler thread
unsafe impl Send for Devices {}

fn read(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}
fn num(p: &Path) -> Option<u64> {
    read(p)?.parse().ok()
}
fn exists(p: PathBuf) -> Option<PathBuf> {
    p.exists().then_some(p)
}
fn hwmon(dev: &Path, file: &str) -> Option<PathBuf> {
    let dir = fs::read_dir(dev.join("hwmon")).ok()?;
    dir.flatten().map(|e| e.path().join(file)).find(|p| p.exists())
}
/// The active clock from a pp_dpm_* table (the line marked with '*').
fn dpm_mhz(p: &Path) -> Option<u32> {
    let s = read(p)?;
    let line = s.lines().find(|l| l.trim_end().ends_with('*'))?;
    let mhz = line.split_whitespace().find(|w| w.to_ascii_lowercase().ends_with("mhz"))?;
    mhz.trim_end_matches(|c: char| !c.is_ascii_digit()).parse().ok()
}
fn vendor_name(dev: &Path) -> &'static str {
    match read(&dev.join("vendor")).as_deref() {
        Some("0x1002") => "AMD",
        Some("0x10de") => "NVIDIA",
        Some("0x8086") => "Intel",
        Some("0x5143") => "Qualcomm",
        _ => "",
    }
}
fn driver(dev: &Path) -> String {
    fs::read_link(dev.join("driver")).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default()
}
fn pdev_of(dev: &Path) -> String {
    fs::canonicalize(dev).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase())).unwrap_or_default()
}

/// amdgpu's metrics table starts with a header whose format revision says what it describes:
/// 1 for graphics cards, 2 and up for the GPU inside a Ryzen processor.
fn amd_integrated(dev: &Path) -> Option<bool> {
    let b = fs::read(dev.join("gpu_metrics")).ok()?;
    (b.len() >= 4).then(|| b[2] >= 2)
}

/// Intel's built-in GPU always sits at PCI device 2 on bus 0.
fn intel_integrated(pdev: &str) -> bool {
    pdev.ends_with(":00:02.0")
}

impl Devices {
    pub fn new() -> Self {
        let nvml = nvml::Nvml::load();
        let nv_devs = nvml.as_ref().map(|n| n.devices()).unwrap_or_default();
        let mut info = Vec::new();
        let mut devs = Vec::new();
        let mut cards: Vec<PathBuf> = fs::read_dir("/sys/class/drm").map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        cards.retain(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("card") && !n.contains('-')));
        cards.sort();
        for card in cards {
            let dev = card.join("device");
            let drv = driver(&dev);
            let pdev = pdev_of(&dev);
            let vendor = vendor_name(&dev);
            let mut name = read(&dev.join("product_name")).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("{vendor} GPU ({drv})").trim().to_string());
            let vram_total = num(&dev.join("mem_info_vram_total")).unwrap_or(0);
            let gtt_total = num(&dev.join("mem_info_gtt_total")).unwrap_or(0);
            let busy_file = exists(dev.join("gpu_busy_percent"));
            let by_size = if vram_total >= 1024 * 1024 * 1024 { DeviceKind::Discrete } else { DeviceKind::Integrated };
            let nv = nv_devs.iter().find(|n| n.1 == pdev);
            let (family, kind, src) = match drv.as_str() {
                "amdgpu" => (Family::Amd, match amd_integrated(&dev) {
                    Some(true) => DeviceKind::Integrated,
                    Some(false) => DeviceKind::Discrete,
                    None => by_size,
                }, Src::Amd(busy_file)),
                "i915" | "xe" => (Family::Intel, if intel_integrated(&pdev) { DeviceKind::Integrated } else { DeviceKind::Discrete }, Src::Intel),
                "nvidia" if nv.is_some() => (Family::Nvidia, DeviceKind::Discrete, Src::Nvidia(nv.map(|n| n.0).unwrap_or(std::ptr::null_mut()))),
                _ => (Family::Other, by_size, busy_file.map(Src::Percent).unwrap_or(Src::None)),
            };
            let mut dedicated = vram_total;
            if let (Some(n), Some(nm)) = (nv, nvml.as_ref()) {
                name = format!("NVIDIA {}", n.2.trim_start_matches("NVIDIA ")).trim().to_string();
                dedicated = nm.read(n.0).mem.total;
            }
            let engines = match (&src, family) {
                (Src::Percent(_), Family::Other) => vec![("3D".to_string(), EngineKind::Graphics)],
                (_, f) => engines_for(f),
            };
            info.push(DeviceInfo { name, kind, dedicated, shared: gtt_total, engines, location: pdev.clone() });
            let freq = exists(card.join("gt_act_freq_mhz")).or_else(|| exists(dev.join("tile0/gt0/freq0/act_freq")));
            devs.push(Dev {
                vram_used: exists(dev.join("mem_info_vram_used")),
                gtt_used: exists(dev.join("mem_info_gtt_used")),
                temp: hwmon(&dev, "temp1_input").or_else(|| hwmon(&dev, "temp2_input")),
                power: hwmon(&dev, "power1_average").or_else(|| hwmon(&dev, "power1_input")),
                fan: hwmon(&dev, "fan1_input"),
                sclk: exists(dev.join("pp_dpm_sclk")),
                mclk: exists(dev.join("pp_dpm_mclk")),
                freq,
                ..Dev::bare(pdev, family, src)
            });
        }
        // NVIDIA cards without a DRM entry (nvidia-drm not loaded)
        if let Some(nm) = nvml.as_ref() {
            for (d, pdev, name) in &nv_devs {
                if devs.iter().any(|x| &x.pdev == pdev) {
                    continue;
                }
                info.push(DeviceInfo {
                    name: format!("NVIDIA {}", name.trim_start_matches("NVIDIA ")),
                    kind: DeviceKind::Discrete,
                    dedicated: nm.read(*d).mem.total,
                    shared: 0,
                    engines: engines_for(Family::Nvidia),
                    location: pdev.clone(),
                });
                devs.push(Dev::bare(pdev.clone(), Family::Nvidia, Src::Nvidia(*d)));
            }
        }
        // NPUs and other accelerators registered with the kernel's accel subsystem
        let mut accels: Vec<PathBuf> = fs::read_dir("/sys/class/accel").map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        accels.sort();
        for acc in accels {
            let dev = acc.join("device");
            let drv = driver(&dev);
            let vendor = vendor_name(&dev);
            let npu = drv.contains("vpu") || drv.contains("xdna") || drv.contains("npu") || drv.contains("ivpu");
            let src = exists(dev.join("npu_busy_time_us")).map(|p| Src::Micros(p, 0, Instant::now())).unwrap_or(Src::None);
            let engines = if matches!(src, Src::None) { Vec::new() } else { vec![("Compute".to_string(), EngineKind::Compute)] };
            info.push(DeviceInfo {
                name: format!("{vendor} {} ({drv})", if npu { "NPU" } else { "Accelerator" }).trim().to_string(),
                kind: if npu { DeviceKind::Npu } else { DeviceKind::Accelerator },
                dedicated: 0,
                shared: 0,
                engines,
                location: String::new(),
            });
            devs.push(Dev { temp: hwmon(&dev, "temp1_input"), ..Dev::bare(pdev_of(&dev), Family::Other, src) });
        }
        // discrete GPUs first, then integrated, then NPUs and other accelerators, as on Windows
        let mut idx: Vec<usize> = (0..info.len()).collect();
        idx.sort_by_key(|&i| info[i].kind as u8);
        let info: Vec<DeviceInfo> = idx.iter().map(|&i| info[i].clone()).collect();
        let mut slots: Vec<Option<Dev>> = devs.into_iter().map(Some).collect();
        let devs = idx.iter().map(|&i| slots[i].take().expect("each device is taken once")).collect();
        let mut s = Self { info, devs, nvml, scan: Scanner::default(), nv_since: 0 };
        s.read();
        s
    }

    /// the devices fdinfo is read for: AMD and Intel
    fn drm_devs(&self) -> Vec<(String, Family, usize)> {
        self.devs.iter().enumerate().filter(|(_, d)| matches!(d.family, Family::Amd | Family::Intel)).map(|(i, d)| (d.pdev.clone(), d.family, i)).collect()
    }

    fn refresh_scan(&mut self) {
        let drm = self.drm_devs();
        if !drm.is_empty() && !self.scan.fresh() {
            self.scan.scan(&drm);
        }
    }

    pub fn read(&mut self) -> Vec<DeviceReading> {
        self.refresh_scan();
        let mut out = Vec::with_capacity(self.devs.len());
        for (i, d) in self.devs.iter_mut().enumerate() {
            let mut r = DeviceReading::default();
            // engine load summed over the programs using the device
            let n = self.info[i].engines.len();
            let mut sum = vec![0.0f32; n];
            let (mut vram, mut sys) = (0, 0);
            for u in self.scan.uses.iter().filter(|u| u.dev == i) {
                for (s, b) in sum.iter_mut().zip(&u.busy) {
                    *s = (*s + b).min(100.0);
                }
                vram += u.vram;
                sys += u.sys;
            }
            match &mut d.src {
                Src::Amd(busy) => {
                    // the driver's own figure for 3D counts every program, including other users'
                    if let Some(v) = busy.as_deref().and_then(num) {
                        sum[0] = v as f32;
                    }
                    r.engines = sum;
                }
                Src::Intel => {
                    r.engines = sum;
                    (r.dedicated_used, r.shared_used) = (vram, sys);
                }
                Src::Nvidia(h) => {
                    if let Some(nm) = self.nvml.as_ref() {
                        let v = nm.read(*h);
                        r.engines = vec![v.gpu as f32, v.enc as f32, v.dec as f32];
                        r.dedicated_used = v.mem.used;
                        r.temperature = v.temp.map(|t| t as f32);
                        r.power_watts = v.power_mw.map(|p| p as f32 / 1000.0);
                        r.power_limit = v.limit_mw.filter(|&l| l > 0).map(|l| l as f32 / 1000.0);
                        r.power_pct = v.power_mw.zip(v.limit_mw).filter(|l| l.1 > 0).map(|(p, l)| p as f32 / l as f32 * 100.0);
                        r.core_mhz = v.core_mhz;
                        r.mem_mhz = v.mem_mhz;
                    }
                }
                Src::Percent(p) => r.engines.push(num(p).unwrap_or(0) as f32),
                Src::Micros(p, prev, at) => {
                    let v = num(p).unwrap_or(0);
                    let now = Instant::now();
                    let wall = now.duration_since(*at).as_secs_f64() * 1e6;
                    let pct = if *prev > 0 && wall > 0.0 { (v.saturating_sub(*prev) as f64 / wall * 100.0).min(100.0) as f32 } else { 0.0 };
                    (*prev, *at) = (v, now);
                    r.engines.push(pct);
                }
                Src::None => {}
            }
            if let Some(v) = d.vram_used.as_deref().and_then(num) {
                r.dedicated_used = v;
            }
            if let Some(v) = d.gtt_used.as_deref().and_then(num) {
                r.shared_used = v;
            }
            r.temperature = r.temperature.or_else(|| d.temp.as_deref().and_then(num).map(|m| m as f32 / 1000.0));
            r.power_watts = r.power_watts.or_else(|| d.power.as_deref().and_then(num).map(|uw| uw as f32 / 1e6));
            r.fan_rpm = d.fan.as_deref().and_then(num).map(|v| v as u32);
            r.core_mhz = r.core_mhz.or_else(|| d.sclk.as_deref().and_then(dpm_mhz)).or_else(|| d.freq.as_deref().and_then(num).map(|v| v as u32));
            r.mem_mhz = r.mem_mhz.or_else(|| d.mclk.as_deref().and_then(dpm_mhz));
            out.push(r);
        }
        out
    }

    /// Per-process use of each device: from fdinfo for AMD and Intel, from NVML for NVIDIA.
    /// Programs of other users are only seen when Nyx runs as root.
    pub fn processes(&mut self, _procs: &[(u32, u64)]) -> Vec<Vec<DeviceProc>> {
        self.refresh_scan();
        let now_us = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(0);
        // the first call covers the last second
        let since = if self.nv_since == 0 { now_us.saturating_sub(1_000_000) } else { self.nv_since };
        self.nv_since = now_us;
        let mut out = vec![Vec::new(); self.devs.len()];
        for u in &self.scan.uses {
            if u.busy.iter().any(|&b| b > 0.0) || u.vram + u.sys > 0 {
                out[u.dev].push(DeviceProc { pid: u.pid, engines: u.busy.clone(), dedicated: u.vram, shared: u.sys });
            }
        }
        if let Some(nm) = self.nvml.as_ref() {
            for (i, d) in self.devs.iter().enumerate() {
                if let Src::Nvidia(h) = d.src {
                    for (pid, sm, enc, dec, mem) in nm.processes(h, since) {
                        out[i].push(DeviceProc { pid, engines: vec![sm as f32, enc as f32, dec as f32], dedicated: mem, shared: 0 });
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AMD: &str = "pos:\t0\nflags:\t02100002\ndrm-driver:\tamdgpu\ndrm-client-id:\t14\ndrm-pdev:\t0000:03:00.0\npasid:\t32770\ndrm-memory-vram:\t62432 KiB\ndrm-memory-gtt: \t2048 KiB\ndrm-memory-cpu: \t0 KiB\ndrm-engine-gfx:\t1786375042 ns\ndrm-engine-compute:\t0 ns\ndrm-engine-dec:\t5 ns\n";
    const I915: &str = "drm-driver:\ti915\ndrm-client-id:\t7\ndrm-pdev:\t0000:00:02.0\ndrm-total-system0:\t8 MiB\ndrm-resident-system0:\t8 MiB\ndrm-engine-render:\t9288864723 ns\ndrm-engine-copy:\t0 ns\ndrm-engine-video:\t0 ns\ndrm-engine-capacity-video:\t2\ndrm-engine-video-enhance:\t0 ns\n";
    const XE: &str = "drm-driver:\txe\ndrm-client-id:\t4\ndrm-pdev:\t0000:00:02.0\ndrm-total-system:\t0\ndrm-resident-gtt:\t4096 KiB\ndrm-cycles-rcs:\t28257900\ndrm-total-cycles-rcs:\t7655183225\ndrm-cycles-bcs:\t0\ndrm-total-cycles-bcs:\t7655183225\ndrm-engine-capacity-vcs:\t2\n";

    #[test]
    fn reads_amdgpu_fdinfo() {
        let r = parse_fdinfo(AMD).unwrap();
        assert_eq!((r.pdev.as_str(), r.client), ("0000:03:00.0", 14));
        assert_eq!((r.vram, r.sys), (62432 << 10, 2048 << 10));
        assert!(r.engines.contains(&("gfx".into(), 1786375042, 0)));
        assert_eq!(slot(Family::Amd, "gfx"), Some(0));
        assert_eq!(slot(Family::Amd, "dec"), Some(3));
        assert_eq!(slot(Family::Amd, "enc_1"), Some(4));
    }

    #[test]
    fn reads_intel_fdinfo() {
        let r = parse_fdinfo(I915).unwrap();
        assert_eq!(r.sys, 8 << 20);
        assert_eq!(r.capacity, vec![("video".to_string(), 2)]);
        assert_eq!(slot(Family::Intel, "video-enhance"), Some(3));
        let x = parse_fdinfo(XE).unwrap();
        assert!(x.engines.contains(&("rcs".into(), 28257900, 7655183225)));
        assert_eq!(x.sys, 4096 << 10);
        assert!(intel_integrated(&x.pdev));
    }

    #[test]
    fn skips_handles_without_a_client() {
        assert!(parse_fdinfo("pos:\t0\nflags:\t02\n").is_none());
    }

    #[test]
    fn busy_percent() {
        // 250 ms busy in one second
        assert_eq!(busy_pct((0, 0), (250_000_000, 0), 1e9, 1), 25.0);
        // two video engines, one busy the whole time
        assert_eq!(busy_pct((0, 0), (1_000_000_000, 0), 1e9, 2), 50.0);
        // xe: cycles against the total
        assert_eq!(busy_pct((100, 1000), (600, 2000), 0.0, 1), 50.0);
    }
}
