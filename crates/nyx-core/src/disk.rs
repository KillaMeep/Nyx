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
    /// Tells this disk from another that later gets the same number.
    pub id: String,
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

pub use imp::health;

/// The connected disks and their counters. The counters come at once, but a disk that is struggling
/// can take seconds to answer anything else, so the list and the volumes are read on a thread of
/// their own and picked up with `poll`.
pub struct Disks {
    pub info: Vec<DiskInfo>,
    reader: imp::Reader,
    lists: std::sync::mpsc::Receiver<Vec<DiskInfo>>,
}

impl Disks {
    pub fn new() -> Self {
        let (tx, lists) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut l = imp::Lister::new();
            // the disks first, their volumes when they answer
            let mut send = tx.send(l.info.clone());
            while send.is_ok() {
                if l.maybe_refresh_volumes() {
                    send = tx.send(l.info.clone());
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
                if l.maybe_relist() {
                    send = tx.send(l.info.clone());
                }
            }
        });
        Self { info: Vec::new(), reader: imp::Reader::new(), lists }
    }

    /// Takes the latest list; true when there was a new one.
    pub fn poll(&mut self) -> bool {
        let Some(info) = self.lists.try_iter().last() else { return false };
        self.reader.set(&info);
        self.info = info;
        true
    }

    pub fn read(&mut self) -> Vec<DiskReading> {
        self.reader.read()
    }
}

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
    use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::*;

    struct Prev {
        perf: DISK_PERFORMANCE,
        at: Instant,
    }

    /// No handle is kept between readings: an open one would stop Windows from ejecting the disk.
    struct Disk {
        id: String,
        path: String,
        prev: Option<Prev>,
    }

    pub struct Reader {
        disks: Vec<Disk>,
    }

    pub struct Lister {
        pub info: Vec<DiskInfo>,
        /// for each disk, whether its media can be taken out
        removable: Vec<bool>,
        listed_at: Instant,
        changed_at: Instant,
        volumes_at: Instant,
        /// the drive letters in use when the volumes were last read
        letters: u32,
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

    /// The model, the kind, and whether the media can be taken out (thumb drives and card readers).
    fn describe(h: HANDLE) -> (String, String, bool) {
        let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
        let mut buf = [0u8; 1024];
        let mut model = String::new();
        let mut bus = 0;
        let mut removable = false;
        if ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, Some(&q), &mut buf) {
            let d = unsafe { &*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
            let vendor = ascii_at(&buf, d.VendorIdOffset);
            let product = ascii_at(&buf, d.ProductIdOffset);
            model = if vendor.is_empty() || product.starts_with(&vendor) { product } else { format!("{vendor} {product}") };
            bus = d.BusType;
            removable = d.RemovableMedia;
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
        (model, kind.to_string(), removable)
    }

    /// The device behind a disk number, such as "\Device\Harddisk4\DR7". The last number is new
    /// each time a disk is connected.
    fn device(i: u32) -> Option<String> {
        let name = wz(&format!("PhysicalDrive{i}"));
        let mut buf = [0u16; 260];
        let n = unsafe { QueryDosDeviceW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        (n > 0).then(|| String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(n)]))
    }

    fn path_of(i: u32) -> String {
        format!("\\\\.\\PhysicalDrive{i}")
    }

    /// None for a disk that gives no counters, and for a card reader without a card.
    fn probe(i: u32, device: &str) -> Option<(DiskInfo, bool)> {
        let h = open(&path_of(i));
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut perf: DISK_PERFORMANCE = unsafe { std::mem::zeroed() };
        let counts = ioctl(h, IOCTL_DISK_PERFORMANCE, None::<&()>, &mut perf);
        let (model, kind, removable) = describe(h);
        let mut geo: DISK_GEOMETRY_EX = unsafe { std::mem::zeroed() };
        let size = if ioctl(h, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, None::<&()>, &mut geo) { geo.DiskSize.max(0) as u64 } else { 0 };
        unsafe { CloseHandle(h) };
        if !counts || (removable && size == 0) {
            return None;
        }
        // another card in the same reader is another disk
        let id = if removable { format!("{device} {size}") } else { device.to_string() };
        Some((DiskInfo { index: i, id, model, kind, size, volumes: Vec::new() }, removable))
    }

    fn volumes() -> Vec<(u32, Volume)> {
        let mut buf = [0u16; 512];
        let n = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
        let mut out = Vec::new();
        for root in buf[..n.min(buf.len())].split(|&c| c == 0).filter(|s| !s.is_empty()) {
            let root_s = String::from_utf16_lossy(root);
            let rz = wz(&root_s);
            // 2 is removable, 3 fixed; not network drives or discs
            if !matches!(unsafe { GetDriveTypeW(rz.as_ptr()) }, 2 | 3) {
                continue;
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

    impl Lister {
        pub fn new() -> Self {
            let now = Instant::now();
            let mut s = Self { info: Vec::new(), removable: Vec::new(), listed_at: now, changed_at: now, volumes_at: now, letters: 0 };
            s.relist();
            s
        }

        /// Looks for connected and disconnected disks every two seconds; true when the list changed.
        pub fn maybe_relist(&mut self) -> bool {
            if self.listed_at.elapsed().as_secs() < 2 || !self.relist() {
                return false;
            }
            self.changed_at = Instant::now();
            true
        }

        fn relist(&mut self) -> bool {
            self.listed_at = Instant::now();
            let before: Vec<String> = self.info.iter().map(|d| d.id.clone()).collect();
            let mut old: Vec<(DiskInfo, bool)> = self.info.drain(..).zip(self.removable.drain(..)).collect();
            for i in 0..64u32 {
                let Some(device) = device(i) else { continue };
                let known = old.iter().position(|(o, _)| o.index == i).map(|p| old.swap_remove(p));
                let found = match known {
                    Some((o, false)) if o.id == device => Some((o, false)),
                    known => match (probe(i, &device), known) {
                        (Some((n, r)), Some((o, _))) if n.id == o.id => Some((o, r)),
                        (n, _) => n,
                    },
                };
                if let Some((o, r)) = found {
                    self.info.push(o);
                    self.removable.push(r);
                }
            }
            !self.info.iter().map(|d| &d.id).eq(&before)
        }

        fn refresh_volumes(&mut self) {
            self.letters = unsafe { GetLogicalDrives() };
            // a drive with nothing in it is an error to skip, not a message box
            let mut mode = 0;
            unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, &mut mode) };
            let vols = volumes();
            unsafe { SetThreadErrorMode(mode, std::ptr::null_mut()) };
            for d in &mut self.info {
                d.volumes = vols.iter().filter(|(n, _)| *n == d.index).map(|(_, v)| v.clone()).collect();
            }
            self.volumes_at = Instant::now();
        }

        /// Free space changes slowly, so volumes are re-read every ten seconds, and at once when a
        /// drive letter comes or goes. A new disk's volumes can appear a little after the disk.
        pub fn maybe_refresh_volumes(&mut self) -> bool {
            let settling = self.changed_at.elapsed().as_secs() < 10;
            if settling || self.volumes_at.elapsed().as_secs() >= 10 || unsafe { GetLogicalDrives() } != self.letters {
                self.refresh_volumes();
                true
            } else {
                false
            }
        }
    }

    impl Reader {
        pub fn new() -> Self {
            Self { disks: Vec::new() }
        }

        /// The disks to read from now on; one that stays keeps its last counters.
        pub fn set(&mut self, info: &[DiskInfo]) {
            let mut old = std::mem::take(&mut self.disks);
            for i in info {
                let prev = old.iter().position(|o| o.id == i.id).and_then(|p| old.swap_remove(p).prev);
                self.disks.push(Disk { id: i.id.clone(), path: path_of(i.index), prev });
            }
        }

        pub fn read(&mut self) -> Vec<DiskReading> {
            self.disks
                .iter_mut()
                .map(|d| {
                    let mut p: DISK_PERFORMANCE = unsafe { std::mem::zeroed() };
                    let h = open(&d.path);
                    if h == INVALID_HANDLE_VALUE {
                        return DiskReading::default();
                    }
                    let ok = ioctl(h, IOCTL_DISK_PERFORMANCE, None::<&()>, &mut p);
                    unsafe { CloseHandle(h) };
                    if !ok {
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

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A disk that was connected after the list was made is picked up and one that is gone is
        /// dropped.
        #[test]
        fn relist_follows_changes() {
            let mut l = Lister::new();
            if l.info.is_empty() {
                return;
            }
            assert!(!l.relist());
            let ids: Vec<String> = l.info.iter().map(|i| i.id.clone()).collect();
            let gone = l.info.remove(0);
            l.removable.remove(0);
            assert!(l.relist());
            assert_eq!(l.info[0].id, gone.id);
            l.info[0].id = "another disk".into();
            l.info.push(DiskInfo { index: 999, id: "unplugged".into(), ..Default::default() });
            l.removable.push(false);
            assert!(l.relist());
            assert!(l.info.iter().map(|i| &i.id).eq(&ids));
        }

        #[test]
        fn a_disk_that_stays_keeps_its_counters() {
            let l = Lister::new();
            let mut r = Reader::new();
            r.set(&l.info);
            assert_eq!(r.read().len(), l.info.len());
            let had: Vec<bool> = r.disks.iter().map(|d| d.prev.is_some()).collect();
            let mut more = l.info.clone();
            more.insert(0, DiskInfo { index: 999, id: "new".into(), ..Default::default() });
            r.set(&more);
            assert!(r.disks[0].prev.is_none());
            assert!(r.disks[1..].iter().map(|d| d.prev.is_some()).eq(had));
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

    pub struct Reader {
        /// each disk's id, its name in /proc/diskstats and its last counters
        disks: Vec<(String, String, Option<Raw>)>,
        at: Instant,
    }

    pub struct Lister {
        pub info: Vec<DiskInfo>,
        names: Vec<String>,
        listed_at: Instant,
        changed_at: Instant,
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

    impl Lister {
        pub fn new() -> Self {
            let now = Instant::now();
            let mut s = Self { info: Vec::new(), names: Vec::new(), listed_at: now, changed_at: now, volumes_at: now };
            s.relist();
            s
        }

        /// Looks for connected and disconnected disks every two seconds; true when the list changed.
        pub fn maybe_relist(&mut self) -> bool {
            if self.listed_at.elapsed().as_secs() < 2 || !self.relist() {
                return false;
            }
            self.changed_at = Instant::now();
            true
        }

        fn relist(&mut self) -> bool {
            self.listed_at = Instant::now();
            let mut names: Vec<String> = fs::read_dir("/sys/block")
                .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                .unwrap_or_default();
            names.retain(|n| !n.starts_with("loop") && !n.starts_with("ram") && !n.starts_with("zram") && !n.starts_with("dm-") && std::path::Path::new(&format!("/sys/block/{n}/device")).exists());
            names.sort();
            let before: Vec<String> = self.info.iter().map(|d| d.id.clone()).collect();
            let old_info = std::mem::take(&mut self.info);
            self.names.clear();
            for n in names {
                let base = format!("/sys/block/{n}");
                let rd = |p: &str| fs::read_to_string(format!("{base}/{p}")).map(|s| s.trim().to_string()).unwrap_or_default();
                let size = rd("size").parse::<u64>().unwrap_or(0) * 512;
                let removable = rd("removable") == "1";
                if removable && size == 0 {
                    continue; // a card reader without a card
                }
                // diskseq is new each time a disk is connected (Linux 5.15 and later)
                let id = format!("{n} {} {size}", rd("diskseq"));
                let index = self.info.len() as u32;
                if let Some(k) = before.iter().position(|b| *b == id) {
                    self.info.push(DiskInfo { index, ..old_info[k].clone() });
                } else {
                    let rot = rd("queue/rotational") == "1";
                    let usb = removable || fs::canonicalize(&base).is_ok_and(|p| p.to_string_lossy().contains("/usb"));
                    let kind = if n.starts_with("nvme") { "NVMe SSD" } else if usb { "USB" } else if rot { "HDD" } else { "SSD" };
                    let model = rd("device/model");
                    self.info.push(DiskInfo { index, id, model: if model.is_empty() { n.clone() } else { model }, kind: kind.into(), size, volumes: Vec::new() });
                }
                self.names.push(n);
            }
            !self.info.iter().map(|d| &d.id).eq(&before)
        }

        fn refresh_volumes(&mut self) {
            let vols = volumes();
            for (d, n) in self.info.iter_mut().zip(&self.names) {
                d.volumes = vols.iter().filter(|(dn, _)| dn == n).map(|(_, v)| v.clone()).collect();
            }
            self.volumes_at = Instant::now();
        }

        pub fn maybe_refresh_volumes(&mut self) -> bool {
            // a new disk is usually mounted a little after it appears
            if self.changed_at.elapsed().as_secs() < 10 || self.volumes_at.elapsed().as_secs() >= 10 {
                self.refresh_volumes();
                true
            } else {
                false
            }
        }
    }

    impl Reader {
        pub fn new() -> Self {
            Self { disks: Vec::new(), at: Instant::now() }
        }

        /// The disks to read from now on; one that stays keeps its last counters.
        pub fn set(&mut self, info: &[DiskInfo]) {
            let mut old = std::mem::take(&mut self.disks);
            for i in info {
                let prev = old.iter().position(|o| o.0 == i.id).and_then(|p| old.swap_remove(p).2);
                // the id starts with the name
                let name = i.id.split(' ').next().unwrap_or_default().to_string();
                self.disks.push((i.id.clone(), name, prev));
            }
        }

        pub fn read(&mut self) -> Vec<DiskReading> {
            let now = Instant::now();
            let wall = now.duration_since(self.at).as_secs_f64().max(1e-3);
            self.at = now;
            let st = stats();
            self.disks
                .iter_mut()
                .map(|(_, n, prev)| {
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
