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
    /// Percent of the board's power limit. Windows has this for most cards.
    pub power_pct: Option<f32>,
    /// Watts drawn. Windows has no such figure of its own, so there it comes from NVIDIA's or AMD's driver.
    pub power_watts: Option<f32>,
    /// The power limit in watts, when the driver gives it.
    pub power_limit: Option<f32>,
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
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::time::Instant;
    use windows_sys::Wdk::Graphics::Direct3D::*;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, LUID};
    use windows_sys::Win32::System::Com::CoTaskMemAlloc;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryExW, LoadLibraryW, LOAD_LIBRARY_SEARCH_SYSTEM32};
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
        watts: Option<Watts>,
        proc_prev: HashMap<u32, Vec<i64>>,
        proc_at: Instant,
    }

    pub struct Devices {
        pub info: Vec<DeviceInfo>,
        adapters: Vec<Adapter>,
        handles: HashMap<u32, (u64, HANDLE)>,
        /// loaded the first time a card of that make reports its sensors; None inside when that failed
        nvml: Option<Option<Nvml>>,
        adl: Option<Option<Adl>>,
    }

    /// Whose driver to ask for a card's power in watts, and where the card is.
    enum Watts {
        Nvidia(CString),
        /// bus and device number
        Amd(i32, i32),
    }

    /// A driver library, only from System32: Nyx may be running as administrator.
    fn system_library(name: &str) -> Option<HMODULE> {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let lib = unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        (!lib.is_null()).then_some(lib)
    }

    type NvDev = *mut c_void;

    /// The part of NVIDIA's management library (installed with the driver) that gives power in watts.
    struct Nvml {
        by_pci: unsafe extern "C" fn(*const c_char, *mut NvDev) -> i32,
        usage: unsafe extern "C" fn(NvDev, *mut u32) -> i32,
        limit: unsafe extern "C" fn(NvDev, *mut u32) -> i32,
    }

    impl Nvml {
        // each symbol's type comes from the field it is stored in
        #[allow(clippy::missing_transmute_annotations)]
        fn load() -> Option<Nvml> {
            unsafe {
                let lib = system_library("nvml.dll")?;
                let sym = |n: &CStr| GetProcAddress(lib, n.as_ptr().cast());
                let init: unsafe extern "C" fn() -> i32 = std::mem::transmute(sym(c"nvmlInit_v2")?);
                let nvml = Nvml {
                    by_pci: std::mem::transmute(sym(c"nvmlDeviceGetHandleByPciBusId_v2")?),
                    usage: std::mem::transmute(sym(c"nvmlDeviceGetPowerUsage")?),
                    limit: std::mem::transmute(sym(c"nvmlDeviceGetEnforcedPowerLimit")?),
                };
                (init() == 0).then_some(nvml)
            }
        }

        /// Watts drawn, and the power limit in watts when the card has one.
        fn power(&self, pci: &CStr) -> Option<(f32, Option<f32>)> {
            unsafe {
                let mut d: NvDev = std::ptr::null_mut();
                let (mut used, mut limit) = (0, 0);
                if (self.by_pci)(pci.as_ptr(), &mut d) != 0 || (self.usage)(d, &mut used) != 0 {
                    return None;
                }
                let has_limit = (self.limit)(d, &mut limit) == 0 && limit > 0;
                Some((used as f32 / 1000.0, has_limit.then_some(limit as f32 / 1000.0)))
            }
        }
    }

    /// AMD's display library (installed with the driver): AdapterInfo in adl_structures.h.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AdlAdapter {
        size: i32,
        index: i32,
        udid: [u8; 256],
        bus: i32,
        device: i32,
        function: i32,
        vendor: i32,
        name: [u8; 256],
        display: [u8; 256],
        present: i32,
        exist: i32,
        driver_path: [u8; 256],
        driver_path_ext: [u8; 256],
        pnp: [u8; 256],
        os_display: i32,
    }

    /// ADLPMLogDataOutput: (supported, value) for each sensor.
    #[repr(C)]
    struct AdlLog {
        size: i32,
        sensors: [[i32; 2]; 256],
    }

    const PMLOG_ASIC_POWER: usize = 23;
    const PMLOG_BOARD_POWER: usize = 73;

    /// Whole-card power where the card measures it (RX 7000 and later), otherwise the chip's.
    fn adl_log_watts(log: &AdlLog) -> Option<f32> {
        [PMLOG_BOARD_POWER, PMLOG_ASIC_POWER].iter().map(|&s| log.sensors[s]).find(|s| s[0] != 0 && s[1] > 0).map(|s| s[1] as f32)
    }

    struct Adl {
        ctx: *mut c_void,
        log: Option<unsafe extern "C" fn(*mut c_void, i32, *mut AdlLog) -> i32>,
        /// cards from before the sensor log (RX 500 and older): power in 1/256 W
        old_power: Option<unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32) -> i32>,
        /// bus, device and ADL's index of each card
        cards: Vec<(i32, i32, i32)>,
    }

    // the context is only used from the thread that owns Devices
    unsafe impl Send for Adl {}

    unsafe extern "system" fn adl_alloc(size: i32) -> *mut c_void {
        unsafe { CoTaskMemAlloc(size.max(0) as usize) }
    }

    impl Adl {
        // each symbol's type comes from the field or variable it is stored in
        #[allow(clippy::missing_transmute_annotations)]
        fn load() -> Option<Adl> {
            unsafe {
                let lib = system_library("atiadlxx.dll")?;
                let sym = |n: &CStr| GetProcAddress(lib, n.as_ptr().cast());
                type Alloc = unsafe extern "system" fn(i32) -> *mut c_void;
                let create: unsafe extern "C" fn(Alloc, i32, *mut *mut c_void) -> i32 = std::mem::transmute(sym(c"ADL2_Main_Control_Create")?);
                let count: unsafe extern "C" fn(*mut c_void, *mut i32) -> i32 = std::mem::transmute(sym(c"ADL2_Adapter_NumberOfAdapters_Get")?);
                let list: unsafe extern "C" fn(*mut c_void, *mut AdlAdapter, i32) -> i32 = std::mem::transmute(sym(c"ADL2_Adapter_AdapterInfo_Get")?);
                let log = sym(c"ADL2_New_QueryPMLogData_Get").map(|f| std::mem::transmute(f));
                let old_power = sym(c"ADL2_Overdrive6_CurrentPower_Get").map(|f| std::mem::transmute(f));
                let mut ctx = std::ptr::null_mut();
                // 1: only cards that are present
                if create(adl_alloc, 1, &mut ctx) != 0 {
                    return None;
                }
                let mut n = 0;
                if count(ctx, &mut n) != 0 || n <= 0 {
                    return None;
                }
                let mut infos: Vec<AdlAdapter> = vec![std::mem::zeroed(); n as usize];
                let bytes = std::mem::size_of_val(&infos[..]) as i32;
                if list(ctx, infos.as_mut_ptr(), bytes) != 0 {
                    return None;
                }
                let cards = infos.iter().map(|i| (i.bus, i.device, i.index)).collect();
                Some(Adl { ctx, log, old_power, cards })
            }
        }

        /// Watts drawn by the card at a PCI address.
        fn power(&self, bus: i32, device: i32) -> Option<f32> {
            let index = self.cards.iter().find(|c| (c.0, c.1) == (bus, device))?.2;
            unsafe {
                if let Some(read) = self.log {
                    let mut out: AdlLog = std::mem::zeroed();
                    out.size = std::mem::size_of::<AdlLog>() as i32;
                    if read(self.ctx, index, &mut out) == 0 {
                        if let Some(w) = adl_log_watts(&out) {
                            return Some(w);
                        }
                    }
                }
                let mut v = 0;
                // 0: the total
                (self.old_power?(self.ctx, index, 0, &mut v) == 0 && v > 0).then_some(v as f32 / 256.0)
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn adl_structures_match_the_header() {
            assert_eq!(std::mem::size_of::<AdlAdapter>(), 1572);
            assert_eq!(std::mem::offset_of!(AdlAdapter, bus), 264);
            assert_eq!(std::mem::size_of::<AdlLog>(), 2052);
        }

        #[test]
        fn board_power_wins_over_chip_power() {
            let mut log = AdlLog { size: 0, sensors: [[0; 2]; 256] };
            assert_eq!(adl_log_watts(&log), None);
            log.sensors[PMLOG_ASIC_POWER] = [1, 180];
            log.sensors[PMLOG_BOARD_POWER] = [0, 999];
            assert_eq!(adl_log_watts(&log), Some(180.0));
            log.sensors[PMLOG_BOARD_POWER] = [1, 230];
            assert_eq!(adl_log_watts(&log), Some(230.0));
        }

        /// With or without an AMD card or driver, asking must be harmless.
        #[test]
        fn adl_loads_or_says_no() {
            match Adl::load() {
                Some(a) => {
                    println!("ADL cards: {:?}", a.cards);
                    for &(b, d, _) in &a.cards {
                        println!("{b}:{d} {:?} W", a.power(b, d));
                    }
                    assert_eq!(a.power(-5, -5), None);
                }
                None => println!("no ADL"),
            }
        }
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
                let watts = if location.is_empty() {
                    None
                } else if lower.contains("nvidia") {
                    CString::new(format!("0000:{:02x}:{:02x}.0", addr.BusNumber, addr.DeviceNumber)).ok().map(Watts::Nvidia)
                } else if kind == DeviceKind::Discrete && (lower.contains("amd") || lower.contains("radeon")) {
                    // an integrated one would give the power of the whole processor
                    Some(Watts::Amd(addr.BusNumber as i32, addr.DeviceNumber as i32))
                } else {
                    None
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
                    watts,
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
            Self { info, adapters, handles: HashMap::new(), nvml: None, adl: None }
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
                // a laptop's card that is switched off reports nothing; asking its driver would wake it
                match &a.watts {
                    Some(Watts::Nvidia(pci)) if r.power_pct.is_some() => {
                        if let Some((w, limit)) = self.nvml.get_or_insert_with(Nvml::load).as_ref().and_then(|n| n.power(pci)) {
                            r.power_watts = Some(w);
                            r.power_limit = limit;
                            r.power_pct = limit.map(|l| w / l * 100.0).or(r.power_pct);
                        }
                    }
                    Some(Watts::Amd(bus, device)) if r.power_pct.is_some() || r.temperature.is_some() => {
                        r.power_watts = self.adl.get_or_insert_with(Adl::load).as_ref().and_then(|l| l.power(*bus, *device));
                    }
                    _ => {}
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
#[path = "gpu_linux.rs"]
mod imp;
