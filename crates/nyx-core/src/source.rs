//! Raw readings from the OS. Windows reads the kernel directly: one `NtQuerySystemInformation` call returns
//! every process with its CPU time, private working set, I/O and thread states, so Nyx never has to open
//! each process every second. Linux reads /proc through sysinfo.

use crate::sampler::CpuStatic;

#[derive(Clone, Debug, Default)]
pub struct Fast {
    pub total: f32,
    pub cores: Vec<f32>,
    pub mem_total: u64,
    pub mem_used: u64,
    pub mem_avail: u64,
}

#[derive(Clone, Debug, Default)]
pub struct RawProc {
    pub pid: u32,
    pub parent: Option<u32>,
    pub name: String,
    pub exe: String,
    pub cpu: f32,
    pub mem: u64,
    pub disk: f64,
    pub suspended: bool,
    pub threads: u32,
    pub start_time: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Slow {
    pub procs: Vec<RawProc>,
    pub mhz: u64,
    pub uptime: u64,
}

pub use imp::Source;

#[cfg(all(windows, target_pointer_width = "64"))]
mod imp {
    use super::{CpuStatic, Fast, RawProc, Slow};
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
    }
    #[link(name = "powrprof")]
    unsafe extern "system" {
        fn CallNtPowerInformation(level: i32, inb: *const c_void, inl: u32, outb: *mut c_void, outl: u32) -> i32;
    }

    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: u32 = 8;
    const SYSTEM_PAGEFILE_INFORMATION: u32 = 18;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;

    #[repr(C)]
    struct UnicodeString {
        len: u16,
        max: u16,
        buf: *const u16,
    }

    #[repr(C)]
    struct SysProc {
        next: u32,
        threads: u32,
        private_ws: i64,
        hard_faults: u32,
        threads_hwm: u32,
        cycle_time: u64,
        create_time: i64,
        user_time: i64,
        kernel_time: i64,
        image_name: UnicodeString,
        base_priority: i32,
        pid: usize,
        parent: usize,
        handles: u32,
        session: u32,
        key: usize,
        peak_vsize: usize,
        vsize: usize,
        page_faults: u32,
        peak_ws: usize,
        ws: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_nonpaged: usize,
        quota_nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
        private_pages: usize,
        read_ops: i64,
        write_ops: i64,
        other_ops: i64,
        read_bytes: i64,
        write_bytes: i64,
        other_bytes: i64,
    }
    #[repr(C)]
    struct SysThread {
        kernel_time: i64,
        user_time: i64,
        create_time: i64,
        wait_time: u32,
        start: usize,
        client: [usize; 2],
        priority: i32,
        base_priority: i32,
        switches: u32,
        state: u32,
        wait_reason: u32,
    }
    const _: () = assert!(std::mem::size_of::<SysProc>() == 256);
    const _: () = assert!(std::mem::size_of::<SysThread>() == 80);

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CpuPerf {
        idle: i64,
        kernel: i64,
        user: i64,
        dpc: i64,
        interrupt: i64,
        count: u32,
        _pad: u32,
    }

    #[repr(C)]
    struct PageFile {
        next: u32,
        total: u32,
        in_use: u32,
        peak: u32,
        name: UnicodeString,
    }

    struct Prev {
        cpu_time: i64,
        io: i64,
        create: i64,
    }

    pub struct Source {
        buf: Vec<u64>, // u64 keeps the kernel's structures 8-byte aligned
        cores_prev: Vec<CpuPerf>,
        procs_prev: HashMap<u32, Prev>,
        procs_at: Instant,
        exe: HashMap<u32, (i64, String)>,
        logical: usize,
        page: u64,
    }

    fn query(class: u32, buf: &mut Vec<u64>) -> Option<usize> {
        loop {
            let mut ret = 0u32;
            let bytes = (buf.len() * 8) as u32;
            let st = unsafe { NtQuerySystemInformation(class, buf.as_mut_ptr().cast(), bytes, &mut ret) };
            if st == STATUS_INFO_LENGTH_MISMATCH {
                let need = (ret as usize).max(buf.len() * 8 * 2) + 64 * 1024;
                buf.resize(need / 8 + 1, 0);
                continue;
            }
            return (st >= 0).then_some(ret as usize);
        }
    }

    fn exe_path(pid: u32) -> String {
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) };
        unsafe { CloseHandle(h) };
        if ok == 0 { String::new() } else { String::from_utf16_lossy(&buf[..len as usize]) }
    }

    impl Source {
        pub fn new(cpu: &CpuStatic) -> Self {
            let mut s = Self {
                buf: vec![0; 128 * 1024],
                cores_prev: Vec::new(),
                procs_prev: HashMap::new(),
                procs_at: Instant::now(),
                exe: HashMap::new(),
                logical: cpu.logical.max(1),
                page: 4096,
            };
            s.fast();
            s.slow();
            s
        }

        pub fn fast(&mut self) -> Fast {
            let mut f = Fast::default();
            let mut perf = vec![CpuPerf::default(); self.logical];
            let mut ret = 0u32;
            let bytes = (perf.len() * std::mem::size_of::<CpuPerf>()) as u32;
            if unsafe { NtQuerySystemInformation(SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION, perf.as_mut_ptr().cast(), bytes, &mut ret) } >= 0 {
                if self.cores_prev.len() == perf.len() {
                    let (mut busy_all, mut total_all) = (0i64, 0i64);
                    for (a, b) in perf.iter().zip(&self.cores_prev) {
                        let idle = a.idle - b.idle;
                        let total = (a.kernel - b.kernel) + (a.user - b.user); // kernel time includes idle
                        let busy = (total - idle).max(0);
                        busy_all += busy;
                        total_all += total;
                        f.cores.push(if total > 0 { busy as f32 / total as f32 * 100.0 } else { 0.0 });
                    }
                    f.total = if total_all > 0 { busy_all as f32 / total_all as f32 * 100.0 } else { 0.0 };
                }
                self.cores_prev = perf;
            }
            let mut ms: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
            ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if unsafe { GlobalMemoryStatusEx(&mut ms) } != 0 {
                f.mem_total = ms.ullTotalPhys;
                f.mem_avail = ms.ullAvailPhys;
                f.mem_used = ms.ullTotalPhys - ms.ullAvailPhys;
            }
            f
        }

        pub fn swap(&mut self) -> (u64, u64) {
            let mut buf = vec![0u64; 512];
            let Some(len) = query(SYSTEM_PAGEFILE_INFORMATION, &mut buf) else { return (0, 0) };
            let (mut total, mut used, mut off) = (0u64, 0u64, 0usize);
            let base = buf.as_ptr() as *const u8;
            while len > 0 && off + std::mem::size_of::<PageFile>() <= len {
                let pf = unsafe { &*(base.add(off) as *const PageFile) };
                total += pf.total as u64 * self.page;
                used += pf.in_use as u64 * self.page;
                if pf.next == 0 {
                    break;
                }
                off += pf.next as usize;
            }
            (total, used)
        }

        pub fn slow(&mut self) -> Slow {
            let mut out = Slow::default();
            let now = Instant::now();
            let wall = now.duration_since(self.procs_at).as_secs_f64().max(1e-3);
            self.procs_at = now;
            let Some(len) = query(SYSTEM_PROCESS_INFORMATION, &mut self.buf) else { return out };
            let base = self.buf.as_ptr() as *const u8;
            let mut off = 0usize;
            let mut next_prev = HashMap::with_capacity(self.procs_prev.len() + 16);
            let mut alive = HashMap::with_capacity(self.exe.len() + 16);
            loop {
                if off + std::mem::size_of::<SysProc>() > len {
                    break;
                }
                let p = unsafe { &*(base.add(off) as *const SysProc) };
                let pid = p.pid as u32;
                if pid != 0 {
                    let name = if p.image_name.buf.is_null() {
                        String::new()
                    } else {
                        let s = unsafe { std::slice::from_raw_parts(p.image_name.buf, p.image_name.len as usize / 2) };
                        String::from_utf16_lossy(s)
                    };
                    let cpu_time = p.kernel_time + p.user_time;
                    let io = p.read_bytes + p.write_bytes;
                    let prev = self.procs_prev.get(&pid).filter(|x| x.create == p.create_time);
                    let cpu = prev.map(|x| (cpu_time - x.cpu_time).max(0) as f64 / 1e7 / wall / self.logical as f64 * 100.0).unwrap_or(0.0);
                    let disk = prev.map(|x| (io - x.io).max(0) as f64 / wall).unwrap_or(0.0);
                    next_prev.insert(pid, Prev { cpu_time, io, create: p.create_time });
                    // suspended: every thread is waiting with the "Suspended" wait reason (5)
                    let threads = unsafe { std::slice::from_raw_parts(base.add(off + 256) as *const SysThread, p.threads as usize) };
                    let suspended = !threads.is_empty() && threads.iter().all(|t| t.state == 5 && t.wait_reason == 5);
                    let exe = match self.exe.get(&pid) {
                        Some((ct, path)) if *ct == p.create_time => path.clone(),
                        _ => exe_path(pid),
                    };
                    alive.insert(pid, (p.create_time, exe.clone()));
                    out.procs.push(RawProc {
                        pid,
                        parent: (p.parent != 0).then_some(p.parent as u32),
                        name: if pid == 4 && name.is_empty() { "System".into() } else { name },
                        exe,
                        cpu: cpu as f32,
                        mem: p.private_ws.max(0) as u64,
                        disk,
                        suspended,
                        threads: p.threads,
                        start_time: if p.create_time > 0 { (p.create_time / 10_000_000 - 11_644_473_600).max(0) as u64 } else { 0 },
                    });
                }
                if p.next == 0 {
                    break;
                }
                off += p.next as usize;
            }
            self.procs_prev = next_prev;
            self.exe = alive;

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
            let mut ppi = vec![Ppi::default(); self.logical];
            let size = (ppi.len() * std::mem::size_of::<Ppi>()) as u32;
            if unsafe { CallNtPowerInformation(11, std::ptr::null(), 0, ppi.as_mut_ptr().cast(), size) } == 0 {
                out.mhz = ppi.iter().map(|p| p.current_mhz as u64).max().unwrap_or(0);
            }
            out.uptime = unsafe { GetTickCount64() } / 1000;
            out
        }
    }
}

#[cfg(not(all(windows, target_pointer_width = "64")))]
mod imp {
    use super::{CpuStatic, Fast, RawProc, Slow};
    use sysinfo::{CpuRefreshKind, MemoryRefreshKind, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, RefreshKind, System, UpdateKind};

    pub struct Source {
        sys: System,
        logical: f32,
    }

    impl Source {
        pub fn new(cpu: &CpuStatic) -> Self {
            let sys = System::new_with_specifics(
                RefreshKind::nothing().with_cpu(CpuRefreshKind::everything()).with_memory(MemoryRefreshKind::everything()),
            )
            .expect("sysinfo is unavailable on this system");
            Self { sys, logical: cpu.logical.max(1) as f32 }
        }

        pub fn fast(&mut self) -> Fast {
            self.sys.refresh_cpu_usage();
            self.sys.refresh_memory();
            Fast {
                total: self.sys.global_cpu_usage(),
                cores: self.sys.cpus().iter().map(|c| c.usage()).collect(),
                mem_total: self.sys.total_memory(),
                mem_used: self.sys.used_memory(),
                mem_avail: self.sys.available_memory(),
            }
        }

        pub fn swap(&mut self) -> (u64, u64) {
            (self.sys.total_swap(), self.sys.used_swap())
        }

        pub fn slow(&mut self) -> Slow {
            self.sys.refresh_cpu_frequency();
            self.sys.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing().with_cpu().with_memory().with_disk_usage().with_exe(UpdateKind::OnlyIfNotSet),
            );
            let procs = self
                .sys
                .processes()
                .values()
                .filter(|p| p.thread_kind().is_none())
                .map(|p| {
                    let du = p.disk_usage();
                    RawProc {
                        pid: p.pid().as_u32(),
                        parent: p.parent().map(|x| x.as_u32()),
                        name: p.name().to_string_lossy().into_owned(),
                        exe: p.exe().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default(),
                        cpu: p.cpu_usage() / self.logical,
                        mem: p.memory(),
                        disk: (du.read_bytes + du.written_bytes) as f64,
                        suspended: p.status() == ProcessStatus::Stop,
                        threads: 0,
                        start_time: p.start_time(),
                    }
                })
                .collect();
            Slow { procs, mhz: self.sys.cpus().first().map(|c| c.frequency()).unwrap_or(0), uptime: System::uptime().unwrap_or(0) }
        }
    }
}
