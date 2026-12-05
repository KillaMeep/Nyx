//! Batteries and power plans. Windows: the battery driver's own queries (the same numbers
//! `powercfg /batteryreport` shows) and the power schemes; switching a scheme needs no
//! administrator rights. Linux: /sys/class/power_supply and power-profiles-daemon's
//! `powerprofilesctl`, when installed. Cheap calls; the UI asks every couple of seconds while
//! the Power page is open.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battery {
    pub name: String,
    /// percent of the current full charge
    pub percent: f32,
    pub charging: bool,
    /// on mains power (charging, or full and holding)
    pub plugged: bool,
    /// watts into the battery (positive) or out of it (negative); None when not reported
    pub rate_w: Option<f32>,
    /// watt-hours now, at full charge today, and when new
    pub now_wh: Option<f32>,
    pub full_wh: Option<f32>,
    pub design_wh: Option<f32>,
    pub cycles: Option<u32>,
    /// a backup supply (a UPS) rather than the computer's own battery
    pub ups: bool,
    /// the system's own estimate of seconds to empty (discharging) or to full (charging)
    pub os_seconds: Option<f64>,
    pub volts: Option<f32>,
    pub model: String,
    pub maker: String,
    /// "Li-ion", "Li-poly", "Lead acid", ...
    pub chemistry: String,
    /// what a USB UPS reports about itself, when Nyx could read it
    pub ups_info: Option<crate::ups::Ups>,
}

/// "LION" or "Li-ion" as people say it
fn chemistry_name(c: &str) -> String {
    match c.trim().to_ascii_uppercase().as_str() {
        "LION" | "LI-ION" | "LI_ION" | "LIP" => "Li-ion".into(),
        "LIPO" | "LI-POLY" | "LIPOLY" | "LIP0" => "Li-poly".into(),
        "PBAC" | "PB" | "PBAC " | "LEAD ACID" => "Lead acid".into(),
        "NIMH" | "NIMH " => "NiMH".into(),
        "NICD" => "NiCd".into(),
        "LIFE" | "LIFEPO4" => "LiFePO4".into(),
        "" | "UNKNOWN" => String::new(),
        other => other.to_string(),
    }
}

impl Battery {
    /// how much of its original capacity is left, percent
    pub fn health(&self) -> Option<f32> {
        match (self.full_wh, self.design_wh) {
            (Some(f), Some(d)) if d > 0.0 => Some((f / d * 100.0).min(100.0)),
            _ => None,
        }
    }

    /// seconds to empty (discharging) or to full (charging): the system's estimate when it gives
    /// one, otherwise from the present rate
    pub fn seconds_left(&self) -> Option<f64> {
        if let Some(s) = self.os_seconds.filter(|s| *s > 0.0) {
            return Some(s);
        }
        let rate = self.rate_w?;
        if rate.abs() < 0.05 {
            return None;
        }
        let now = self.now_wh?;
        let wh = if rate > 0.0 { self.full_wh? - now } else { now };
        (wh > 0.0).then(|| (wh / rate.abs() * 3600.0) as f64)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// a scheme GUID on Windows, a profile name on Linux
    pub id: String,
    pub name: String,
    pub active: bool,
}

pub use imp::{plans, set_plan};

/// Every battery: the computer's own, and UPSes, with what a USB UPS reports about itself.
pub fn batteries() -> Vec<Battery> {
    let mut list = imp::batteries();
    for u in crate::ups::read() {
        // the battery driver lists the same UPS with only its charge: give that entry the details
        if let Some(b) = list.iter_mut().find(|b| b.ups && b.ups_info.is_none()) {
            b.ups_info = Some(u);
            continue;
        }
        list.push(Battery {
            name: "UPS".into(),
            percent: u.charge.unwrap_or(0.0),
            charging: u.charging,
            plugged: !u.on_battery,
            ups: true,
            ups_info: Some(u),
            ..Default::default()
        });
    }
    list
}

/// Reads one battery from its /sys/class/power_supply directory (Linux), from a lookup of its
/// files; separate from the file reads so it can be tested.
pub fn parse_supply(name: &str, read: impl Fn(&str) -> Option<String>) -> Option<Battery> {
    if read("type")?.trim() != "Battery" || read("present").is_some_and(|p| p.trim() == "0") {
        return None;
    }
    let num = |f: &str| read(f).and_then(|v| v.trim().parse::<f64>().ok());
    let status = read("status").unwrap_or_default();
    let status = status.trim();
    let volts = num("voltage_now").map(|v| v / 1e6);
    // energy files are in µWh and power in µW; some batteries report charge (µAh) and current (µA)
    let wh = |e: &str, c: &str| num(e).map(|v| v / 1e6).or_else(|| Some(num(c)? / 1e6 * volts?));
    let now_wh = wh("energy_now", "charge_now");
    let full_wh = wh("energy_full", "charge_full");
    let design_wh = wh("energy_full_design", "charge_full_design");
    let watts = num("power_now").map(|v| v / 1e6).or_else(|| Some(num("current_now")? / 1e6 * volts?));
    let charging = status == "Charging";
    let rate_w = watts.map(|w| if status == "Discharging" { -w.abs() } else if charging { w.abs() } else { 0.0 });
    let percent = num("capacity").or_else(|| Some(now_wh? / full_wh? * 100.0)).unwrap_or(0.0);
    Some(Battery {
        name: name.to_string(),
        percent: percent.clamp(0.0, 100.0) as f32,
        charging,
        plugged: matches!(status, "Charging" | "Full" | "Not charging"),
        rate_w: rate_w.map(|w| w as f32),
        now_wh: now_wh.map(|v| v as f32),
        full_wh: full_wh.map(|v| v as f32),
        design_wh: design_wh.map(|v| v as f32),
        cycles: num("cycle_count").filter(|&c| c > 0.0).map(|c| c as u32),
        ups: read("scope").is_some_and(|s| s.trim() == "Device") && read("model_name").is_some_and(|m| m.to_lowercase().contains("ups")),
        // seconds, when the driver estimates them
        os_seconds: if charging { num("time_to_full_now") } else if status == "Discharging" { num("time_to_empty_now") } else { None },
        volts: volts.map(|v| v as f32),
        model: read("model_name").unwrap_or_default().trim().to_string(),
        maker: read("manufacturer").unwrap_or_default().trim().to_string(),
        chemistry: chemistry_name(&read("technology").unwrap_or_default()),
        ups_info: None,
    })
}

#[cfg(windows)]
mod imp {
    use super::{Battery, Plan};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, GUID_DEVCLASS_BATTERY, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Power::{
        ACCESS_SCHEME, BATTERY_CAPACITY_RELATIVE, BATTERY_DISCHARGING, BATTERY_UNKNOWN_TIME, BatteryDeviceName, BatteryEstimatedTime, BatteryManufactureName, BATTERY_CHARGING, BATTERY_IS_SHORT_TERM, BATTERY_INFORMATION, BATTERY_POWER_ON_LINE, BATTERY_QUERY_INFORMATION, BATTERY_STATUS, BATTERY_UNKNOWN_CAPACITY,
        BATTERY_UNKNOWN_RATE, BATTERY_WAIT_STATUS, BatteryInformation, IOCTL_BATTERY_QUERY_INFORMATION, IOCTL_BATTERY_QUERY_STATUS, IOCTL_BATTERY_QUERY_TAG,
        PowerEnumerate, PowerGetActiveScheme, PowerReadFriendlyName, PowerSetActiveScheme,
    };
    use windows_sys::core::GUID;

    pub fn batteries() -> Vec<Battery> {
        let mut out = Vec::new();
        unsafe {
            let set = SetupDiGetClassDevsW(&GUID_DEVCLASS_BATTERY, null(), null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
            if set == INVALID_HANDLE_VALUE as _ {
                return out;
            }
            for i in 0..8 {
                let mut did: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
                did.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
                if SetupDiEnumDeviceInterfaces(set, null(), &GUID_DEVCLASS_BATTERY, i, &mut did) == 0 {
                    break;
                }
                let mut need = 0u32;
                SetupDiGetDeviceInterfaceDetailW(set, &did, null_mut(), 0, &mut need, null_mut());
                if need == 0 {
                    continue;
                }
                // the detail struct is a size field followed by the path; keep it 8-byte aligned
                let mut buf = vec![0u64; (need as usize).div_ceil(8)];
                let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
                (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                if SetupDiGetDeviceInterfaceDetailW(set, &did, detail, need, null_mut(), null_mut()) == 0 {
                    continue;
                }
                let path = (*detail).DevicePath.as_ptr();
                let h = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, null_mut());
                if h == INVALID_HANDLE_VALUE {
                    continue;
                }
                if let Some(b) = read_battery(h, out.len()) {
                    out.push(b);
                }
                CloseHandle(h);
            }
            SetupDiDestroyDeviceInfoList(set);
        }
        out
    }

    unsafe fn read_battery(h: *mut core::ffi::c_void, n: usize) -> Option<Battery> {
        unsafe {
            let mut got = 0u32;
            let wait = 0u32;
            let mut tag = 0u32;
            if DeviceIoControl(h, IOCTL_BATTERY_QUERY_TAG, (&wait as *const u32).cast(), 4, (&mut tag as *mut u32).cast(), 4, &mut got, null_mut()) == 0 || tag == 0 {
                return None;
            }
            let mut q: BATTERY_QUERY_INFORMATION = std::mem::zeroed();
            q.BatteryTag = tag;
            q.InformationLevel = BatteryInformation;
            let mut info: BATTERY_INFORMATION = std::mem::zeroed();
            let ok_info = DeviceIoControl(
                h,
                IOCTL_BATTERY_QUERY_INFORMATION,
                (&q as *const BATTERY_QUERY_INFORMATION).cast(),
                std::mem::size_of::<BATTERY_QUERY_INFORMATION>() as u32,
                (&mut info as *mut BATTERY_INFORMATION).cast(),
                std::mem::size_of::<BATTERY_INFORMATION>() as u32,
                &mut got,
                null_mut(),
            ) != 0;
            let mut ws: BATTERY_WAIT_STATUS = std::mem::zeroed();
            ws.BatteryTag = tag;
            let mut st: BATTERY_STATUS = std::mem::zeroed();
            if DeviceIoControl(
                h,
                IOCTL_BATTERY_QUERY_STATUS,
                (&ws as *const BATTERY_WAIT_STATUS).cast(),
                std::mem::size_of::<BATTERY_WAIT_STATUS>() as u32,
                (&mut st as *mut BATTERY_STATUS).cast(),
                std::mem::size_of::<BATTERY_STATUS>() as u32,
                &mut got,
                null_mut(),
            ) == 0
            {
                return None;
            }
            // capacities are mWh and the rate mW (negative while discharging), unless the battery
            // says its capacities are relative (a UPS usually does): then they are only a percentage
            let relative = ok_info && info.Capabilities & BATTERY_CAPACITY_RELATIVE != 0;
            let known = |v: u32| (v != 0 && v != BATTERY_UNKNOWN_CAPACITY).then_some(v as f32);
            let percent = match (known(st.Capacity), if ok_info { known(info.FullChargedCapacity) } else { None }) {
                (Some(n), Some(f)) if f > 0.0 => (n / f * 100.0).clamp(0.0, 100.0),
                _ => 0.0,
            };
            let wh = |v: u32| if relative { None } else { known(v).map(|v| v / 1000.0) };
            let full = if ok_info { wh(info.FullChargedCapacity) } else { None };
            let design = if ok_info { wh(info.DesignedCapacity) } else { None };
            let now = wh(st.Capacity);
            let rate = (!relative && st.Rate as u32 != BATTERY_UNKNOWN_RATE).then_some(st.Rate as f32 / 1000.0);
            let ups = ok_info && info.Capabilities & BATTERY_IS_SHORT_TERM != 0;
            // the driver's own estimates and names; each query may be unsupported
            let query = |level, out: *mut core::ffi::c_void, size: u32| {
                let mut q: BATTERY_QUERY_INFORMATION = std::mem::zeroed();
                q.BatteryTag = tag;
                q.InformationLevel = level;
                let mut got = 0u32;
                let ok = DeviceIoControl(h, IOCTL_BATTERY_QUERY_INFORMATION, (&q as *const BATTERY_QUERY_INFORMATION).cast(), std::mem::size_of::<BATTERY_QUERY_INFORMATION>() as u32, out, size, &mut got, null_mut()) != 0;
                ok.then_some(got)
            };
            let text = |level| {
                let mut buf = [0u16; 128];
                match query(level, buf.as_mut_ptr().cast(), 256) {
                    Some(got) => {
                        let n = (got as usize / 2).min(buf.len());
                        let end = buf[..n].iter().position(|&c| c == 0).unwrap_or(n);
                        String::from_utf16_lossy(&buf[..end]).trim().to_string()
                    }
                    None => String::new(),
                }
            };
            let discharging = st.PowerState & BATTERY_DISCHARGING != 0;
            let mut secs = 0u32;
            // Windows estimates only the time to empty, and only while on battery
            let os_seconds = (discharging && query(BatteryEstimatedTime, (&mut secs as *mut u32).cast(), 4).is_some() && secs != BATTERY_UNKNOWN_TIME && secs > 0).then_some(secs as f64);
            let chem = if ok_info { String::from_utf8_lossy(&info.Chemistry).trim_matches(char::from(0)).to_string() } else { String::new() };
            Some(Battery {
                name: if ups { "UPS".to_string() } else { format!("Battery {}", n + 1) },
                percent,
                charging: st.PowerState & BATTERY_CHARGING != 0,
                plugged: st.PowerState & BATTERY_POWER_ON_LINE != 0,
                rate_w: rate,
                now_wh: now,
                full_wh: full,
                design_wh: design,
                cycles: (ok_info && info.CycleCount > 0).then_some(info.CycleCount),
                ups,
                os_seconds,
                volts: (st.Voltage != 0 && st.Voltage != u32::MAX).then_some(st.Voltage as f32 / 1000.0),
                model: text(BatteryDeviceName),
                maker: text(BatteryManufactureName),
                chemistry: super::chemistry_name(&chem),
                ups_info: None,
            })
        }
    }

    fn guid_text(g: &GUID) -> String {
        format!(
            "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{}",
            g.data1,
            g.data2,
            g.data3,
            g.data4[0],
            g.data4[1],
            g.data4[2..].iter().map(|b| format!("{b:02x}")).collect::<String>()
        )
    }

    fn parse_guid(s: &str) -> Option<GUID> {
        let h: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        (h.len() == 32).then(|| GUID::from_u128(u128::from_str_radix(&h, 16).unwrap_or(0)))
    }

    pub fn plans() -> Vec<Plan> {
        let mut out = Vec::new();
        unsafe {
            let mut active: *mut GUID = null_mut();
            let active_id = if PowerGetActiveScheme(null_mut(), &mut active) == 0 && !active.is_null() {
                let id = guid_text(&*active);
                LocalFree(active.cast());
                id
            } else {
                String::new()
            };
            for i in 0..32 {
                let mut g: GUID = std::mem::zeroed();
                let mut size = std::mem::size_of::<GUID>() as u32;
                if PowerEnumerate(null_mut(), null(), null(), ACCESS_SCHEME, i, (&mut g as *mut GUID).cast(), &mut size) != 0 {
                    break;
                }
                let mut len = 0u32;
                PowerReadFriendlyName(null_mut(), &g, null(), null(), null_mut(), &mut len);
                let mut name = vec![0u16; (len as usize).div_ceil(2).max(1)];
                PowerReadFriendlyName(null_mut(), &g, null(), null(), name.as_mut_ptr().cast(), &mut len);
                let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                let id = guid_text(&g);
                out.push(Plan { active: id == active_id, id, name: String::from_utf16_lossy(&name[..end]) });
            }
        }
        out
    }

    pub fn set_plan(id: &str) -> Result<(), String> {
        let g = parse_guid(id).ok_or("Not a power plan.")?;
        match unsafe { PowerSetActiveScheme(null_mut(), &g) } {
            0 => Ok(()),
            e => Err(format!("Windows did not switch the power plan (error {e}).")),
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn guids_round_trip() {
            let g = super::parse_guid("381b4222-f694-41f0-9685-ff5bb260df2e").unwrap();
            assert_eq!(super::guid_text(&g), "381b4222-f694-41f0-9685-ff5bb260df2e");
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{Battery, Plan, parse_supply};
    use std::process::Command;

    pub fn batteries() -> Vec<Battery> {
        let Ok(dir) = std::fs::read_dir("/sys/class/power_supply") else { return Vec::new() };
        let mut out: Vec<Battery> = dir
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let name = e.file_name().to_string_lossy().to_string();
                parse_supply(&name, |f| std::fs::read_to_string(path.join(f)).ok())
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// power-profiles-daemon's profiles (power-saver, balanced, performance), if it runs
    pub fn plans() -> Vec<Plan> {
        let Ok(o) = Command::new("powerprofilesctl").arg("list").output() else { return Vec::new() };
        if !o.status.success() {
            return Vec::new();
        }
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter(|l| !l.starts_with(char::is_whitespace) && l.trim_end().ends_with(':'))
            .map(|l| {
                let active = l.starts_with('*');
                let id = l.trim_start_matches('*').trim().trim_end_matches(':').to_string();
                let name = match id.as_str() {
                    "power-saver" => "Power saver".to_string(),
                    "balanced" => "Balanced".to_string(),
                    "performance" => "Performance".to_string(),
                    other => other.to_string(),
                };
                Plan { id, name, active }
            })
            .collect()
    }

    pub fn set_plan(id: &str) -> Result<(), String> {
        let o = Command::new("powerprofilesctl").args(["set", id]).output().map_err(|e| e.to_string())?;
        if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn supply(files: &[(&str, &str)]) -> Option<Battery> {
        let m: HashMap<&str, &str> = files.iter().copied().collect();
        parse_supply("BAT0", |f| m.get(f).map(|v| v.to_string()))
    }

    #[test]
    fn reads_an_energy_battery() {
        let b = supply(&[
            ("type", "Battery"),
            ("status", "Discharging"),
            ("capacity", "62"),
            ("energy_now", "31000000"),
            ("energy_full", "50000000"),
            ("energy_full_design", "57000000"),
            ("power_now", "10000000"),
            ("cycle_count", "212"),
        ])
        .unwrap();
        assert_eq!(b.percent, 62.0);
        assert_eq!(b.rate_w, Some(-10.0));
        assert!(!b.charging && !b.plugged);
        assert_eq!(b.cycles, Some(212));
        assert!((b.health().unwrap() - 87.7).abs() < 0.1);
        // 31 Wh at 10 W: 3.1 hours
        assert!((b.seconds_left().unwrap() - 11160.0).abs() < 1.0);
    }

    #[test]
    fn reads_a_charge_battery_while_charging() {
        let b = supply(&[
            ("type", "Battery"),
            ("status", "Charging"),
            ("voltage_now", "12000000"),
            ("charge_now", "2000000"),
            ("charge_full", "4000000"),
            ("current_now", "1000000"),
        ])
        .unwrap();
        assert_eq!(b.now_wh, Some(24.0));
        assert_eq!(b.rate_w, Some(12.0));
        assert!(b.charging && b.plugged);
        assert_eq!(b.percent, 50.0);
        // 24 Wh to go at 12 W: 2 hours
        assert!((b.seconds_left().unwrap() - 7200.0).abs() < 1.0);
    }

    #[test]
    fn skips_mains_and_absent_batteries() {
        assert!(supply(&[("type", "Mains"), ("online", "1")]).is_none());
        assert!(supply(&[("type", "Battery"), ("present", "0")]).is_none());
    }
}
