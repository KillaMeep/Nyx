//! USB UPS details: time left, load, voltages, status. Nearly every USB UPS (APC, CyberPower,
//! Eaton, Vertiv/Liebert, Tripp Lite, ...) presents itself as a "HID Power Device", a USB
//! standard; Windows' battery driver passes on only its charge, so Nyx reads the device itself,
//! which needs no administrator rights. Values are read by what they mean (their HID usage), not
//! by brand, so any UPS that follows the standard works; brands that skip a value leave it empty.
//! Linux: the kernel already exposes such UPSes under /sys/class/power_supply (see `power`).

/// One reading of a UPS. Every figure is optional: devices report different subsets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ups {
    pub manufacturer: String,
    pub product: String,
    pub serial: String,
    /// percent
    pub charge: Option<f32>,
    /// seconds of runtime at the present load
    pub runtime: Option<f32>,
    /// percent of what the UPS can carry
    pub load: Option<f32>,
    /// what the UPS can deliver: watts, and volt-amperes
    pub rated_w: Option<f32>,
    pub rated_va: Option<f32>,
    /// watts being drawn, when reported (otherwise derived from load and the watt rating)
    pub power_w: Option<f32>,
    pub input_v: Option<f32>,
    pub output_v: Option<f32>,
    pub battery_v: Option<f32>,
    pub input_hz: Option<f32>,
    pub on_battery: bool,
    pub charging: bool,
    pub replace_battery: bool,
    pub overload: bool,
    pub low_battery: bool,
}

/// A value the device reported: its usage page and usage, the collection it sits in, the value
/// with the device's unit exponent applied, and the raw number.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub page: u16,
    pub usage: u16,
    pub link_page: u16,
    pub link_usage: u16,
    pub value: f64,
    pub raw: i64,
    pub exp: i32,
}

/// A raw device: its names and every value and flag it reported.
#[derive(Clone, Debug, Default)]
pub struct RawDevice {
    pub manufacturer: String,
    pub product: String,
    pub serial: String,
    pub fields: Vec<Field>,
    /// (page, usage, collection usage) of flags that are set, and of all flags reported
    pub flags_on: Vec<(u16, u16, u16)>,
    pub flags_all: Vec<(u16, u16, u16)>,
}

// usage pages
const POWER: u16 = 0x84;
const BATTERY: u16 = 0x85;
// collections on the Power Device page
const INPUT: u16 = 0x1A;
const OUTPUT: u16 = 0x1C;
const BATTERY_COLL: u16 = 0x12;

/// Reads the meaning out of a device's raw values.
pub fn interpret(d: &RawDevice) -> Ups {
    let field = |page: u16, usage: u16, coll: Option<u16>| d.fields.iter().find(|f| f.page == page && f.usage == usage && coll.is_none_or(|c| f.link_usage == c));
    let find = |page: u16, usage: u16, coll: Option<u16>| field(page, usage, coll).map(|f| f.value as f32);
    // Brands get the unit exponents wrong often enough (Liebert reports 120.3 V as 1203 with a
    // positive exponent) that measurements are taken as the first reading that makes sense:
    // the value as the device scales it, then the raw number in tenths, hundredths, thousandths.
    let fit = |page: u16, usage: u16, coll: Option<u16>, lo: f64, hi: f64| {
        let f = field(page, usage, coll)?;
        [f.value, f.raw as f64, f.raw as f64 / 10.0, f.raw as f64 / 100.0, f.raw as f64 / 1000.0].into_iter().find(|v| (lo..=hi).contains(v)).map(|v| v as f32)
    };
    let flag = |page: u16, usage: u16| {
        // a flag counts as set when any copy of it is (devices repeat PresentStatus in several reports)
        d.flags_on.iter().any(|&(p, u, _)| p == page && u == usage)
            || d.fields.iter().any(|f| f.page == page && f.usage == usage && f.raw != 0 && f.raw.abs() <= 1)
    };
    let pos = |v: Option<f32>| v.filter(|v| v.is_finite() && *v > 0.0);
    let charge = find(BATTERY, 0x66, None).filter(|v| (0.0..=100.0).contains(v));
    let runtime = pos(find(BATTERY, 0x68, None));
    let load = find(POWER, 0x35, Some(OUTPUT)).or_else(|| find(POWER, 0x35, None)).filter(|v| (0.0..=200.0).contains(v));
    // the battery's voltage, near its nominal voltage (ConfigVoltage in the battery collection) when the device gives one
    let nominal = fit(POWER, 0x40, Some(BATTERY_COLL), 4.0, 400.0) as Option<f32>;
    let battery_v = match nominal {
        Some(n) => fit(POWER, 0x30, Some(BATTERY_COLL), n as f64 * 0.7, n as f64 * 1.6),
        None => fit(POWER, 0x30, Some(BATTERY_COLL), 4.0, 400.0),
    };
    let rated_w = fit(POWER, 0x44, None, 50.0, 100_000.0);
    let rated_va = fit(POWER, 0x43, None, 50.0, 100_000.0);
    let power_w = fit(POWER, 0x34, Some(OUTPUT), 0.5, 100_000.0).or_else(|| fit(POWER, 0x34, None, 0.5, 100_000.0)).or_else(|| Some(load? / 100.0 * rated_w?));
    // ACPresent is the clearest sign of mains power; some devices report only Discharging
    let ac = d.flags_all.iter().any(|&(p, u, _)| p == BATTERY && u == 0xD0) || d.fields.iter().any(|f| f.page == BATTERY && f.usage == 0xD0);
    let on_battery = if ac { !flag(BATTERY, 0xD0) } else { flag(BATTERY, 0x45) };
    Ups {
        manufacturer: d.manufacturer.clone(),
        product: d.product.clone(),
        serial: d.serial.clone(),
        charge,
        runtime,
        load,
        rated_w,
        rated_va,
        power_w,
        input_v: fit(POWER, 0x30, Some(INPUT), 70.0, 300.0),
        output_v: fit(POWER, 0x30, Some(OUTPUT), 70.0, 300.0),
        battery_v,
        input_hz: fit(POWER, 0x32, Some(INPUT), 40.0, 70.0),
        on_battery,
        charging: flag(BATTERY, 0x44) && !on_battery,
        replace_battery: flag(BATTERY, 0x4B),
        overload: flag(POWER, 0x65),
        low_battery: flag(BATTERY, 0x42) || flag(BATTERY, 0x69),
    }
}

/// Every USB UPS connected, read now.
pub fn read() -> Vec<Ups> {
    imp::raw().iter().map(interpret).collect()
}

pub use imp::raw;

#[cfg(windows)]
mod imp {
    use super::{BATTERY, Field, POWER, RawDevice};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
        SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    };
    use windows_sys::Win32::Devices::HumanInterfaceDevice::{
        HIDP_BUTTON_CAPS, HIDP_CAPS, HIDP_REPORT_TYPE, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidD_FreePreparsedData, HidD_GetFeature, HidD_GetHidGuid, HidD_GetInputReport,
        HidD_GetManufacturerString, HidD_GetPreparsedData, HidD_GetProductString, HidD_GetSerialNumberString, HidP_Feature, HidP_GetButtonCaps, HidP_GetCaps,
        HidP_GetUsageValue, HidP_GetUsages, HidP_GetValueCaps, HidP_Input, PHIDP_PREPARSED_DATA,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::core::GUID;

    fn hid_string(f: unsafe extern "system" fn(HANDLE, *mut core::ffi::c_void, u32) -> bool, h: HANDLE) -> String {
        let mut buf = [0u16; 128];
        if unsafe { f(h, buf.as_mut_ptr().cast(), 256) } {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end]).trim().to_string()
        } else {
            String::new()
        }
    }

    /// reports a device left unanswered (they time out after seconds): (product, serial, kind, id)
    fn slow() -> &'static std::sync::Mutex<Vec<(String, String, HIDP_REPORT_TYPE, u8)>> {
        static S: std::sync::OnceLock<std::sync::Mutex<Vec<(String, String, HIDP_REPORT_TYPE, u8)>>> = std::sync::OnceLock::new();
        S.get_or_init(Default::default)
    }

    /// the HID unit exponent, a 4-bit signed number
    fn exp(e: u32) -> i32 {
        let e = (e & 0xF) as i32;
        if e > 7 { e - 16 } else { e }
    }

    /// every HID device whose top collection is on the Power Device or Battery System page
    pub fn raw() -> Vec<RawDevice> {
        let mut out = Vec::new();
        unsafe {
            let mut guid: GUID = std::mem::zeroed();
            HidD_GetHidGuid(&mut guid);
            let set = SetupDiGetClassDevsW(&guid, null(), null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
            if set == INVALID_HANDLE_VALUE as _ {
                return out;
            }
            for i in 0..256 {
                let mut did: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
                did.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
                if SetupDiEnumDeviceInterfaces(set, null(), &guid, i, &mut did) == 0 {
                    break;
                }
                let mut need = 0u32;
                SetupDiGetDeviceInterfaceDetailW(set, &did, null_mut(), 0, &mut need, null_mut());
                if need == 0 {
                    continue;
                }
                let mut buf = vec![0u64; (need as usize).div_ceil(8)];
                let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
                (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                if SetupDiGetDeviceInterfaceDetailW(set, &did, detail, need, null_mut(), null_mut()) == 0 {
                    continue;
                }
                let path = (*detail).DevicePath.as_ptr();
                let mut h = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut());
                if h == INVALID_HANDLE_VALUE {
                    // enough for the descriptors and feature reports on most devices
                    h = CreateFileW(path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut());
                }
                if h == INVALID_HANDLE_VALUE {
                    continue;
                }
                if let Some(d) = read_device(h) {
                    out.push(d);
                }
                CloseHandle(h);
            }
            SetupDiDestroyDeviceInfoList(set);
        }
        out
    }

    unsafe fn read_device(h: HANDLE) -> Option<RawDevice> {
        unsafe {
            let mut pp: PHIDP_PREPARSED_DATA = 0;
            if !HidD_GetPreparsedData(h, &mut pp) {
                return None;
            }
            let mut caps: HIDP_CAPS = std::mem::zeroed();
            let ok = HidP_GetCaps(pp, &mut caps) == HIDP_STATUS_SUCCESS && (caps.UsagePage == POWER || caps.UsagePage == BATTERY);
            if !ok {
                HidD_FreePreparsedData(pp);
                return None;
            }
            let mut d = RawDevice {
                manufacturer: hid_string(HidD_GetManufacturerString, h),
                product: hid_string(HidD_GetProductString, h),
                serial: hid_string(HidD_GetSerialNumberString, h),
                ..Default::default()
            };
            for (kind, n_values, n_buttons, len) in [
                (HidP_Feature, caps.NumberFeatureValueCaps, caps.NumberFeatureButtonCaps, caps.FeatureReportByteLength),
                (HidP_Input, caps.NumberInputValueCaps, caps.NumberInputButtonCaps, caps.InputReportByteLength),
            ] {
                read_reports(h, pp, kind, n_values, n_buttons, len as usize, &mut d);
            }
            HidD_FreePreparsedData(pp);
            Some(d)
        }
    }

    unsafe fn read_reports(h: HANDLE, pp: PHIDP_PREPARSED_DATA, kind: HIDP_REPORT_TYPE, n_values: u16, n_buttons: u16, len: usize, d: &mut RawDevice) {
        unsafe {
            if len == 0 {
                return;
            }
            let mut vcaps = vec![HIDP_VALUE_CAPS::default(); n_values as usize];
            let mut n = n_values;
            if n > 0 && HidP_GetValueCaps(kind, vcaps.as_mut_ptr(), &mut n, pp) != HIDP_STATUS_SUCCESS {
                n = 0;
            }
            vcaps.truncate(n as usize);
            let mut bcaps = vec![HIDP_BUTTON_CAPS::default(); n_buttons as usize];
            let mut nb = n_buttons;
            if nb > 0 && HidP_GetButtonCaps(kind, bcaps.as_mut_ptr(), &mut nb, pp) != HIDP_STATUS_SUCCESS {
                nb = 0;
            }
            bcaps.truncate(nb as usize);
            // only reports with standard UPS values: brands' own reports can stall for seconds
            let standard = |page: u16| page == POWER || page == BATTERY;
            let mut ids: Vec<u8> = vcaps.iter().filter(|c| standard(c.UsagePage)).map(|c| c.ReportID).chain(bcaps.iter().filter(|c| standard(c.UsagePage)).map(|c| c.ReportID)).collect();
            ids.sort_unstable();
            ids.dedup();
            for id in ids {
                let mut buf = vec![0u8; len];
                buf[0] = id;
                let key = (d.product.clone(), d.serial.clone(), kind, id);
                if slow().lock().is_ok_and(|m| m.contains(&key)) {
                    continue;
                }
                let t0 = std::time::Instant::now();
                let got = if kind == HidP_Feature { HidD_GetFeature(h, buf.as_mut_ptr().cast(), len as u32) } else { HidD_GetInputReport(h, buf.as_mut_ptr().cast(), len as u32) };
                if !got && t0.elapsed().as_millis() > 500
                    && let Ok(mut m) = slow().lock()
                {
                    // a report the device does not answer: not asked again while Nyx runs
                    m.push(key);
                }
                if !got {
                    continue;
                }
                for c in vcaps.iter().filter(|c| c.ReportID == id && !c.IsRange) {
                    let usage = c.Anonymous.NotRange.Usage;
                    let mut v = 0u32;
                    if HidP_GetUsageValue(kind, c.UsagePage, c.LinkCollection, usage, &mut v, pp, buf.as_ptr(), len as u32) != HIDP_STATUS_SUCCESS {
                        continue;
                    }
                    // signed when the logical range goes below zero
                    let raw = if c.LogicalMin < 0 && c.BitSize > 0 && c.BitSize < 32 {
                        let shift = 32 - c.BitSize as u32;
                        (((v << shift) as i32) >> shift) as i64
                    } else {
                        v as i64
                    };
                    let e = exp(c.UnitsExp);
                    // several devices report an exponent with no unit at all (a plain count); trust it only with a unit
                    let e = if c.Units == 0 { 0 } else { e };
                    let field = Field { page: c.UsagePage, usage, link_page: c.LinkUsagePage, link_usage: c.LinkUsage, value: raw as f64 * 10f64.powi(e), raw, exp: e };
                    if !d.fields.iter().any(|f| f.page == field.page && f.usage == field.usage && f.link_usage == field.link_usage) {
                        d.fields.push(field);
                    }
                }
                for c in bcaps.iter().filter(|c| c.ReportID == id) {
                    let (lo, hi) = if c.IsRange { (c.Anonymous.Range.UsageMin, c.Anonymous.Range.UsageMax) } else { (c.Anonymous.NotRange.Usage, c.Anonymous.NotRange.Usage) };
                    for u in lo..=hi {
                        let key = (c.UsagePage, u, c.LinkUsage);
                        if !d.flags_all.contains(&key) {
                            d.flags_all.push(key);
                        }
                    }
                    let mut list = [0u16; 64];
                    let mut count = list.len() as u32;
                    if HidP_GetUsages(kind, c.UsagePage, c.LinkCollection, list.as_mut_ptr(), &mut count, pp, buf.as_mut_ptr(), len as u32) == HIDP_STATUS_SUCCESS {
                        for &u in &list[..count as usize] {
                            let key = (c.UsagePage, u, c.LinkUsage);
                            if (lo..=hi).contains(&u) && !d.flags_on.contains(&key) {
                                d.flags_on.push(key);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    /// On Linux the kernel's hid-battery driver and `power` cover UPSes; nothing is read here.
    pub fn raw() -> Vec<super::RawDevice> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(page: u16, usage: u16, link: u16, value: f64) -> Field {
        Field { page, usage, link_page: POWER, link_usage: link, value, raw: value as i64, exp: 0 }
    }

    #[test]
    fn reads_a_typical_ups() {
        let d = RawDevice {
            product: "GXT-1500".into(),
            fields: vec![
                f(BATTERY, 0x66, BATTERY_COLL, 87.0),
                f(BATTERY, 0x68, BATTERY_COLL, 1380.0),
                f(POWER, 0x35, OUTPUT, 24.0),
                f(POWER, 0x44, 0x10, 900.0),
                f(POWER, 0x30, INPUT, 121.0),
                f(POWER, 0x30, OUTPUT, 120.0),
            ],
            flags_all: vec![(BATTERY, 0xD0, 0x02), (BATTERY, 0x44, 0x02), (BATTERY, 0x4B, 0x02)],
            flags_on: vec![(BATTERY, 0xD0, 0x02), (BATTERY, 0x44, 0x02)],
            ..Default::default()
        };
        let u = interpret(&d);
        assert_eq!(u.charge, Some(87.0));
        assert_eq!(u.runtime, Some(1380.0));
        assert_eq!(u.load, Some(24.0));
        assert_eq!(u.power_w, Some(216.0));
        // a Liebert's 120.3 V, reported as 1203 with a wrong exponent
        let mut d3 = d.clone();
        d3.fields.push(Field { page: POWER, usage: 0x30, link_page: POWER, link_usage: BATTERY_COLL, value: 2770.0, raw: 277, exp: 1 });
        d3.fields.push(Field { page: POWER, usage: 0x40, link_page: POWER, link_usage: BATTERY_COLL, value: 2.4e8, raw: 24, exp: 7 });
        assert_eq!(interpret(&d3).battery_v, Some(27.7));
        assert_eq!((u.input_v, u.output_v), (Some(121.0), Some(120.0)));
        assert!(!u.on_battery && u.charging && !u.replace_battery);
        // mains lost
        let mut d2 = d.clone();
        d2.flags_on.clear();
        assert!(interpret(&d2).on_battery);
    }
}
