//! CPU temperature and fan speeds.
//!
//! Windows has no way for programs to read the processor's temperature: it sits in registers only
//! a kernel driver can reach. Nyx uses PawnIO, the small signed open-source driver that
//! LibreHardwareMonitor and FanControl use, with its official modules (AMDFamily17, IntelMSR,
//! LpcIO; LGPL-2.1, shipped unchanged inside Nyx). Talking to it needs administrator rights.
//! When it is missing, `install_pawnio` downloads the official installer (pinned by hash) and runs
//! it silently; Nyx does that when its "run as administrator" task is set up.
//!
//! Linux: the kernel's hwmon drivers (k10temp, zenpower, coretemp, and the board's fan chip)
//! need no driver from Nyx.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    /// the processor's temperature in °C (AMD's Tctl/Tdie, Intel's package)
    pub cpu: Option<f32>,
    /// each chiplet's temperature (AMD CCDs), °C
    pub ccds: Vec<f32>,
    /// fan name and speed in RPM, fans that are spinning or connected
    pub fans: Vec<(String, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// Windows: the PawnIO driver is not installed
    NoDriver,
    /// Windows: the driver is there but Nyx is not running as administrator
    NeedsAdmin,
    /// nothing this processor or board reports that Nyx can read
    Unsupported,
}

pub use imp::Sensors;
#[cfg(windows)]
pub use imp::{install_pawnio, pawnio_present};

#[cfg(not(windows))]
pub fn pawnio_present() -> bool {
    true
}

#[cfg(not(windows))]
pub fn install_pawnio() -> Result<(), String> {
    Err("Not needed on Linux.".into())
}

/// AMD Zen temperatures from the SMN registers (as LibreHardwareMonitor reads them).
/// Tctl: bits 31:21 in eighths of a degree, minus 49 when the range-select bit is set.
pub fn amd_tctl(raw: u32) -> f32 {
    let t = (raw >> 21) as f32 * 0.125;
    if raw & 0x80000 != 0 || raw & 0x30000 == 0x30000 { t - 49.0 } else { t }
}

/// A CCD temperature register: eighths of a degree from -305 in bits 11:0; zero when the CCD is absent.
pub fn amd_ccd(raw: u32) -> Option<f32> {
    let v = raw & 0xFFF;
    if v == 0 {
        return None;
    }
    let t = v as f32 * 0.125 - 305.0;
    (t > 0.0 && t < 125.0).then_some(t)
}

#[cfg(windows)]
mod imp {
    use super::{Reading, Status};
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

    const AMD17: &[u8] = include_bytes!("../pawnio/AMDFamily17.bin");
    const INTEL_MSR: &[u8] = include_bytes!("../pawnio/IntelMSR.bin");
    const LPC_IO: &[u8] = include_bytes!("../pawnio/LpcIO.bin");

    /// the official installer, pinned: version 2.2.0
    const SETUP_URL: &str = "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe";
    const SETUP_SHA256: &str = "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032";

    const IOCTL_LOAD: u32 = (41394 << 16) | (0x821 << 2);
    const IOCTL_EXECUTE: u32 = (41394 << 16) | (0x841 << 2);

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// whether PawnIO is installed (its uninstall entry, as LibreHardwareMonitor checks)
    pub fn pawnio_present() -> bool {
        use windows_sys::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, RegCloseKey, RegOpenKeyExW};
        let p = w(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO");
        let mut k: HKEY = std::ptr::null_mut();
        let ok = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, p.as_ptr(), 0, KEY_READ | KEY_WOW64_64KEY, &mut k) } == 0;
        if ok {
            unsafe { RegCloseKey(k) };
        }
        ok
    }

    /// SHA-256 through Windows' own cryptography library
    fn sha256_hex(data: &[u8]) -> Option<String> {
        use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
        let mut out = [0u8; 32];
        let ok = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, data.as_ptr(), data.len() as u32, out.as_mut_ptr(), 32) } == 0;
        ok.then(|| out.iter().map(|b| format!("{b:02x}")).collect())
    }

    #[cfg(test)]
    #[test]
    fn hashes_and_fetches_the_pinned_installer() {
        assert_eq!(sha256_hex(b"abc").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        // network: the real download through WinHTTP, following GitHub's redirect
        if std::env::var("NYX_NET_TESTS").is_ok() {
            let bytes = crate::update::http::get(SETUP_URL, &|_, _| {}).unwrap();
            assert_eq!(sha256_hex(&bytes).as_deref(), Some(SETUP_SHA256));
        }
    }

    /// Downloads the official PawnIO installer, checks it is exactly the pinned file, and runs it
    /// silently. Needs administrator rights.
    pub fn install_pawnio() -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        if pawnio_present() {
            return Ok(());
        }
        let bytes = crate::update::http::get(SETUP_URL, &|_, _| {}).map_err(|_| "Could not download the PawnIO driver.".to_string())?;
        if sha256_hex(&bytes).as_deref() != Some(SETUP_SHA256) {
            return Err("The downloaded PawnIO installer was not the expected file; nothing was installed.".into());
        }
        let dir = std::env::temp_dir().join(format!("nyx-pawnio-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let exe = dir.join("PawnIO_setup.exe");
        if std::fs::write(&exe, &bytes).is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            return Err("Could not save the PawnIO installer.".into());
        }
        let quiet = 0x0800_0000; // CREATE_NO_WINDOW
        let r = std::process::Command::new(&exe).args(["-install", "-silent"]).creation_flags(quiet).status();
        let _ = std::fs::remove_dir_all(&dir);
        match r {
            // 3010: done, a restart is needed
            Ok(s) if s.success() || s.code() == Some(3010) => Ok(()),
            Ok(s) => Err(format!("The PawnIO installer stopped with code {}.", s.code().unwrap_or(-1))),
            Err(e) => Err(e.to_string()),
        }
    }

    /// One loaded PawnIO module.
    struct Module(HANDLE);

    impl Module {
        fn open(blob: &[u8]) -> Option<Self> {
            let path = w(r"\\?\GLOBALROOT\Device\PawnIO");
            let h = unsafe { CreateFileW(path.as_ptr(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut()) };
            if h == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut got = 0u32;
            let ok = unsafe { DeviceIoControl(h, IOCTL_LOAD, blob.as_ptr().cast(), blob.len() as u32, std::ptr::null_mut(), 0, &mut got, std::ptr::null_mut()) } != 0;
            if !ok {
                unsafe { CloseHandle(h) };
                return None;
            }
            Some(Self(h))
        }

        /// Runs one of the module's functions: a 32-byte name, then the arguments.
        fn call(&self, name: &str, args: &[u64], outs: usize) -> Option<Vec<u64>> {
            let mut input = vec![0u8; 32 + args.len() * 8];
            input[..name.len().min(31)].copy_from_slice(&name.as_bytes()[..name.len().min(31)]);
            for (i, a) in args.iter().enumerate() {
                input[32 + i * 8..40 + i * 8].copy_from_slice(&a.to_le_bytes());
            }
            let mut out = vec![0u64; outs.max(1)];
            let mut got = 0u32;
            let ok = unsafe { DeviceIoControl(self.0, IOCTL_EXECUTE, input.as_ptr().cast(), input.len() as u32, out.as_mut_ptr().cast(), (outs * 8) as u32, &mut got, std::ptr::null_mut()) } != 0;
            ok.then(|| out[..outs].to_vec())
        }
    }

    impl Drop for Module {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    /// A global lock other hardware tools also take before touching the same bus.
    struct Lock(HANDLE);

    impl Lock {
        fn take(name: &str) -> Option<Self> {
            let n = w(name);
            let h = unsafe { CreateMutexW(std::ptr::null(), 0, n.as_ptr()) };
            if h.is_null() {
                return None;
            }
            let r = unsafe { WaitForSingleObject(h, 50) };
            if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
                Some(Self(h))
            } else {
                unsafe { CloseHandle(h) };
                None
            }
        }
    }

    impl Drop for Lock {
        fn drop(&mut self) {
            unsafe {
                ReleaseMutex(self.0);
                CloseHandle(self.0);
            }
        }
    }

    enum Cpu {
        /// SMN base of the CCD temperature registers, if this family has them
        Amd(Module, Option<u32>),
        Intel(Module, f32),
        None,
    }

    /// A Nuvoton fan chip: the module, and its hardware monitor's address port
    struct Fans {
        lpc: Module,
        port: u16,
        regs: &'static [u16],
    }

    pub struct Sensors {
        cpu: Cpu,
        fans: Option<Fans>,
        status: Status,
    }

    fn cpuid(leaf: u32) -> [u32; 4] {
        let r = std::arch::x86_64::__cpuid(leaf);
        [r.eax, r.ebx, r.ecx, r.edx]
    }

    /// family and model, as AMD and Intel define them
    fn family_model() -> (u32, u32) {
        let a = cpuid(1)[0];
        let base_family = (a >> 8) & 0xF;
        let family = if base_family == 0xF { base_family + ((a >> 20) & 0xFF) } else { base_family };
        let model = ((a >> 4) & 0xF) | (((a >> 16) & 0xF) << 4);
        (family, model)
    }

    fn vendor() -> String {
        let r = cpuid(0);
        let b: Vec<u8> = [r[1], r[3], r[2]].iter().flat_map(|v| v.to_le_bytes()).collect();
        String::from_utf8_lossy(&b).to_string()
    }

    /// where each AMD family keeps its chiplet temperatures (from LibreHardwareMonitor)
    fn ccd_base(family: u32, model: u32) -> Option<u32> {
        match (family, model) {
            // Zen 2 Matisse/Castle Peak, Zen 3 Vermeer/Chagall
            (0x17, 0x31) | (0x17, 0x71) | (0x19, 0x01) | (0x19, 0x08) | (0x19, 0x21) => Some(0x0005_9954),
            // Zen 4 Raphael/Genoa, Zen 5 Granite Ridge
            (0x19, 0x10..=0x1F) | (0x19, 0x60..=0x6F) | (0x1A, 0x40..=0x4F) => Some(0x0005_9b08),
            // Zen 5 Turin
            (0x1A, 0x00..=0x2F) => Some(0x0005_99F0),
            _ => None,
        }
    }

    /// Nuvoton chips Nyx reads fans from, by chip id, with their fan count registers
    fn nuvoton(id: u16) -> Option<&'static [u16]> {
        // NCT6793D and later keep 13-bit fan counts at 0x4B0..
        const NEW: &[u16] = &[0x4B0, 0x4B2, 0x4B4, 0x4B6, 0x4B8, 0x4BA, 0x4CC];
        match id & 0xFFF0 {
            // NCT6793D, 6795D, 6796D/6798D, 6797D, 6799D
            0xD120 | 0xD350 | 0xD420 | 0xD450 | 0xD800 => Some(NEW),
            _ => None,
        }
    }

    impl Sensors {
        pub fn new() -> Self {
            if !super::super::clean::is_elevated() {
                return Self { cpu: Cpu::None, fans: None, status: if pawnio_present() { Status::NeedsAdmin } else { Status::NoDriver } };
            }
            if !pawnio_present() {
                return Self { cpu: Cpu::None, fans: None, status: Status::NoDriver };
            }
            let v = vendor();
            let (family, model) = family_model();
            let cpu = if v == "AuthenticAMD" && family >= 0x17 {
                Module::open(AMD17).map(|m| Cpu::Amd(m, ccd_base(family, model))).unwrap_or(Cpu::None)
            } else if v == "GenuineIntel" {
                Module::open(INTEL_MSR)
                    .and_then(|m| {
                        // IA32_TEMPERATURE_TARGET: TjMax in bits 23:16
                        let tj = m.call("ioctl_read_msr", &[0x1A2], 1)?[0];
                        let tj = ((tj >> 16) & 0xFF) as f32;
                        Some(Cpu::Intel(m, if tj > 0.0 { tj } else { 100.0 }))
                    })
                    .unwrap_or(Cpu::None)
            } else {
                Cpu::None
            };
            let fans = find_fans();
            let status = if matches!(cpu, Cpu::None) && fans.is_none() { Status::Unsupported } else { Status::Ok };
            Self { cpu, fans, status }
        }

        pub fn status(&self) -> Status {
            self.status
        }

        pub fn read(&mut self) -> Reading {
            let mut r = Reading::default();
            match &self.cpu {
                Cpu::Amd(m, ccd) => {
                    if let Some(_l) = Lock::take(r"Global\Access_PCI") {
                        r.cpu = m.call("ioctl_read_smn", &[0x0005_9800], 1).map(|v| super::amd_tctl(v[0] as u32)).filter(|t| *t > 0.0 && *t < 125.0);
                        if let Some(base) = ccd {
                            for i in 0..8u32 {
                                if let Some(t) = m.call("ioctl_read_smn", &[(base + i * 4) as u64], 1).and_then(|v| super::amd_ccd(v[0] as u32)) {
                                    r.ccds.push(t);
                                }
                            }
                        }
                    }
                }
                Cpu::Intel(m, tj) => {
                    // IA32_PACKAGE_THERM_STATUS: degrees below TjMax in bits 22:16
                    r.cpu = m.call("ioctl_read_msr", &[0x1B1], 1).map(|v| tj - ((v[0] >> 16) & 0x7F) as f32).filter(|t| *t > 0.0 && *t < 125.0);
                }
                Cpu::None => {}
            }
            if let Some(f) = &self.fans
                && let Some(_l) = Lock::take(r"Global\Access_ISABUS.HTP.Method")
            {
                for (i, &reg) in f.regs.iter().enumerate() {
                    let (Some(hi), Some(lo)) = (read_hwm(f, reg), read_hwm(f, reg + 1)) else { continue };
                    let count = ((hi as u32) << 5) | (lo as u32 & 0x1F);
                    // 0x1FFF: stopped or not connected
                    if count >= 0x15 && count < 0x1FFF {
                        r.fans.push((fan_name(i), (1_350_000 / count).min(20_000)));
                    }
                }
            }
            r
        }
    }

    fn fan_name(i: usize) -> String {
        match i {
            0 => "System fan 1".into(),
            1 => "CPU fan".into(),
            2 => "AIO pump".into(),
            3 => "System fan 2".into(),
            4 => "System fan 3".into(),
            5 => "System fan 4".into(),
            _ => format!("Fan {}", i + 1),
        }
    }

    /// a hardware monitor register: bank in the high byte, register in the low
    fn read_hwm(f: &Fans, reg: u16) -> Option<u8> {
        let (addr, data) = (f.port as u64 + 5, f.port as u64 + 6);
        // the bank select register
        f.lpc.call("ioctl_pio_outb", &[addr, 0x4E], 0)?;
        f.lpc.call("ioctl_pio_outb", &[data, (reg >> 8) as u64], 0)?;
        f.lpc.call("ioctl_pio_outb", &[addr, (reg & 0xFF) as u64], 0)?;
        Some(f.lpc.call("ioctl_pio_inb", &[data], 1)?[0] as u8)
    }

    /// Finds a Nuvoton Super I/O chip and its hardware monitor.
    fn find_fans() -> Option<Fans> {
        let lpc = Module::open(LPC_IO)?;
        let _l = Lock::take(r"Global\Access_ISABUS.HTP.Method")?;
        for slot in 0..2u64 {
            lpc.call("ioctl_select_slot", &[slot], 0)?;
            let port: u64 = if slot == 0 { 0x2E } else { 0x4E };
            // Nuvoton's way into configuration mode: 0x87 twice to the index port
            lpc.call("ioctl_pio_outb", &[port, 0x87], 0);
            lpc.call("ioctl_pio_outb", &[port, 0x87], 0);
            let id = lpc.call("ioctl_superio_inw", &[0x20], 1).map(|v| v[0] as u16).unwrap_or(0);
            let Some(regs) = nuvoton(id) else {
                // leave configuration mode
                lpc.call("ioctl_pio_outb", &[port, 0xAA], 0);
                continue;
            };
            // the hardware monitor is logical device 0x0B; its base address is at 0x60
            lpc.call("ioctl_superio_outb", &[0x07, 0x0B], 0);
            let base = lpc.call("ioctl_superio_inw", &[0x60], 1).map(|v| v[0] as u16).unwrap_or(0);
            lpc.call("ioctl_find_bars", &[], 0);
            lpc.call("ioctl_pio_outb", &[port, 0xAA], 0);
            if base == 0 || base == 0xFFFF {
                continue;
            }
            return Some(Fans { lpc, port: base & 0xFFF8, regs });
        }
        None
    }

    impl Default for Sensors {
        fn default() -> Self {
            Self::new()
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{Reading, Status};
    use std::path::PathBuf;

    /// the hwmon inputs: CPU temperature files and fan files
    pub struct Sensors {
        cpu: Option<PathBuf>,
        ccds: Vec<PathBuf>,
        fans: Vec<(String, PathBuf)>,
    }

    fn read_num(p: &std::path::Path) -> Option<f64> {
        std::fs::read_to_string(p).ok()?.trim().parse().ok()
    }

    impl Sensors {
        pub fn new() -> Self {
            let mut s = Self { cpu: None, ccds: Vec::new(), fans: Vec::new() };
            let Ok(dir) = std::fs::read_dir("/sys/class/hwmon") else { return s };
            for e in dir.flatten() {
                let base = e.path();
                let name = std::fs::read_to_string(base.join("name")).unwrap_or_default().trim().to_string();
                let label = |n: u32| std::fs::read_to_string(base.join(format!("temp{n}_label"))).unwrap_or_default().trim().to_string();
                match name.as_str() {
                    "k10temp" | "zenpower" => {
                        for n in 1..=12 {
                            let input = base.join(format!("temp{n}_input"));
                            if !input.exists() {
                                continue;
                            }
                            let l = label(n);
                            if l == "Tdie" || (l == "Tctl" && s.cpu.is_none()) {
                                s.cpu = Some(input);
                            } else if l.starts_with("Tccd") {
                                s.ccds.push(input);
                            }
                        }
                    }
                    "coretemp" => {
                        for n in 1..=4 {
                            if label(n).starts_with("Package") {
                                s.cpu = Some(base.join(format!("temp{n}_input")));
                            }
                        }
                    }
                    _ => {}
                }
                for n in 1..=10 {
                    let input = base.join(format!("fan{n}_input"));
                    if input.exists() {
                        let l = std::fs::read_to_string(base.join(format!("fan{n}_label"))).ok().map(|l| l.trim().to_string()).filter(|l| !l.is_empty());
                        s.fans.push((l.unwrap_or_else(|| format!("Fan {n}")), input));
                    }
                }
            }
            s
        }

        pub fn status(&self) -> Status {
            if self.cpu.is_none() && self.fans.is_empty() { Status::Unsupported } else { Status::Ok }
        }

        pub fn read(&mut self) -> Reading {
            Reading {
                cpu: self.cpu.as_deref().and_then(read_num).map(|v| (v / 1000.0) as f32),
                ccds: self.ccds.iter().filter_map(|p| read_num(p)).map(|v| (v / 1000.0) as f32).collect(),
                fans: self.fans.iter().filter_map(|(n, p)| read_num(p).filter(|v| *v > 0.0).map(|v| (n.clone(), v as u32))).collect(),
            }
        }
    }

    impl Default for Sensors {
        fn default() -> Self {
            Self::new()
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_amd_registers() {
        // 60 °C: 480 eighths in bits 31:21
        assert_eq!(super::amd_tctl(480 << 21), 60.0);
        // with the -49 range bit
        assert_eq!(super::amd_tctl((480 << 21) | 0x80000), 11.0);
        // a CCD at 55 °C: (55 + 305) * 8
        assert_eq!(super::amd_ccd(2880), Some(55.0));
        assert_eq!(super::amd_ccd(0), None);
    }
}
