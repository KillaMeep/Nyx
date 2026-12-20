use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use sysinfo::{CpuRefreshKind, RefreshKind, System};

use crate::history::{Series, clock};
use crate::platform::{OsExtra, os_extra};
use crate::disk::{DiskInfo, DiskReading, Disks};
use crate::gpu::{DeviceInfo, DeviceProc, DeviceReading, Devices};
use crate::net::{Adapter, Conn, NetReading, Network};
use crate::source::Source;
use crate::system::{Service, StartupApp};

/// CPU and memory are sampled four times a second; processes once a second.
pub const FAST_HZ: f64 = 4.0;
pub const SLOW_HZ: f64 = 1.0;
const FAST_HIST: usize = 272; // 68 s: 60 s on screen plus lead-in for smoothing
const SLOW_HIST: usize = 64;

#[derive(Clone, Debug, Default)]
pub struct CpuStatic {
    pub brand: String,
    pub physical: usize,
    pub logical: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ProcStatus {
    #[default]
    Running,
    Suspended,
}

#[derive(Clone, Debug, Default)]
pub struct ProcInfo {
    pub pid: u32,
    pub parent: Option<u32>,
    pub name: String,
    pub exe: String,
    /// Percent of all logical processors, as Task Manager reports it.
    pub cpu: f32,
    /// Private working set on Windows (what Task Manager shows), resident memory on Linux.
    pub mem: u64,
    /// Bytes per second read plus written.
    pub disk: f64,
    /// Bytes per second received plus sent over the network (0 when not known; see `State::net_known`).
    pub net: f64,
    pub status: ProcStatus,
    pub threads: u32,
    pub start_time: u64,
}

#[derive(Clone, Debug, Default)]
pub struct MemDetails {
    pub total: u64,
    pub used: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub extra: OsExtra,
}

pub struct State {
    pub cpu: CpuStatic,
    pub cpu_total: Series,
    pub cores: Vec<Series>,
    pub cpu_mhz: u64,
    /// CPU temperature and fans (see `sensors`), and whether they can be read
    pub temps: crate::sensors::Reading,
    pub cpu_temp: Series,
    pub sensor_status: crate::sensors::Status,
    /// set by the UI after installing the driver, so the sampler looks again
    pub sensor_retry: bool,
    pub mem_used: Series,
    pub mem: MemDetails,
    pub procs: Vec<ProcInfo>,
    /// Increments every time `procs` is replaced, so the UI only rebuilds its table when needed.
    pub proc_gen: u64,
    /// whether the processes' network figures are measured (on Windows only with administrator rights)
    pub net_known: bool,
    pub proc_hist: HashMap<u32, ProcHist>,
    /// Processes Nyx suspended itself; the OS state is read as well.
    pub suspended: HashSet<u32>,
    pub uptime: u64,
    /// fixed hardware facts, read once when sampling starts
    pub hw: crate::hwinfo::HwInfo,
    /// per adapter, in the order of `nets`; read on the Network page
    pub net_detail: Vec<crate::netinfo::NetDetail>,
    /// processes with a visible window (Windows), mapped to one of their windows; read on the Processes page
    pub windowed: HashMap<u32, isize>,

    /// The page the UI shows; detail that only one page needs is read only while it is visible.
    pub view: View,
    pub gpus: Vec<GpuState>,
    /// Increments when per-process device use is replaced.
    pub gpu_gen: u64,
    pub disks: Vec<DiskState>,
    /// Increments when the disk list or its volumes change.
    pub disk_gen: u64,
    /// Bytes per second read plus written across all disks.
    pub disk_total: Series,
    pub nets: Vec<NetState>,
    /// Bytes per second received plus sent across all adapters.
    pub net_total: Series,
    pub net_gen: u64,
    pub conns: Vec<Conn>,
    pub conn_gen: u64,
    pub startup: Vec<StartupApp>,
    pub services: Vec<Service>,
    /// Increments when startup apps or services are re-read; set sys_dirty to ask for a re-read now.
    pub sys_gen: u64,
    pub sys_dirty: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum View {
    #[default]
    Processes,
    Cpu,
    Memory,
    Gpu,
    Disk,
    Network,
    Startup,
    Services,
    Other,
}

/// One process's recent history, for the graphs beside the process table.
pub struct ProcHist {
    pub cpu: Series,
    pub mem: Series,
    /// bytes a second read and written
    pub disk: Series,
    /// its busiest GPU engine, percent
    pub gpu: Series,
}

impl ProcHist {
    fn new() -> Self {
        Self { cpu: Series::new(SLOW_HIST), mem: Series::new(SLOW_HIST), disk: Series::new(SLOW_HIST), gpu: Series::new(SLOW_HIST) }
    }
}

pub struct GpuState {
    pub info: DeviceInfo,
    /// The busiest engine, which is what "utilization" means for a GPU.
    pub util: Series,
    pub engines: Vec<Series>,
    pub dedicated: Series,
    pub shared: Series,
    pub temperature: Series,
    pub power: Series,
    pub last: DeviceReading,
    pub procs: Vec<DeviceProc>,
}

pub struct DiskState {
    pub info: DiskInfo,
    pub read: Series,
    pub write: Series,
    pub active: Series,
    pub last: DiskReading,
}

impl DiskState {
    fn new(info: &DiskInfo) -> Self {
        Self { info: info.clone(), read: Series::new(FAST_HIST), write: Series::new(FAST_HIST), active: Series::new(FAST_HIST), last: DiskReading::default() }
    }
}

pub struct NetState {
    pub info: Adapter,
    pub rx: Series,
    pub tx: Series,
    pub last: NetReading,
}

pub struct Sampler {
    state: Arc<Mutex<State>>,
}

fn cpu_static() -> CpuStatic {
    let sys = System::new_with_specifics(RefreshKind::nothing().with_cpu(CpuRefreshKind::nothing()));
    let (brand, logical) = match &sys {
        Ok(s) => (s.cpus().first().map(|c| c.brand().trim().to_string()).unwrap_or_default(), s.cpus().len().max(1)),
        Err(_) => (String::new(), thread::available_parallelism().map(|n| n.get()).unwrap_or(1)),
    };
    CpuStatic { brand, physical: System::physical_core_count().unwrap_or(logical), logical }
}

impl Sampler {
    pub fn start() -> Self {
        let cpu = cpu_static();
        let logical = cpu.logical;
        let source = Source::new(&cpu);
        let state = Arc::new(Mutex::new(State {
            cpu,
            cpu_total: Series::new(FAST_HIST),
            cores: (0..logical).map(|_| Series::new(FAST_HIST)).collect(),
            cpu_mhz: 0,
            mem_used: Series::new(FAST_HIST),
            mem: MemDetails::default(),
            procs: Vec::new(),
            proc_gen: 0,
            proc_hist: HashMap::new(),
            suspended: HashSet::new(),
            uptime: 0,
            hw: Default::default(),
            net_detail: Vec::new(),
            windowed: HashMap::new(),
            view: View::Processes,
            gpus: Vec::new(),
            gpu_gen: 0,
            disks: Vec::new(),
            disk_gen: 0,
            disk_total: Series::new(FAST_HIST),
            nets: Vec::new(),
            net_total: Series::new(SLOW_HIST),
            net_gen: 0,
            conns: Vec::new(),
            conn_gen: 0,
            startup: Vec::new(),
            services: Vec::new(),
            sys_gen: 0,
            sys_dirty: true,
            net_known: false,
            temps: Default::default(),
            cpu_temp: Series::new(SLOW_HIST),
            sensor_status: crate::sensors::Status::Unsupported,
            sensor_retry: false,
        }));
        let shared = state.clone();
        thread::Builder::new()
            .name("nyx-sampler".into())
            .spawn(move || run(source, shared))
            .expect("spawn sampler thread");
        Self { state }
    }

    /// A handle to the shared state that does not borrow the sampler.
    pub fn shared(&self) -> Arc<Mutex<State>> {
        self.state.clone()
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn run(mut src: Source, state: Arc<Mutex<State>>) {
    // these hold OS handles, so they are created on this thread
    let mut devices = Devices::new();
    let mut disks = Disks::new();
    let mut net = Network::new();
    let mut net_procs = crate::netprocs::NetProcs::new();
    let mut sensors = crate::sensors::Sensors::new();
    let mut details: HashMap<String, (String, String)> = HashMap::new();
    {
        let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
        s.gpus = devices
            .info
            .iter()
            .map(|i| GpuState {
                engines: i.engines.iter().map(|_| Series::new(FAST_HIST)).collect(),
                info: i.clone(),
                util: Series::new(FAST_HIST),
                dedicated: Series::new(FAST_HIST),
                shared: Series::new(FAST_HIST),
                temperature: Series::new(FAST_HIST),
                power: Series::new(FAST_HIST),
                last: DeviceReading::default(),
                procs: Vec::new(),
            })
            .collect();
        s.disks = disks
            .info
            .iter()
            .map(DiskState::new)
            .collect();
        s.disk_gen += 1;
    }
    {
        let hw = crate::hwinfo::read();
        state.lock().unwrap_or_else(|e| e.into_inner()).hw = hw;
    }
    let fast = Duration::from_secs_f64(1.0 / FAST_HZ);
    let per_slow = (FAST_HZ / SLOW_HZ).round() as u64;
    let mut tick: u64 = 0;
    let mut net_detail_tick: u64 = 0;
    let mut next = Instant::now() + fast;
    thread::sleep(fast);
    loop {
        let f = src.fast();
        // each engine query costs the driver ~0.1 ms, so engines are read 4x a second only on the GPU page
        let on_gpu = state.lock().map(|s| s.view == View::Gpu).unwrap_or(false);
        let gr = if on_gpu || tick % per_slow == 0 { devices.read() } else { Vec::new() };
        let dr = disks.read();
        let t = clock();
        {
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            s.cpu_total.push(t, f.total);
            for (series, v) in s.cores.iter_mut().zip(&f.cores) {
                series.push(t, *v);
            }
            s.mem.total = f.mem_total;
            s.mem.used = f.mem_used;
            s.mem.available = f.mem_avail;
            s.mem_used.push(t, f.mem_used as f32);
            for (g, r) in s.gpus.iter_mut().zip(gr) {
                g.util.push(t, r.engines.iter().copied().fold(0.0, f32::max));
                for (e, v) in g.engines.iter_mut().zip(&r.engines) {
                    e.push(t, *v);
                }
                g.dedicated.push(t, r.dedicated_used as f32);
                g.shared.push(t, r.shared_used as f32);
                if let Some(v) = r.temperature {
                    g.temperature.push(t, v);
                }
                if let Some(v) = r.power_pct.or(r.power_watts) {
                    g.power.push(t, v);
                }
                g.last = r;
            }
            let total: f64 = dr.iter().map(|r| r.read_bps + r.write_bps).sum();
            s.disk_total.push(t, total as f32);
            for (d, r) in s.disks.iter_mut().zip(dr) {
                d.read.push(t, r.read_bps as f32);
                d.write.push(t, r.write_bps as f32);
                d.active.push(t, r.active);
                d.last = r;
            }
        }

        if tick % per_slow == 0 {
            let slow = src.slow();
            let net_rates = net_procs.sample();
            let temps = sensors.read();
            let (swap_total, swap_used) = src.swap();
            let extra = os_extra();
            let extra_perf = extra.perf_pct;
            let t = clock();
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            let alive: HashSet<u32> = slow.procs.iter().map(|p| p.pid).collect();
            s.proc_hist.retain(|pid, _| alive.contains(pid));
            s.suspended.retain(|pid| alive.contains(pid));
            let procs: Vec<ProcInfo> = slow
                .procs
                .into_iter()
                .map(|p| ProcInfo {
                    status: if p.suspended || s.suspended.contains(&p.pid) { ProcStatus::Suspended } else { ProcStatus::Running },
                    pid: p.pid,
                    parent: p.parent,
                    name: p.name,
                    exe: p.exe,
                    cpu: p.cpu,
                    mem: p.mem,
                    disk: p.disk,
                    net: net_rates.get(&p.pid).map(|r| r.0 + r.1).unwrap_or(0.0),
                    threads: p.threads,
                    start_time: p.start_time,
                })
                .collect();
            // each process's busiest engine on any GPU, from the latest GPU sample
            let mut gpu: HashMap<u32, f32> = HashMap::new();
            for g in &s.gpus {
                for p in &g.procs {
                    let v = p.engines.iter().copied().fold(0.0f32, f32::max);
                    let e = gpu.entry(p.pid).or_insert(0.0);
                    *e = e.max(v);
                }
            }
            for p in &procs {
                let h = s.proc_hist.entry(p.pid).or_insert_with(ProcHist::new);
                h.cpu.push(t, p.cpu);
                h.mem.push(t, p.mem as f32);
                h.disk.push(t, p.disk as f32);
                h.gpu.push(t, gpu.get(&p.pid).copied().unwrap_or(0.0));
            }
            s.procs = procs;
            s.proc_gen += 1;
            s.net_known = net_procs.available();
            if std::mem::take(&mut s.sensor_retry) {
                drop(s);
                sensors = crate::sensors::Sensors::new();
                s = state.lock().unwrap_or_else(|e| e.into_inner());
            }
            s.sensor_status = sensors.status();
            if let Some(t) = temps.cpu {
                s.cpu_temp.push(clock(), t);
            }
            s.temps = temps;
            s.mem.extra = extra;
            s.mem.swap_total = swap_total;
            s.mem.swap_used = swap_used;
            // the real speed is the base speed scaled by how hard the processors are running, as Task Manager shows it
            s.cpu_mhz = match (s.hw.base_mhz, extra_perf) {
                (Some(b), Some(p)) => (b as f64 * p / 100.0) as u64,
                _ => slow.mhz,
            };
            s.uptime = slow.uptime;
            let view = s.view;
            let start_times: Vec<(u32, u64)> = if view == View::Gpu || view == View::Processes { s.procs.iter().map(|p| (p.pid, p.start_time)).collect() } else { Vec::new() };
            let want_sys = s.sys_dirty || ((view == View::Startup || view == View::Services) && tick % (per_slow * 3) == 0);
            s.sys_dirty = false;
            drop(s);

            // network: adapters at 1 Hz always (for the sidebar); connections only on the Network page
            let relisted = net.maybe_relist();
            let nr = net.read();
            let conns = (view == View::Network).then(|| net.connections());
            // gateway, DNS, Wi-Fi and totals change slowly; read them every few seconds on the Network page
            let ndet = (view == View::Network && (net_detail_tick % 3 == 0 || relisted)).then(|| {
                net.adapters.iter().map(|a| crate::netinfo::details(&a.name, &a.description, a.kind == "Wi-Fi")).collect::<Vec<_>>()
            });
            net_detail_tick = if view == View::Network { net_detail_tick + 1 } else { 0 };
            let gprocs = (view == View::Gpu || view == View::Processes).then(|| devices.processes(&start_times));
            let windowed = (view == View::Processes).then(crate::appinfo::windowed);
            let vols = disks.poll();
            let sys = want_sys.then(|| {
                // start types and descriptions cost an open per service, so they are read once and kept
                let fresh = crate::system::services(details.is_empty());
                if details.is_empty() {
                    details = fresh.iter().map(|x| (x.name.clone(), (x.start.clone(), x.description.clone()))).collect();
                }
                let services: Vec<Service> = fresh
                    .into_iter()
                    .map(|mut x| {
                        if let Some((st, d)) = details.get(&x.name) {
                            x.start = st.clone();
                            x.description = d.clone();
                        }
                        x
                    })
                    .collect();
                (crate::system::startup_apps(), services)
            });

            let t = clock();
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            if relisted || s.nets.len() != net.adapters.len() {
                s.nets = net.adapters.iter().map(|a| NetState { info: a.clone(), rx: Series::new(SLOW_HIST), tx: Series::new(SLOW_HIST), last: NetReading::default() }).collect();
                s.net_gen += 1;
            }
            let total: f64 = nr.iter().map(|r| r.rx + r.tx).sum();
            s.net_total.push(t, total as f32);
            for (n, r) in s.nets.iter_mut().zip(nr) {
                n.rx.push(t, r.rx as f32);
                n.tx.push(t, r.tx as f32);
                n.last = r;
            }
            if let Some(d) = ndet {
                s.net_detail = d;
            }
            if let Some(c) = conns {
                s.conns = c;
                s.conn_gen += 1;
            }
            if let Some(w) = windowed {
                s.windowed = w;
            }
            if let Some(g) = gprocs {
                for (gs, list) in s.gpus.iter_mut().zip(g) {
                    gs.procs = list;
                }
                s.gpu_gen += 1;
            }
            if vols {
                // a disk that is still there keeps its history
                let mut old = std::mem::take(&mut s.disks);
                for i in &disks.info {
                    let mut d = match old.iter().position(|d| d.info.id == i.id) {
                        Some(p) => old.swap_remove(p),
                        None => DiskState::new(i),
                    };
                    d.info = i.clone();
                    s.disks.push(d);
                }
                s.disk_gen += 1;
            }
            if let Some((st, sv)) = sys {
                s.startup = st;
                s.services = sv;
                s.sys_gen += 1;
            }
        }

        tick += 1;
        let now = Instant::now();
        if next > now {
            thread::sleep(next - now);
            next += fast;
        } else {
            next = now + fast; // fell behind (machine asleep or overloaded): resync instead of bursting
        }
    }
}
