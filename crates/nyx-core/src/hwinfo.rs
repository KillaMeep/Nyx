//! Hardware facts that do not change while Nyx runs: CPU caches, sockets, base speed and
//! virtualization, and the installed memory modules. Read once, off the UI thread.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HwInfo {
    pub base_mhz: Option<u32>,
    pub sockets: Option<u32>,
    /// the logical processors of each physical core, cores in order of their first processor;
    /// empty when the system does not say
    pub cores: Vec<Vec<usize>>,
    /// total bytes of each cache level across the whole package, as Task Manager shows them
    pub l1: Option<u64>,
    pub l2: Option<u64>,
    pub l3: Option<u64>,
    /// virtualization switched on in the firmware
    pub virtualization: Option<bool>,
    /// Nyx is itself running under a hypervisor (a VM, or Windows with Hyper-V/VBS on)
    pub hypervisor: bool,
    /// memory modules
    pub mem_speed_mts: Option<u32>,
    pub mem_slots_used: Option<u32>,
    pub mem_slots_total: Option<u32>,
    pub mem_form: Option<String>,
    pub mem_kind: Option<String>,
    /// memory installed in the machine, of which `total` is usable
    pub mem_installed: Option<u64>,
}

pub fn read() -> HwInfo {
    let mut h = imp::read();
    h.hypervisor = hypervisor();
    h
}

#[cfg(target_arch = "x86_64")]
fn hypervisor() -> bool {
    // CPUID leaf 1, ECX bit 31: "hypervisor present"
    let r = std::arch::x86_64::__cpuid(1);
    r.ecx >> 31 & 1 == 1
}

#[cfg(not(target_arch = "x86_64"))]
fn hypervisor() -> bool {
    false
}

/// SMBIOS memory type and form factor names (DMTF DSP0134, type 17).
fn mem_kind_name(t: u8) -> Option<&'static str> {
    Some(match t {
        0x12 => "DDR",
        0x13 => "DDR2",
        0x18 => "DDR3",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        _ => return None,
    })
}

fn mem_form_name(f: u8) -> Option<&'static str> {
    Some(match f {
        0x09 => "DIMM",
        0x0D => "SODIMM",
        0x0F => "FB-DIMM",
        0x10 => "Die",
        _ => return None,
    })
}

/// Reads memory module facts out of a raw SMBIOS table.
#[allow(dead_code)]
fn parse_smbios(data: &[u8], h: &mut HwInfo) {
    let (mut i, mut slots_total, mut used, mut speed, mut form, mut kind) = (0usize, 0u32, 0u32, 0u32, None, None);
    while i + 4 <= data.len() {
        let (ty, len) = (data[i], data[i + 1] as usize);
        if len < 4 || i + len > data.len() {
            break;
        }
        let s = &data[i..i + len];
        let w = |o: usize| if o + 2 <= len { Some(u16::from_le_bytes([s[o], s[o + 1]])) } else { None };
        match ty {
            16 => slots_total += w(0x0D).unwrap_or(0) as u32,
            17 => {
                let size = w(0x0C).unwrap_or(0);
                if size != 0 && size != 0xFFFF {
                    used += 1;
                    if form.is_none() && len > 0x0E {
                        form = mem_form_name(s[0x0E]);
                    }
                    if kind.is_none() && len > 0x12 {
                        kind = mem_kind_name(s[0x12]);
                    }
                    // the configured speed is what the modules run at; the rated speed is the fallback
                    let v = w(0x20).filter(|&v| v != 0 && v != 0xFFFF).or(w(0x15).filter(|&v| v != 0 && v != 0xFFFF)).unwrap_or(0) as u32;
                    speed = speed.max(v);
                }
            }
            127 => break,
            _ => {}
        }
        // skip the string set, which ends with two zero bytes
        let mut j = i + len;
        while j + 1 < data.len() && !(data[j] == 0 && data[j + 1] == 0) {
            j += 1;
        }
        i = j + 2;
    }
    if used > 0 {
        h.mem_slots_used = Some(used);
    }
    if slots_total > 0 {
        h.mem_slots_total = Some(slots_total);
    }
    if speed > 0 {
        h.mem_speed_mts = Some(speed);
    }
    h.mem_form = form.map(String::from);
    h.mem_kind = kind.map(String::from);
}

#[cfg(windows)]
mod imp {
    use super::HwInfo;
    use std::ffi::c_void;
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformation, GetPhysicallyInstalledSystemMemory, GetSystemFirmwareTable, SYSTEM_LOGICAL_PROCESSOR_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::IsProcessorFeaturePresent;

    #[link(name = "powrprof")]
    unsafe extern "system" {
        fn CallNtPowerInformation(level: i32, inb: *const c_void, inl: u32, outb: *mut c_void, outl: u32) -> i32;
    }

    pub fn read() -> HwInfo {
        let mut h = HwInfo::default();

        // caches and sockets
        let mut len = 0u32;
        unsafe { GetLogicalProcessorInformation(std::ptr::null_mut(), &mut len) };
        let n = len as usize / std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
        if n > 0 {
            let mut buf: Vec<SYSTEM_LOGICAL_PROCESSOR_INFORMATION> = Vec::with_capacity(n);
            if unsafe { GetLogicalProcessorInformation(buf.as_mut_ptr(), &mut len) } != 0 {
                unsafe { buf.set_len(n) };
                let (mut l, mut sockets) = ([0u64; 4], 0u32);
                for e in &buf {
                    match e.Relationship {
                        2 => {
                            let c = unsafe { e.Anonymous.Cache };
                            if (1..=3).contains(&c.Level) {
                                l[c.Level as usize] += c.Size as u64;
                            }
                        }
                        3 => sockets += 1,
                        // RelationProcessorCore: the mask names the core's logical processors
                        0 => {
                            let mask = e.ProcessorMask;
                            h.cores.push((0..usize::BITS as usize).filter(|b| mask >> b & 1 == 1).collect());
                        }
                        _ => {}
                    }
                }
                h.l1 = (l[1] > 0).then_some(l[1]);
                h.l2 = (l[2] > 0).then_some(l[2]);
                h.l3 = (l[3] > 0).then_some(l[3]);
                h.sockets = (sockets > 0).then_some(sockets);
                h.cores.sort();
            }
        }

        // base speed: the highest rated (not boosted) frequency
        #[repr(C)]
        #[derive(Default, Clone, Copy)]
        struct Ppi {
            number: u32,
            max_mhz: u32,
            current_mhz: u32,
            limit: u32,
            max_idle: u32,
            current_idle: u32,
        }
        let logical = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        let mut ppi = vec![Ppi::default(); logical];
        let size = (ppi.len() * std::mem::size_of::<Ppi>()) as u32;
        if unsafe { CallNtPowerInformation(11, std::ptr::null(), 0, ppi.as_mut_ptr().cast(), size) } == 0 {
            h.base_mhz = ppi.iter().map(|p| p.max_mhz).max().filter(|&m| m > 0);
        }

        // PF_VIRT_FIRMWARE_ENABLED
        h.virtualization = Some(unsafe { IsProcessorFeaturePresent(21) } != 0);

        let mut kb = 0u64;
        if unsafe { GetPhysicallyInstalledSystemMemory(&mut kb) } != 0 && kb > 0 {
            h.mem_installed = Some(kb * 1024);
        }

        // memory modules from the SMBIOS table ('RSMB')
        let sig = u32::from_be_bytes(*b"RSMB");
        let need = unsafe { GetSystemFirmwareTable(sig, 0, std::ptr::null_mut(), 0) };
        if need > 8 {
            let mut buf = vec![0u8; need as usize];
            let got = unsafe { GetSystemFirmwareTable(sig, 0, buf.as_mut_ptr().cast(), need) };
            if got > 8 {
                // RawSMBIOSData: 4 bytes of version, a u32 length, then the table
                let tlen = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
                let end = (8 + tlen).min(got as usize);
                super::parse_smbios(&buf[8..end], &mut h);
            }
        }
        h
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::HwInfo;
    use std::collections::HashSet;
    use std::fs;

    fn size(s: &str) -> Option<u64> {
        let s = s.trim();
        let (n, mul) = if let Some(k) = s.strip_suffix('K') { (k, 1024) } else if let Some(m) = s.strip_suffix('M') { (m, 1 << 20) } else { (s, 1) };
        n.parse::<u64>().ok().map(|v| v * mul)
    }

    pub fn read() -> HwInfo {
        let mut h = HwInfo::default();
        // caches: count each physical cache once, by its level and the CPUs that share it
        let mut seen = HashSet::new();
        let mut l = [0u64; 4];
        let mut packages = HashSet::new();
        let mut cores: std::collections::BTreeMap<(String, String), Vec<usize>> = Default::default();
        if let Ok(dir) = fs::read_dir("/sys/devices/system/cpu") {
            for e in dir.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if !name.starts_with("cpu") || !name[3..].chars().all(|c| c.is_ascii_digit()) || name.len() == 3 {
                    continue;
                }
                let base = e.path();
                let pkg = fs::read_to_string(base.join("topology/physical_package_id")).unwrap_or_default();
                if !pkg.is_empty() {
                    packages.insert(pkg.trim().to_string());
                }
                // Linux numbers a core's threads apart (cpu0 and cpu8 on an 8-core part), so group by core id
                if let (Ok(core), Ok(n)) = (fs::read_to_string(base.join("topology/core_id")), name[3..].parse::<usize>()) {
                    cores.entry((pkg.trim().to_string(), core.trim().to_string())).or_default().push(n);
                }
                for k in 0..8 {
                    let c = base.join(format!("cache/index{k}"));
                    let (Ok(level), Ok(sz)) = (fs::read_to_string(c.join("level")), fs::read_to_string(c.join("size"))) else { break };
                    let shared = fs::read_to_string(c.join("shared_cpu_list")).unwrap_or_default();
                    let ty = fs::read_to_string(c.join("type")).unwrap_or_default();
                    let lv: usize = level.trim().parse().unwrap_or(0);
                    if (1..=3).contains(&lv) && seen.insert((lv, ty.trim().to_string(), shared.trim().to_string())) {
                        l[lv] += size(&sz).unwrap_or(0);
                    }
                }
            }
        }
        h.l1 = (l[1] > 0).then_some(l[1]);
        h.l2 = (l[2] > 0).then_some(l[2]);
        h.l3 = (l[3] > 0).then_some(l[3]);
        h.sockets = (!packages.is_empty()).then_some(packages.len() as u32);
        h.cores = cores.into_values().map(|mut v| {
            v.sort();
            v
        }).collect();
        h.cores.sort();
        let freq = fs::read_to_string("/sys/devices/system/cpu/cpu0/cpufreq/base_frequency")
            .or_else(|_| fs::read_to_string("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq"));
        h.base_mhz = freq.ok().and_then(|s| s.trim().parse::<u32>().ok()).map(|khz| khz / 1000);
        if let Ok(info) = fs::read_to_string("/proc/cpuinfo") {
            if let Some(flags) = info.lines().find(|l| l.starts_with("flags")) {
                h.virtualization = Some(flags.split_whitespace().any(|f| f == "vmx" || f == "svm"));
            }
        }
        // DIMM details need root (the DMI table); read them when it is readable
        if let Ok(data) = fs::read("/sys/firmware/dmi/tables/DMI") {
            super::parse_smbios(&data, &mut h);
        }
        h
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    pub fn read() -> super::HwInfo {
        super::HwInfo::default()
    }
}
