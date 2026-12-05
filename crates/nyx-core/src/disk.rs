//! Physical disks: throughput, active time and response time, plus the volumes on each disk.
//! Windows asks each disk for its counters directly (IOCTL_DISK_PERFORMANCE); Linux reads /proc/diskstats.

#[derive(Clone, Debug, Default)]
pub struct Volume {
    /// "C:" on Windows, the mount point on Linux.
    pub mount: String,
    pub label: String,
    pub fs: String,
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Debug, Default)]
pub struct DiskInfo {
    pub index: u32,
    pub model: String,
    /// "NVMe SSD", "SSD", "HDD", "USB" …
    pub kind: String,
    pub size: u64,
    pub volumes: Vec<Volume>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DiskReading {
    pub read_bps: f64,
    pub write_bps: f64,
    /// Percent of time the disk was busy.
    pub active: f32,
    /// Average time per completed request, in milliseconds.
    pub response_ms: f32,
}

pub use imp::{Disks, health};

/// What a disk reports about its own condition. Every field is optional: drives and drivers differ
/// in what they answer, and some answers need administrator rights.
#[derive(Clone, Debug, Default)]
pub struct Health {
    /// The drive's own verdict: "Healthy", "Warning" or "Unhealthy".
    pub status: Option<&'static str>,
    pub temp_c: Option<f32>,
    /// Share of rated write endurance used (NVMe), 0 to 255.
    pub wear_pct: Option<u8>,
    /// Spare blocks left (NVMe), percent.
    pub spare_pct: Option<u8>,
    pub power_on_hours: Option<u64>,
    /// Bytes written over the drive's life (NVMe).
    pub written: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::*;

    struct Prev {
        perf: DISK_PERFORMANCE,
        at: Instant,
    }

    struct Disk {
        handle: HANDLE,
        prev: Option<Prev>,
    }

    pub struct Disks {
        pub info: Vec<DiskInfo>,
        disks: Vec<Disk>,
        volumes_at: Instant,
    }

    fn wz(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open(path: &str) -> HANDLE {
        let p = wz(path);
        unsafe { CreateFileW(p.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) }
    }

    fn ioctl<I, O>(h: HANDLE, code: u32, input: Option<&I>, out: &mut O) -> bool {
        let mut ret = 0u32;
        let (ip, il) = match input {
            Some(i) => ((i as *const I).cast(), std::mem::size_of::<I>() as u32),
            None => (std::ptr::null(), 0),
        };
        unsafe { DeviceIoControl(h, code, ip, il, (out as *mut O).cast(), std::mem::size_of::<O>() as u32, &mut ret, std::ptr::null_mut()) != 0 }
    }

    fn ascii_at(buf: &[u8], off: u32) -> String {
        if off == 0 || off as usize >= buf.len() {
            return String::new();
        }
        let s = &buf[off as usize..];
        let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
        String::from_utf8_lossy(&s[..end]).trim().to_string()
    }

    /// Asks disk `index` about its health with an unprivileged handle. Fields it will not answer stay None.
    pub fn health(index: u32) -> Health {
        let h = open(&format!(r"\\.\PhysicalDrive{index}"));
        if h == INVALID_HANDLE_VALUE {
            return Health::default();
        }
        let mut out = Health::default();
        // the drive's own health verdict (Windows 10 and later)
        let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceManagementStatus, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
        let mut buf = [0u8; 512];
        if ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, Some(&q), &mut buf) {
            let s = unsafe { &*(buf.as_ptr() as *const STORAGE_DEVICE_MANAGEMENT_STATUS) };
            out.status = match s.Health {
                3 => Some("Healthy"),
                2 => Some("Warning"),
                1 => Some("Unhealthy"),
                _ => None,
            };
        }
        // temperature
        let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceTemperatureProperty, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
        let mut buf = [0u8; 512];
        if ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, Some(&q), &mut buf) {
            let d = unsafe { &*(buf.as_ptr() as *const STORAGE_TEMPERATURE_DATA_DESCRIPTOR) };
            if d.InfoCount > 0 {
                let t = d.TemperatureInfo[0].Temperature;
                if t > -50 && t < 150 && t != 0 {
                    out.temp_c = Some(t as f32);
                }
            }
        }
        // NVMe: the SMART / health information log page
        #[repr(C)]
        struct Req {
            q: STORAGE_PROPERTY_QUERY_HDR,
            p: STORAGE_PROTOCOL_SPECIFIC_DATA,
            log: [u8; 512],
        }
        #[repr(C)]
        struct STORAGE_PROPERTY_QUERY_HDR {
            id: i32,
            ty: i32,
        }
        let mut r: Req = unsafe { std::mem::zeroed() };
        r.q.id = StorageDeviceProtocolSpecificProperty;
        r.q.ty = PropertyStandardQuery;
        r.p.ProtocolType = ProtocolTypeNvme;
        r.p.DataType = 2; // NVMeDataTypeLogPage
        r.p.ProtocolDataRequestValue = 2; // health information log
        r.p.ProtocolDataOffset = std::mem::size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>() as u32;
        r.p.ProtocolDataLength = 512;
        let mut ret = 0u32;
        let ok = unsafe {
            DeviceIoControl(h, IOCTL_STORAGE_QUERY_PROPERTY, (&r as *const Req).cast(), std::mem::size_of::<Req>() as u32, (&mut r as *mut Req).cast(), std::mem::size_of::<Req>() as u32, &mut ret, std::ptr::null_mut()) != 0
        };
        if ok {
            // the answer starts with a STORAGE_PROTOCOL_DATA_DESCRIPTOR (version, size), then the same data block
            let base = 8 + r.p.ProtocolDataOffset as usize;
            let raw = unsafe { std::slice::from_raw_parts((&r as *const Req).cast::<u8>(), std::mem::size_of::<Req>()) };
            if raw.len() >= base + 512 {
                let l = &raw[base..base + 512];
                let u128_at = |o: usize| u128::from_le_bytes(l[o..o + 16].try_into().unwrap());
                let kelvin = u16::from_le_bytes([l[1], l[2]]);
                if kelvin > 200 && out.temp_c.is_none() {
                    out.temp_c = Some(kelvin as f32 - 273.15);
                }
                out.spare_pct = Some(l[3]);
                out.wear_pct = Some(l[5]);
                // data units are 1000 blocks of 512 bytes
                out.written = Some((u128_at(48) * 512_000).min(u64::MAX as u128) as u64);
                out.power_on_hours = Some(u128_at(128).min(u64::MAX as u128) as u64);
                out.unsafe_shutdowns = Some(u128_at(144).min(u64::MAX as u128) as u64);
                if out.status.is_none() {
                    out.status = Some(if l[0] != 0 { "Warning" } else { "Healthy" });
                }
            }
        }
        unsafe { CloseHandle(h) };
        out
    }

    fn describe(h: HANDLE) -> (String, String) {
        let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
        let mut buf = [0u8; 1024];
        let mut model = String::new();
        let mut bus = 0;
        if ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, Some(&q), &mut buf) {
            let d = unsafe { &*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
            let vendor = ascii_at(&buf, d.VendorIdOffset);
            let product = ascii_at(&buf, d.ProductIdOffset);
            model = if vendor.is_empty() || product.starts_with(&vendor) { product } else { format!("{vendor} {product}") };
            bus = d.BusType;
        }
        let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceSeekPenaltyProperty, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
        let mut seek: DEVICE_SEEK_PENALTY_DESCRIPTOR = unsafe { std::mem::zeroed() };
        let spins = ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, Some(&q), &mut seek).then_some(seek.IncursSeekPenalty);
        let kind = match (bus, spins) {
            (b, _) if b == BusTypeNvme => "NVMe SSD",
            (b, _) if b == BusTypeUsb => "USB",
            (_, Some(true)) => "HDD",
            (_, Some(false)) => "SSD",
            _ => "Disk",
        };
        (model, kind.to_string())
    }

    fn volumes() -> Vec<(u32, Volume)> {
        let mut buf = [0u16; 512];
        let n = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
        let mut out = Vec::new();
        for root in buf[..n.min(buf.len())].split(|&c| c == 0).filter(|s| !s.is_empty()) {
            let root_s = String::from_utf16_lossy(root);
            let rz = wz(&root_s);
            if unsafe { GetDriveTypeW(rz.as_ptr()) } != 3 {
                continue; // fixed drives only
            }
            let letter = root_s.trim_end_matches('\\').to_string();
            let h = open(&format!("\\\\.\\{letter}"));
            if h == INVALID_HANDLE_VALUE {
                continue;
            }
            let mut ext = [0u8; 256];
            let ok = ioctl(h, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, None::<&()>, &mut ext);
            unsafe { CloseHandle(h) };
            if !ok {
                continue;
            }
            let e = unsafe { &*(ext.as_ptr() as *const VOLUME_DISK_EXTENTS) };
            if e.NumberOfDiskExtents == 0 {
                continue;
            }
            let disk = e.Extents[0].DiskNumber;
            let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
            unsafe { GetDiskFreeSpaceExW(rz.as_ptr(), &mut avail, &mut total, &mut free) };
            let mut label = [0u16; 261];
            let mut fs = [0u16; 64];
            unsafe {
                GetVolumeInformationW(rz.as_ptr(), label.as_mut_ptr(), label.len() as u32, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), fs.as_mut_ptr(), fs.len() as u32)
            };
            let s = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]);
            out.push((disk, Volume { mount: letter, label: s(&label), fs: s(&fs), total, free }));
        }
        out
    }

    impl Disks {
        pub fn new() -> Self {
            let mut info = Vec::new();
            let mut disks = Vec::new();
            for i in 0..32u32 {
                let h = open(&format!("\\\\.\\PhysicalDrive{i}"));
                if h == INVALID_HANDLE_VALUE {
                    continue;
                }
                let mut perf: DISK_PERFORMANCE = unsafe { std::mem::zeroed() };
                if !ioctl(h, IOCTL_DISK_PERFORMANCE, None::<&()>, &mut perf) {
                    unsafe { CloseHandle(h) };
                    continue;
                }
                let (model, kind) = describe(h);
                let mut geo: DISK_GEOMETRY_EX = unsafe { std::mem::zeroed() };
                let size = if ioctl(h, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, None::<&()>, &mut geo) { geo.DiskSize.max(0) as u64 } else { 0 };
                info.push(DiskInfo { index: i, model, kind, size, volumes: Vec::new() });
                disks.push(Disk { handle: h, prev: Some(Prev { perf, at: Instant::now() }) });
            }
            let mut s = Self { info, disks, volumes_at: Instant::now() };
            s.refresh_volumes();
            s
        }

        fn refresh_volumes(&mut self) {
            let vols = volumes();
            for d in &mut self.info {
                d.volumes = vols.iter().filter(|(n, _)| *n == d.index).map(|(_, v)| v.clone()).collect();
            }
            self.volumes_at = Instant::now();
        }

        /// Free space changes slowly; volumes are re-read every ten seconds.
        pub fn maybe_refresh_volumes(&mut self) -> bool {
            if self.volumes_at.elapsed().as_secs() >= 10 {
                self.refresh_volumes();
                true
            } else {
                false
            }
        }

        pub fn read(&mut self) -> Vec<DiskReading> {
            self.disks
                .iter_mut()
                .map(|d| {
                    let mut p: DISK_PERFORMANCE = unsafe { std::mem::zeroed() };
                    if !ioctl(d.handle, IOCTL_DISK_PERFORMANCE, None::<&()>, &mut p) {
                        return DiskReading::default();
                    }
                    let now = Instant::now();
                    let r = match &d.prev {
                        Some(prev) => {
                            let wall = now.duration_since(prev.at).as_secs_f64().max(1e-3);
                            let q = (p.QueryTime - prev.perf.QueryTime).max(1) as f64;
                            let idle = (p.IdleTime - prev.perf.IdleTime).max(0) as f64;
                            let ops = (p.ReadCount.wrapping_sub(prev.perf.ReadCount) as u64 + p.WriteCount.wrapping_sub(prev.perf.WriteCount) as u64) as f64;
                            let busy_time = ((p.ReadTime - prev.perf.ReadTime) + (p.WriteTime - prev.perf.WriteTime)).max(0) as f64;
                            DiskReading {
                                read_bps: (p.BytesRead - prev.perf.BytesRead).max(0) as f64 / wall,
                                write_bps: (p.BytesWritten - prev.perf.BytesWritten).max(0) as f64 / wall,
                                active: ((1.0 - idle / q) * 100.0).clamp(0.0, 100.0) as f32,
                                response_ms: if ops > 0.0 { (busy_time / ops / 10_000.0) as f32 } else { 0.0 },
                            }
                        }
                        None => DiskReading::default(),
                    };
                    d.prev = Some(Prev { perf: p, at: now });
                    r
                })
                .collect()
        }
    }

    impl Drop for Disks {
        fn drop(&mut self) {
            for d in &self.disks {
                unsafe { CloseHandle(d.handle) };
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn health(_index: u32) -> super::Health {
        super::Health::default()
    }

    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use std::time::Instant;

    #[derive(Clone, Copy, Default)]
    struct Raw {
        read_sectors: u64,
        write_sectors: u64,
        ios: u64,
        io_ms: u64,
        busy_ms: u64,
    }

    pub struct Disks {
        pub info: Vec<DiskInfo>,
        names: Vec<String>,
        prev: Vec<Option<Raw>>,
        at: Instant,
        volumes_at: Instant,
    }

    fn stats() -> HashMap<String, Raw> {
        let mut m = HashMap::new();
        for line in fs::read_to_string("/proc/diskstats").unwrap_or_default().lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 14 {
                continue;
            }
            let n = |i: usize| f[i].parse::<u64>().unwrap_or(0);
            m.insert(f[2].to_string(), Raw { read_sectors: n(5), write_sectors: n(9), ios: n(3) + n(7), io_ms: n(6) + n(10), busy_ms: n(12) });
        }
        m
    }

    fn volumes() -> Vec<(String, Volume)> {
        let mut out = Vec::new();
        for line in fs::read_to_string("/proc/mounts").unwrap_or_default().lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 3 || !f[0].starts_with("/dev/") {
                continue;
            }
            let dev = fs::canonicalize(f[0]).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
            // the partition's parent directory in sysfs is its disk
            let disk = fs::canonicalize(format!("/sys/class/block/{dev}"))
                .ok()
                .and_then(|p| {
                    if p.join("partition").exists() { p.parent().and_then(|q| q.file_name()).map(|n| n.to_string_lossy().into_owned()) } else { Some(dev.clone()) }
                })
                .unwrap_or_default();
            let mount = f[1].replace("\\040", " ");
            let c = std::ffi::CString::new(mount.clone()).unwrap_or_default();
            let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
            let (total, free) = if unsafe { libc::statvfs(c.as_ptr(), &mut s) } == 0 {
                (s.f_blocks as u64 * s.f_frsize as u64, s.f_bavail as u64 * s.f_frsize as u64)
            } else {
                (0, 0)
            };
            if out.iter().any(|(_, v): &(String, Volume)| v.mount == mount) {
                continue;
            }
            out.push((disk, Volume { mount, label: dev, fs: f[2].to_string(), total, free }));
        }
        out
    }

    impl Disks {
        pub fn new() -> Self {
            let mut names: Vec<String> = fs::read_dir("/sys/block")
                .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                .unwrap_or_default();
            names.retain(|n| !n.starts_with("loop") && !n.starts_with("ram") && !n.starts_with("zram") && !n.starts_with("dm-") && std::path::Path::new(&format!("/sys/block/{n}/device")).exists());
            names.sort();
            let info = names
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    let base = format!("/sys/block/{n}");
                    let rd = |p: &str| fs::read_to_string(format!("{base}/{p}")).map(|s| s.trim().to_string()).unwrap_or_default();
                    let rot = rd("queue/rotational") == "1";
                    let removable = rd("removable") == "1";
                    let kind = if n.starts_with("nvme") { "NVMe SSD" } else if removable { "USB" } else if rot { "HDD" } else { "SSD" };
                    let model = rd("device/model");
                    DiskInfo {
                        index: i as u32,
                        model: if model.is_empty() { n.clone() } else { model },
                        kind: kind.into(),
                        size: rd("size").parse::<u64>().unwrap_or(0) * 512,
                        volumes: Vec::new(),
                    }
                })
                .collect();
            let mut s = Self { info, prev: vec![None; names.len()], names, at: Instant::now(), volumes_at: Instant::now() };
            s.refresh_volumes();
            s.read();
            s
        }

        fn refresh_volumes(&mut self) {
            let vols = volumes();
            for (d, n) in self.info.iter_mut().zip(&self.names) {
                d.volumes = vols.iter().filter(|(dn, _)| dn == n).map(|(_, v)| v.clone()).collect();
            }
            self.volumes_at = Instant::now();
        }

        pub fn maybe_refresh_volumes(&mut self) -> bool {
            if self.volumes_at.elapsed().as_secs() >= 10 {
                self.refresh_volumes();
                true
            } else {
                false
            }
        }

        pub fn read(&mut self) -> Vec<DiskReading> {
            let now = Instant::now();
            let wall = now.duration_since(self.at).as_secs_f64().max(1e-3);
            self.at = now;
            let st = stats();
            self.names
                .iter()
                .zip(self.prev.iter_mut())
                .map(|(n, prev)| {
                    let cur = st.get(n).copied().unwrap_or_default();
                    let r = match prev {
                        Some(p) => {
                            let ops = cur.ios.saturating_sub(p.ios) as f64;
                            DiskReading {
                                read_bps: cur.read_sectors.saturating_sub(p.read_sectors) as f64 * 512.0 / wall,
                                write_bps: cur.write_sectors.saturating_sub(p.write_sectors) as f64 * 512.0 / wall,
                                active: (cur.busy_ms.saturating_sub(p.busy_ms) as f64 / (wall * 1000.0) * 100.0).min(100.0) as f32,
                                response_ms: if ops > 0.0 { (cur.io_ms.saturating_sub(p.io_ms) as f64 / ops) as f32 } else { 0.0 },
                            }
                        }
                        None => DiskReading::default(),
                    };
                    *prev = Some(cur);
                    r
                })
                .collect()
        }
    }
}
