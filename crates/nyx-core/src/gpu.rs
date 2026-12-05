//! Graphics and AI accelerators: GPUs, NPUs and any other device the OS schedules work on.
//!
//! Windows reads the graphics kernel (D3DKMT), the same source Task Manager uses, so every engine the
//! driver exposes is seen (3D, compute, copy, video encode and decode, and vendor-specific ones), and
//! compute-only devices such as NPUs are listed too. Linux reads sysfs (`/sys/class/drm`, `/sys/class/accel`).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Discrete,
    Integrated,
    Npu,
    Accelerator,
}

impl DeviceKind {
    pub fn label(self) -> &'static str {
        match self {
            DeviceKind::Discrete => "Discrete GPU",
            DeviceKind::Integrated => "Integrated GPU",
            DeviceKind::Npu => "NPU",
            DeviceKind::Accelerator => "Accelerator",
        }
    }
}

/// What an engine does, for ordering and color. Names come from the driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EngineKind {
    Graphics,
    Compute,
    Encode,
    Decode,
    VideoProcessing,
    Copy,
    Other,
}

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub name: String,
    pub kind: DeviceKind,
    /// Dedicated memory size; 0 when the device has none (integrated GPUs, most NPUs).
    pub dedicated: u64,
    /// System memory the device may borrow.
    pub shared: u64,
    pub engines: Vec<(String, EngineKind)>,
    /// Location such as "PCI bus 1, device 0".
    pub location: String,
}

#[derive(Clone, Debug, Default)]
pub struct DeviceReading {
    /// Busy percent per engine, same order as `DeviceInfo::engines`.
    pub engines: Vec<f32>,
    pub dedicated_used: u64,
    pub shared_used: u64,
    /// Degrees Celsius.
    pub temperature: Option<f32>,
    /// Percent of the board's power limit (Windows) or watts (Linux, see `power_watts`).
    pub power_pct: Option<f32>,
    pub power_watts: Option<f32>,
    pub fan_rpm: Option<u32>,
    pub core_mhz: Option<u32>,
    pub mem_mhz: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct DeviceProc {
    pub pid: u32,
    /// Busy percent per engine, same order as `DeviceInfo::engines`.
    pub engines: Vec<f32>,
    pub dedicated: u64,
    pub shared: u64,
}

pub use imp::Devices;

/// Turns driver names like "VideoDecode_1" into "Video Decode".
#[allow(dead_code)]
fn pretty(name: &str) -> String {
    let base = match name.rsplit_once('_') {
        Some((b, n)) if !b.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => b,
        _ => name,
    };
    let mut out = String::with_capacity(base.len() + 4);
    let mut prev_lower = false;
    for ch in base.chars() {
        if ch == '_' {
            out.push(' ');
            prev_lower = false;
            continue;
        }
        if ch.is_ascii_uppercase() && prev_lower {
            out.push(' ');
        }
        prev_lower = ch.is_ascii_lowercase();
        out.push(ch);
    }
    match out.as_str() {
        "Cuda" => "CUDA".into(),
        "Graphics" => "3D".into(),
        "OFA" => "Optical Flow".into(),
        _ => out,
    }
}

#[allow(dead_code)]
fn kind_from_name(name: &str) -> EngineKind {
    let n = name.to_ascii_lowercase();
    if n.contains("encode") {
        EngineKind::Encode
    } else if n.contains("decode") || n.contains("jpeg") {
        EngineKind::Decode
    } else if n.contains("processing") {
        EngineKind::VideoProcessing
    } else if n.contains("copy") {
        EngineKind::Copy
    } else if n.contains("compute") || n.contains("cuda") || n.contains("npu") {
        EngineKind::Compute
    } else if n.contains("3d") || n.contains("graphics") || n.contains("render") {
        EngineKind::Graphics
    } else {
        EngineKind::Other
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::collections::HashMap;
    use std::time::Instant;
    use windows_sys::Wdk::Graphics::Direct3D::*;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LUID};
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION};

    struct Adapter {
        handle: u32,
        luid: LUID,
        /// engine group of each node
        node_group: Vec<usize>,
        /// whether each memory segment is an aperture (system memory) segment
        aperture: Vec<bool>,
        three_d_node: Option<u32>,
        prev: Vec<i64>,
        prev_at: Instant,
        sensors: bool,
        proc_prev: HashMap<u32, Vec<i64>>,
        proc_at: Instant,
    }

    pub struct Devices {
        pub info: Vec<DeviceInfo>,
        adapters: Vec<Adapter>,
        handles: HashMap<u32, (u64, HANDLE)>,
    }

    fn wide(s: &[u16]) -> String {
        let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
        String::from_utf16_lossy(&s[..end]).trim().to_string()
    }

    fn query_info<T>(h: u32, ty: KMTQUERYADAPTERINFOTYPE, out: &mut T) -> bool {
        let mut q = D3DKMT_QUERYADAPTERINFO {
            hAdapter: h,
            Type: ty,
            pPrivateDriverData: (out as *mut T).cast(),
            PrivateDriverDataSize: std::mem::size_of::<T>() as u32,
        };
        unsafe { D3DKMTQueryAdapterInfo(&mut q) >= 0 }
    }

    fn stats(luid: LUID, process: HANDLE, ty: D3DKMT_QUERYSTATISTICS_TYPE, id: u32) -> Option<D3DKMT_QUERYSTATISTICS> {
        let mut q: D3DKMT_QUERYSTATISTICS = unsafe { std::mem::zeroed() };
        q.Type = ty;
        q.AdapterLuid = luid;
        q.hProcess = process;
        // every per-id query (node, segment) puts its id in the first field of the union
        q.Anonymous.QueryNode.NodeId = id;
        (unsafe { D3DKMTQueryStatistics(&q) } >= 0).then_some(q)
    }

    /// Adapters including compute-only devices (NPUs) when the OS supports it.
    fn enumerate() -> Vec<D3DKMT_ADAPTERINFO> {
        type Enum3 = unsafe extern "system" fn(*mut D3DKMT_ENUMADAPTERS3) -> i32;
        let mut list: Vec<D3DKMT_ADAPTERINFO> = vec![unsafe { std::mem::zeroed() }; 32];
        unsafe {
            let name: Vec<u16> = "gdi32.dll\0".encode_utf16().collect();
            let mut m = GetModuleHandleW(name.as_ptr());
            if m.is_null() {
                m = LoadLibraryW(name.as_ptr());
            }
            if !m.is_null() {
                if let Some(f) = GetProcAddress(m, c"D3DKMTEnumAdapters3".as_ptr().cast()) {
                    let f: Enum3 = std::mem::transmute(f);
                    let mut e: D3DKMT_ENUMADAPTERS3 = std::mem::zeroed();
                    e.Filter.Value = 1; // IncludeComputeOnly
                    e.NumAdapters = list.len() as u32;
                    e.pAdapters = list.as_mut_ptr();
                    if f(&mut e) >= 0 {
                        list.truncate(e.NumAdapters as usize);
                        return list;
                    }
                }
            }
            let mut e = D3DKMT_ENUMADAPTERS2 { NumAdapters: list.len() as u32, pAdapters: list.as_mut_ptr() };
            if D3DKMTEnumAdapters2(&mut e) >= 0 {
                list.truncate(e.NumAdapters as usize);
                return list;
            }
        }
        Vec::new()
    }

    impl Devices {
        pub fn new() -> Self {
            let mut info = Vec::new();
            let mut adapters = Vec::new();
            for a in enumerate() {
                let mut ty: D3DKMT_ADAPTERTYPE = unsafe { std::mem::zeroed() };
                if !query_info(a.hAdapter, KMTQAITYPE_ADAPTERTYPE, &mut ty) {
                    continue;
                }
                let bits = unsafe { ty.Anonymous.Value };
                let (display, software, integrated, compute_only) = (bits & 2 != 0, bits & 4 != 0, bits & 32 != 0, bits & (1 << 11) != 0);
                if software {
                    continue; // Microsoft Basic Render Driver
                }
                let Some(ad) = stats(a.AdapterLuid, std::ptr::null_mut(), D3DKMT_QUERYSTATISTICS_ADAPTER, 0) else { continue };
                let (nb_seg, nodes) = unsafe { (ad.QueryResult.AdapterInformation.NbSegments, ad.QueryResult.AdapterInformation.NodeCount) };
                if nodes == 0 {
                    continue;
                }
                let mut reg: D3DKMT_ADAPTERREGISTRYINFO = unsafe { std::mem::zeroed() };
                let mut name = if query_info(a.hAdapter, KMTQAITYPE_ADAPTERREGISTRYINFO, &mut reg) { wide(&reg.AdapterString) } else { String::new() };
                if name.is_empty() {
                    let mut d: D3DKMT_DRIVER_DESCRIPTION = unsafe { std::mem::zeroed() };
                    if query_info(a.hAdapter, KMTQAITYPE_DRIVER_DESCRIPTION, &mut d) {
                        name = wide(&d.DriverDescription);
                    }
                }
                let mut seg: D3DKMT_SEGMENTSIZEINFO = unsafe { std::mem::zeroed() };
                query_info(a.hAdapter, KMTQAITYPE_GETSEGMENTSIZE, &mut seg);

                // engines, grouped by their driver name ("Copy_1" and "Copy_2" are one Copy engine)
                let mut groups: Vec<(String, EngineKind)> = Vec::new();
                let mut node_group = Vec::with_capacity(nodes as usize);
                let mut three_d_node = None;
                for n in 0..nodes {
                    let mut md: D3DKMT_NODEMETADATA = unsafe { std::mem::zeroed() };
                    md.NodeOrdinalAndAdapterIndex = n;
                    let (raw, ety) = if query_info(a.hAdapter, KMTQAITYPE_NODEMETADATA, &mut md) {
                        {
                            let (fname, ety) = (md.NodeData.FriendlyName, md.NodeData.EngineType); // packed: copy out first
                            (wide(&fname), ety)
                        }
                    } else {
                        (format!("Engine {n}"), DXGK_ENGINE_TYPE_OTHER)
                    };
                    // many drivers leave the name empty for standard engines; name those by their type
                    let label = if raw.is_empty() {
                        match ety {
                            DXGK_ENGINE_TYPE_3D => "3D",
                            DXGK_ENGINE_TYPE_VIDEO_DECODE => "Video Decode",
                            DXGK_ENGINE_TYPE_VIDEO_ENCODE => "Video Encode",
                            DXGK_ENGINE_TYPE_VIDEO_PROCESSING => "Video Processing",
                            DXGK_ENGINE_TYPE_SCENE_ASSEMBLY => "Scene Assembly",
                            DXGK_ENGINE_TYPE_COPY => "Copy",
                            DXGK_ENGINE_TYPE_OVERLAY => "Overlay",
                            DXGK_ENGINE_TYPE_CRYPTO => "Security",
                            _ => "Compute",
                        }
                        .to_string()
                    } else {
                        pretty(&raw)
                    };
                    let kind = match ety {
                        DXGK_ENGINE_TYPE_3D => EngineKind::Graphics,
                        DXGK_ENGINE_TYPE_VIDEO_DECODE => EngineKind::Decode,
                        DXGK_ENGINE_TYPE_VIDEO_ENCODE => EngineKind::Encode,
                        DXGK_ENGINE_TYPE_VIDEO_PROCESSING => EngineKind::VideoProcessing,
                        DXGK_ENGINE_TYPE_COPY => EngineKind::Copy,
                        _ => kind_from_name(&label),
                    };
                    if kind == EngineKind::Graphics && three_d_node.is_none() {
                        three_d_node = Some(n);
                    }
                    let g = match groups.iter().position(|(l, _)| *l == label) {
                        Some(g) => g,
                        None => {
                            groups.push((label, kind));
                            groups.len() - 1
                        }
                    };
                    node_group.push(g);
                }
                // stable display order: graphics, compute, encode, decode, … but keep node mapping
                let mut order: Vec<usize> = (0..groups.len()).collect();
                order.sort_by_key(|&g| (groups[g].1, g));
                let remap: Vec<usize> = {
                    let mut r = vec![0; groups.len()];
                    for (new, &old) in order.iter().enumerate() {
                        r[old] = new;
                    }
                    r
                };
                let groups: Vec<(String, EngineKind)> = order.iter().map(|&g| groups[g].clone()).collect();
                let node_group: Vec<usize> = node_group.iter().map(|&g| remap[g]).collect();

                let aperture = (0..nb_seg)
                    .map(|s| stats(a.AdapterLuid, std::ptr::null_mut(), D3DKMT_QUERYSTATISTICS_SEGMENT, s).map(|q| unsafe { q.QueryResult.SegmentInformation.Aperture != 0 }).unwrap_or(true))
                    .collect();

                let lower = name.to_ascii_lowercase();
                let kind = if compute_only && !display {
                    if lower.contains("npu") || lower.contains("ai boost") || lower.contains("neural") || lower.contains("hexagon") { DeviceKind::Npu } else { DeviceKind::Accelerator }
                } else if integrated || seg.DedicatedVideoMemorySize < 1024 * 1024 * 1024 {
                    DeviceKind::Integrated
                } else {
                    DeviceKind::Discrete
                };
                let mut caps: D3DKMT_ADAPTER_PERFDATACAPS = unsafe { std::mem::zeroed() };
                let sensors = query_info(a.hAdapter, KMTQAITYPE_ADAPTERPERFDATA_CAPS, &mut caps);
                let mut addr: D3DKMT_ADAPTERADDRESS = unsafe { std::mem::zeroed() };
                let location = if query_info(a.hAdapter, KMTQAITYPE_ADAPTERADDRESS, &mut addr) && (addr.BusNumber | addr.DeviceNumber) != 0 {
                    format!("PCI bus {}, device {}, function {}", addr.BusNumber, addr.DeviceNumber, addr.FunctionNumber)
                } else {
                    String::new()
                };
                info.push(DeviceInfo {
                    name: if name.is_empty() { kind.label().to_string() } else { name },
                    kind,
                    dedicated: seg.DedicatedVideoMemorySize,
                    shared: seg.SharedSystemMemorySize,
                    engines: groups,
                    location,
                });
                adapters.push(Adapter {
                    handle: a.hAdapter,
                    luid: a.AdapterLuid,
                    node_group,
                    aperture,
                    three_d_node,
                    prev: Vec::new(),
                    prev_at: Instant::now(),
                    sensors,
                    proc_prev: HashMap::new(),
                    proc_at: Instant::now(),
                });
            }
            // discrete GPUs first, then integrated, then NPUs and other accelerators
            let mut idx: Vec<usize> = (0..info.len()).collect();
            idx.sort_by_key(|&i| info[i].kind as u8);
            let info = idx.iter().map(|&i| info[i].clone()).collect();
            let mut slots: Vec<Option<Adapter>> = adapters.into_iter().map(Some).collect();
            let adapters = idx.iter().map(|&i| slots[i].take().expect("each adapter is taken once")).collect();
            Self { info, adapters, handles: HashMap::new() }
        }

        pub fn read(&mut self) -> Vec<DeviceReading> {
            let mut out = Vec::with_capacity(self.adapters.len());
            for (a, info) in self.adapters.iter_mut().zip(&self.info) {
                let now = Instant::now();
                let wall = now.duration_since(a.prev_at).as_secs_f64() * 1e7; // 100 ns units
                a.prev_at = now;
                let mut r = DeviceReading { engines: vec![0.0; info.engines.len()], ..Default::default() };
                let mut times = Vec::with_capacity(a.node_group.len());
                for (n, &g) in a.node_group.iter().enumerate() {
                    let q = stats(a.luid, std::ptr::null_mut(), D3DKMT_QUERYSTATISTICS_NODE, n as u32);
                    let t = q.as_ref().map(|q| unsafe { q.QueryResult.NodeInformation.GlobalInformation.RunningTime }).unwrap_or(0);
                    if let (Some(&p), true) = (a.prev.get(n), wall > 0.0) {
                        let busy = ((t - p).max(0) as f64 / wall * 100.0).min(100.0) as f32;
                        r.engines[g] = r.engines[g].max(busy);
                    }
                    if Some(n as u32) == a.three_d_node {
                        if let Some(q) = &q {
                            let f = unsafe { q.QueryResult.NodeInformation.NodePerfData.Frequency };
                            if f > 0 {
                                r.core_mhz = Some((f / 1_000_000) as u32);
                            }
                        }
                    }
                    times.push(t);
                }
                a.prev = times;
                for (s, &ap) in a.aperture.iter().enumerate() {
                    if let Some(q) = stats(a.luid, std::ptr::null_mut(), D3DKMT_QUERYSTATISTICS_SEGMENT, s as u32) {
                        let b = unsafe { q.QueryResult.SegmentInformation.BytesResident };
                        if ap { r.shared_used += b } else { r.dedicated_used += b }
                    }
                }
                if a.sensors {
                    let mut p: D3DKMT_ADAPTER_PERFDATA = unsafe { std::mem::zeroed() };
                    if query_info(a.handle, KMTQAITYPE_ADAPTERPERFDATA, &mut p) {
                        r.temperature = (p.Temperature > 0).then(|| p.Temperature as f32 / 10.0);
                        r.power_pct = (p.Power > 0).then(|| p.Power as f32 / 10.0);
                        r.fan_rpm = (p.FanRPM > 0).then_some(p.FanRPM);
                        r.mem_mhz = (p.MemoryFrequency > 0).then(|| (p.MemoryFrequency / 1_000_000) as u32);
                    }
                }
                out.push(r);
            }
            out
        }

        /// Per-process use of each device. `procs` is (pid, start time) for every live process; handles are
        /// kept open between calls so each process is opened once.
        pub fn processes(&mut self, procs: &[(u32, u64)]) -> Vec<Vec<DeviceProc>> {
            let alive: HashMap<u32, u64> = procs.iter().copied().collect();
            self.handles.retain(|pid, (st, h)| {
                let keep = alive.get(pid) == Some(st);
                if !keep && !h.is_null() {
                    unsafe { CloseHandle(*h) };
                }
                keep
            });
            for &(pid, st) in procs {
                if pid > 4 && !self.handles.contains_key(&pid) {
                    // the graphics kernel only answers for handles with full query rights
                    let h = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid) };
                    self.handles.insert(pid, (st, h));
                }
            }
            let mut out = Vec::with_capacity(self.adapters.len());
            for (a, info) in self.adapters.iter_mut().zip(&self.info) {
                let now = Instant::now();
                let wall = now.duration_since(a.proc_at).as_secs_f64() * 1e7;
                a.proc_at = now;
                let mut list = Vec::new();
                let mut next = HashMap::new();
                for (&pid, &(_, h)) in &self.handles {
                    if h.is_null() || stats(a.luid, h, D3DKMT_QUERYSTATISTICS_PROCESS_ADAPTER, 0).is_none() {
                        continue; // never touched this device
                    }
                    let mut p = DeviceProc { pid, engines: vec![0.0; info.engines.len()], ..Default::default() };
                    let mut times = Vec::with_capacity(a.node_group.len());
                    let prev = a.proc_prev.get(&pid);
                    for (n, &g) in a.node_group.iter().enumerate() {
                        let t = stats(a.luid, h, D3DKMT_QUERYSTATISTICS_PROCESS_NODE, n as u32)
                            .map(|q| unsafe { q.QueryResult.ProcessNodeInformation.RunningTime })
                            .unwrap_or(0);
                        if let Some(&pt) = prev.and_then(|v| v.get(n)) {
                            let busy = ((t - pt).max(0) as f64 / wall.max(1.0) * 100.0).min(100.0) as f32;
                            p.engines[g] = p.engines[g].max(busy);
                        }
                        times.push(t);
                    }
                    for (s, &ap) in a.aperture.iter().enumerate() {
                        if let Some(q) = stats(a.luid, h, D3DKMT_QUERYSTATISTICS_PROCESS_SEGMENT, s as u32) {
                            let b = unsafe { q.QueryResult.ProcessSegmentInformation.BytesCommitted };
                            if ap { p.shared += b } else { p.dedicated += b }
                        }
                    }
                    next.insert(pid, times);
                    list.push(p);
                }
                a.proc_prev = next;
                out.push(list);
            }
            out
        }
    }

    impl Drop for Devices {
        fn drop(&mut self) {
            for (_, (_, h)) in self.handles.drain() {
                if !h.is_null() {
                    unsafe { CloseHandle(h) };
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    enum Busy {
        /// amdgpu: gpu_busy_percent
        Percent(PathBuf),
        /// intel_vpu: cumulative busy microseconds
        Micros(PathBuf, u64, Instant),
        None,
    }

    struct Dev {
        busy: Busy,
        vram_used: Option<PathBuf>,
        gtt_used: Option<PathBuf>,
        temp: Option<PathBuf>,
        power: Option<PathBuf>,
        fan: Option<PathBuf>,
        sclk: Option<PathBuf>,
        mclk: Option<PathBuf>,
    }

    pub struct Devices {
        pub info: Vec<DeviceInfo>,
        devs: Vec<Dev>,
    }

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

    impl Devices {
        pub fn new() -> Self {
            let mut info = Vec::new();
            let mut devs = Vec::new();
            let mut cards: Vec<PathBuf> = fs::read_dir("/sys/class/drm")
                .map(|d| d.flatten().map(|e| e.path()).collect())
                .unwrap_or_default();
            cards.retain(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("card") && !n.contains('-')));
            cards.sort();
            for card in cards {
                let dev = card.join("device");
                let drv = driver(&dev);
                let vendor = vendor_name(&dev);
                let name = read(&dev.join("product_name")).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("{vendor} GPU ({drv})").trim().to_string());
                let vram_total = num(&dev.join("mem_info_vram_total")).unwrap_or(0);
                let gtt_total = num(&dev.join("mem_info_gtt_total")).unwrap_or(0);
                let busy = exists(dev.join("gpu_busy_percent")).map(Busy::Percent).unwrap_or(Busy::None);
                let engines = if matches!(busy, Busy::None) { Vec::new() } else { vec![("3D".to_string(), EngineKind::Graphics)] };
                info.push(DeviceInfo {
                    name,
                    kind: if vram_total >= 1024 * 1024 * 1024 { DeviceKind::Discrete } else { DeviceKind::Integrated },
                    dedicated: vram_total,
                    shared: gtt_total,
                    engines,
                    location: fs::read_link(&dev).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default(),
                });
                devs.push(Dev {
                    busy,
                    vram_used: exists(dev.join("mem_info_vram_used")),
                    gtt_used: exists(dev.join("mem_info_gtt_used")),
                    temp: hwmon(&dev, "temp1_input"),
                    power: hwmon(&dev, "power1_average").or_else(|| hwmon(&dev, "power1_input")),
                    fan: hwmon(&dev, "fan1_input"),
                    sclk: exists(dev.join("pp_dpm_sclk")),
                    mclk: exists(dev.join("pp_dpm_mclk")),
                });
            }
            // NPUs and other accelerators registered with the kernel's accel subsystem
            let mut accels: Vec<PathBuf> = fs::read_dir("/sys/class/accel").map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
            accels.sort();
            for acc in accels {
                let dev = acc.join("device");
                let drv = driver(&dev);
                let vendor = vendor_name(&dev);
                let npu = drv.contains("vpu") || drv.contains("xdna") || drv.contains("npu") || drv.contains("ivpu");
                let busy = exists(dev.join("npu_busy_time_us")).map(|p| Busy::Micros(p, 0, Instant::now())).unwrap_or(Busy::None);
                let engines = if matches!(busy, Busy::None) { Vec::new() } else { vec![("Compute".to_string(), EngineKind::Compute)] };
                info.push(DeviceInfo {
                    name: format!("{vendor} {} ({drv})", if npu { "NPU" } else { "Accelerator" }).trim().to_string(),
                    kind: if npu { DeviceKind::Npu } else { DeviceKind::Accelerator },
                    dedicated: 0,
                    shared: 0,
                    engines,
                    location: String::new(),
                });
                devs.push(Dev { busy, vram_used: None, gtt_used: None, temp: hwmon(&dev, "temp1_input"), power: None, fan: None, sclk: None, mclk: None });
            }
            let mut s = Self { info, devs };
            s.read();
            s
        }

        pub fn read(&mut self) -> Vec<DeviceReading> {
            self.devs
                .iter_mut()
                .map(|d| {
                    let mut r = DeviceReading::default();
                    match &mut d.busy {
                        Busy::Percent(p) => r.engines.push(num(p).unwrap_or(0) as f32),
                        Busy::Micros(p, prev, at) => {
                            let v = num(p).unwrap_or(0);
                            let now = Instant::now();
                            let wall = now.duration_since(*at).as_secs_f64() * 1e6;
                            let pct = if *prev > 0 && wall > 0.0 { (v.saturating_sub(*prev) as f64 / wall * 100.0).min(100.0) as f32 } else { 0.0 };
                            (*prev, *at) = (v, now);
                            r.engines.push(pct);
                        }
                        Busy::None => {}
                    }
                    r.dedicated_used = d.vram_used.as_deref().and_then(num).unwrap_or(0);
                    r.shared_used = d.gtt_used.as_deref().and_then(num).unwrap_or(0);
                    r.temperature = d.temp.as_deref().and_then(num).map(|m| m as f32 / 1000.0);
                    r.power_watts = d.power.as_deref().and_then(num).map(|uw| uw as f32 / 1e6);
                    r.fan_rpm = d.fan.as_deref().and_then(num).map(|v| v as u32);
                    r.core_mhz = d.sclk.as_deref().and_then(dpm_mhz);
                    r.mem_mhz = d.mclk.as_deref().and_then(dpm_mhz);
                    r
                })
                .collect()
        }

        /// Per-process device use is not read on Linux yet (it needs a walk of every process's DRM fdinfo).
        pub fn processes(&mut self, _procs: &[(u32, u64)]) -> Vec<Vec<DeviceProc>> {
            vec![Vec::new(); self.devs.len()]
        }
    }
}
