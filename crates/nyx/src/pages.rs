//! GPU, Disks, Network, Startup apps and Services pages, plus their sidebar entries.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use nyx_core::gpu::{DeviceKind, EngineKind};
use nyx_core::system::{ServiceAction, StartupApp};
use nyx_core::{State, View};
use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};

use crate::chart::{Bound, Line, Opts};
use crate::{
    App, AppWindow, BatteryCard, ConnRow, CoreGroup, CoreLane, DiskTile, HeatRow, PowerPlan, ProblemKind, ProblemRow, MemSeg, Insight, DevTab, EngineRow, GpuProcRow, Live, MIB, ServiceRow, StartupRow, Stat, TopRow, VolRow, duration_text, gb, hue_color, mem_text, rgba, stats, sync,
    themes::{self, pal},
};

/// Chart ids used by these pages (see the `charts` comment in theme.slint).
pub const SIDE_GPU: usize = 7;
pub const SIDE_DISK: usize = 8;
pub const SIDE_NET: usize = 9;
const GPU_MAIN: usize = 10;
const GPU_POWER: usize = 13;
const DISK_MAIN: usize = 14;
const DISK_ACTIVE: usize = 15;
const NET_MAIN: usize = 16;
const OV_CPU: usize = 17;
const OV_MEM: usize = 18;
const OV_GPU: usize = 19;
const OV_DISK: usize = 20;
const OV_NET: usize = 21;
/// The small graphs in the Disks mosaic, one per disk (the first eight disks).
const DISK_TILE: usize = 22;
const DISK_TILES: usize = 8;
/// The selected process's disk and GPU graphs (its CPU and memory ones are 4 and 5).
pub const PROC_DISK: usize = 6;
pub const PROC_GPU: usize = DISK_TILE + DISK_TILES;
/// The sparklines in the per-core view, one per logical processor (the first 64).
pub const CORE_SPARK: usize = PROC_GPU + 1;
pub const CORE_SPARKS: usize = 64;
pub const LAST_CHART: usize = CORE_SPARK + CORE_SPARKS - 1;

/// A disk that is struggling can take seconds to answer, so it is asked on a short-lived thread.
struct HealthCheck {
    asked: f64,
    /// the last answer, until the next one is in
    last: Option<nyx_core::disk::Health>,
    coming: Option<std::sync::mpsc::Receiver<nyx_core::disk::Health>>,
}

pub struct PageModels {
    gpu_devs: Rc<VecModel<DevTab>>,
    gpu_engines: Rc<VecModel<EngineRow>>,
    gpu_procs: Rc<VecModel<GpuProcRow>>,
    disk_devs: Rc<VecModel<DevTab>>,
    disk_tiles: Rc<VecModel<DiskTile>>,
    disk_health: Rc<VecModel<Stat>>,
    gpu_util_stats: Rc<VecModel<Stat>>,
    scan_parts: Rc<VecModel<MemSeg>>,
    scan_top: Rc<VecModel<Stat>>,
    /// each disk's health, by disk id
    health: HashMap<String, HealthCheck>,
    /// the ids of the disks last shown, to notice one being connected or removed
    disk_ids: Vec<String>,
    /// the running or finished space scan: the volume and its progress
    pub scan: Option<(String, Arc<nyx_core::scan::Scan>)>,
    disk_vols: Rc<VecModel<VolRow>>,
    disk_stats: Rc<VecModel<Stat>>,
    net_devs: Rc<VecModel<DevTab>>,
    net_stats: Rc<VecModel<Stat>>,
    net_conn: Rc<VecModel<Stat>>,
    net_addr: Rc<VecModel<Stat>>,
    net_traffic: Rc<VecModel<Stat>>,
    pub speed: nyx_core::speedtest::Shared,
    /// the Power page's latest reading, filled by a short-lived thread (the battery queries can
    /// take a few milliseconds, too long for a frame)
    power: Arc<Mutex<Option<(Vec<nyx_core::power::Battery>, Vec<nyx_core::power::Plan>)>>>,
    power_at: f64,
    /// the Recent problems page: the last reading, its time, and the filter it was shown with
    problems: Arc<Mutex<Option<Vec<nyx_core::problems::Problem>>>>,
    problem_list: Vec<nyx_core::problems::Problem>,
    problems_at: f64,
    problems_shown: (i32, u64),
    last_speed: u64,
    pub upd: nyx_core::update::Shared,
    last_upd: u64,
    /// the version already announced in a toast
    told: String,
    conns: Rc<VecModel<ConnRow>>,
    startup: Rc<VecModel<StartupRow>>,
    services: Rc<VecModel<ServiceRow>>,
    ov_top_cpu: Rc<VecModel<TopRow>>,
    /// the order of the busiest-programs lists, kept steady
    busy: Busy,
    ov_top_mem: Rc<VecModel<TopRow>>,
    ov_sys: Rc<VecModel<Stat>>,
    ov_insights: Rc<VecModel<Insight>>,
    /// (device, engine) pairs the user hid from the chart
    pub hidden: HashSet<(usize, usize)>,
    pub conn_query: String,
    pub svc_query: String,
    pub startup_list: Vec<StartupApp>,
    last_gpu_gen: u64,
    gpu_clock_max: u32,
    last_conn: (u64, i32, String),
    last_sys: (u64, String),
    last_text: f64,
    gpu_sel: i32,
    /// the GPU the sidebar and Overview show: the busiest one, kept until another is clearly busier
    gpu_main: usize,
    disk_sel: i32,
    net_sel: i32,
}

impl PageModels {
    pub fn new(live: &Live) -> Self {
        let m = Self {
            gpu_devs: Rc::new(VecModel::default()),
            gpu_engines: Rc::new(VecModel::default()),
            gpu_procs: Rc::new(VecModel::default()),
            disk_devs: Rc::new(VecModel::default()),
        disk_tiles: Rc::new(VecModel::default()),
        disk_health: Rc::new(VecModel::default()),
        gpu_util_stats: Rc::new(VecModel::default()),
        scan_parts: Rc::new(VecModel::default()),
        scan_top: Rc::new(VecModel::default()),
        health: HashMap::new(),
            disk_ids: Vec::new(),
        scan: None,
            disk_vols: Rc::new(VecModel::default()),
            disk_stats: Rc::new(VecModel::default()),
            net_devs: Rc::new(VecModel::default()),
            net_stats: Rc::new(VecModel::default()),
            net_conn: Rc::new(VecModel::default()),
            net_addr: Rc::new(VecModel::default()),
            net_traffic: Rc::new(VecModel::default()),
            speed: Default::default(),
            power: Default::default(),
            power_at: -10.0,
            problems: Default::default(),
            problem_list: Vec::new(),
            problems_at: -1000.0,
            problems_shown: (-2, 0),
            last_speed: u64::MAX,
            upd: Default::default(),
            last_upd: u64::MAX,
            told: String::new(),
            conns: Rc::new(VecModel::default()),
            startup: Rc::new(VecModel::default()),
            services: Rc::new(VecModel::default()),
            ov_top_cpu: Rc::new(VecModel::default()),
            busy: Busy::default(),
            ov_top_mem: Rc::new(VecModel::default()),
            ov_sys: Rc::new(VecModel::default()),
            ov_insights: Rc::new(VecModel::default()),
            hidden: HashSet::new(),
            conn_query: String::new(),
            svc_query: String::new(),
            startup_list: Vec::new(),
            last_gpu_gen: u64::MAX,
            gpu_clock_max: 0,
            last_conn: (u64::MAX, -1, String::new()),
            last_sys: (u64::MAX, String::new()),
            last_text: -1.0,
            gpu_sel: -1,
            gpu_main: 0,
            disk_sel: -1,
            net_sel: -1,
        };
        live.set_gpu_devs(m.gpu_devs.clone().into());
        live.set_gpu_engines(m.gpu_engines.clone().into());
        live.set_gpu_procs(m.gpu_procs.clone().into());
        live.set_disk_devs(m.disk_devs.clone().into());
        live.set_disk_tiles(m.disk_tiles.clone().into());
        live.set_disk_health(m.disk_health.clone().into());
        live.set_gpu_util_stats(m.gpu_util_stats.clone().into());
        live.set_scan_parts(m.scan_parts.clone().into());
        live.set_scan_top(m.scan_top.clone().into());
        live.set_disk_vols(m.disk_vols.clone().into());
        live.set_disk_stats(m.disk_stats.clone().into());
        live.set_net_devs(m.net_devs.clone().into());
        live.set_net_stats(m.net_stats.clone().into());
        live.set_net_conn(m.net_conn.clone().into());
        live.set_net_addr(m.net_addr.clone().into());
        live.set_net_traffic(m.net_traffic.clone().into());
        live.set_conns(m.conns.clone().into());
        live.set_startup(m.startup.clone().into());
        live.set_services(m.services.clone().into());
        live.set_ov_top_cpu(m.ov_top_cpu.clone().into());
        live.set_ov_top_mem(m.ov_top_mem.clone().into());
        live.set_ov_sys(m.ov_sys.clone().into());
        live.set_ov_insights(m.ov_insights.clone().into());
        m
    }

    /// Forces the text of the visible page to refresh on the next frame.
    pub fn touch(&mut self) {
        self.last_text = -1.0;
        self.last_conn.0 = u64::MAX;
        self.last_sys.0 = u64::MAX;
        self.last_gpu_gen = u64::MAX;
    }
}

pub fn view_of(page: i32) -> View {
    match page {
        0 => View::Processes,
        1 => View::Cpu,
        2 => View::Memory,
        3 => View::Gpu,
        4 => View::Disk,
        5 => View::Network,
        6 => View::Startup,
        7 => View::Services,
        _ => View::Other,
    }
}

fn engine_color(kind: EngineKind, nth: usize) -> [u8; 3] {
    let base = match kind {
        EngineKind::Graphics => pal().gpu,
        EngineKind::Compute => [245, 190, 90],
        EngineKind::Encode => themes::rgb(pal().violet),
        EngineKind::Decode => [255, 140, 180],
        EngineKind::VideoProcessing => [94, 230, 176],
        EngineKind::Copy => [150, 165, 190],
        EngineKind::Other => [100, 210, 230],
    };
    // a second engine of the same kind gets a lighter shade
    if nth == 0 { base } else { base.map(|c| c + (255 - c) / 2) }
}

fn color(c: [u8; 3]) -> Color {
    Color::from_rgb_u8(c[0], c[1], c[2])
}

fn short_name(name: &str) -> String {
    let mut s = name.to_string();
    for p in ["NVIDIA GeForce ", "NVIDIA ", "AMD Radeon(TM) ", "AMD Radeon ", "AMD ", "Intel(R) ", "Intel ", "Qualcomm(R) "] {
        if let Some(rest) = s.strip_prefix(p) {
            s = rest.to_string();
            break;
        }
    }
    s.replace("(TM)", "").replace("(R)", "").trim().to_string()
}

fn device_label(kinds: &[DeviceKind], i: usize) -> String {
    let k = kinds[i];
    let same: Vec<usize> = (0..kinds.len()).filter(|&j| matches!((kinds[j], k), (DeviceKind::Npu, DeviceKind::Npu) | (DeviceKind::Accelerator, DeviceKind::Accelerator)) || (is_gpu(kinds[j]) && is_gpu(k))).collect();
    let n = same.iter().position(|&j| j == i).unwrap_or(0);
    let base = match k {
        DeviceKind::Npu => "NPU",
        DeviceKind::Accelerator => "Accelerator",
        _ => "GPU",
    };
    if same.len() > 1 { format!("{base} {n}") } else { base.to_string() }
}

fn is_gpu(k: DeviceKind) -> bool {
    matches!(k, DeviceKind::Discrete | DeviceKind::Integrated)
}

/// Bits per second as (value, unit), picking one unit for both directions.
fn bit_unit(max_bytes: f64) -> (f64, &'static str) {
    let bits = max_bytes * 8.0;
    if bits >= 1e9 {
        (1e9, "Gbps")
    } else if bits >= 1e6 {
        (1e6, "Mbps")
    } else {
        (1e3, "Kbps")
    }
}

/// An axis label: a number with no more decimals than it needs, and its unit.
fn axis_num(v: f64, unit: &str) -> String {
    let s = if v >= 10.0 || v == v.round() { format!("{v:.0}") } else if (v * 10.0).fract().abs() < 1e-6 { format!("{v:.1}") } else { format!("{v:.2}") };
    format!("{s} {unit}")
}

pub fn axis_gb(bytes: f64) -> String {
    axis_num(bytes / (1u64 << 30) as f64, "GB")
}

fn rate_text(bytes: f64) -> String {
    let (div, unit) = bit_unit(bytes);
    let v = bytes * 8.0 / div;
    format!("{} {unit}", if v >= 100.0 { format!("{v:.0}") } else { format!("{v:.1}") })
}

/// Sizes from megabytes up, for scan results.
fn bytes_text(bytes: u64) -> String {
    let m = bytes as f64 / MIB;
    if m < 1024.0 { format!("{m:.0} MB") } else { size_text(bytes) }
}

fn size_text(bytes: u64) -> String {
    let g = bytes as f64 / (1u64 << 30) as f64;
    if g >= 1000.0 { format!("{:.1} TB", g / 1024.0) } else { format!("{g:.0} GB") }
}

/// Average of a series over the last `secs` seconds.
fn avg_in(s: &nyx_core::Series, from: f64) -> f32 {
    let i = s.t.partition_point(|&t| t < from);
    let n = s.v.len().saturating_sub(i);
    if n == 0 { 0.0 } else { s.v.iter().skip(i).sum::<f32>() / n as f32 }
}

/// Which GPU the summaries show. On a laptop the integrated GPU often does the work while the
/// discrete one sleeps, so the busiest GPU over the last ten seconds wins; it only changes when
/// another is busier by five points, so the tile doesn't flip between two quiet GPUs.
/// NPUs and other accelerators never count.
fn main_gpu(app: &mut App, st: &State, now: f64) -> Option<usize> {
    let gpus: Vec<usize> = (0..st.gpus.len()).filter(|&i| is_gpu(st.gpus[i].info.kind)).collect();
    let first = *gpus.first()?;
    let load = |i: usize| avg_in(&st.gpus[i].util, now - 10.0);
    let cur = if gpus.contains(&app.p.gpu_main) { app.p.gpu_main } else { first };
    let best = gpus.iter().copied().max_by(|&a, &b| load(a).total_cmp(&load(b))).unwrap_or(first);
    app.p.gpu_main = if best != cur && load(best) > load(cur) + 5.0 { best } else { cur };
    Some(app.p.gpu_main)
}

fn max_in(s: &nyx_core::Series, from: f64) -> f32 {
    let i = s.t.partition_point(|&t| t < from);
    s.v.iter().skip(i).copied().fold(0.0, f32::max)
}

/// Sidebar entries for GPU, disks and network: graphs every other frame, text twice a second.
pub fn sidebar(app: &mut App, live: &Live, st: &State, now: f64, dpr: f32, text: bool) {
    let fast_delay = 2.25 / nyx_core::FAST_HZ;
    let slow_delay = 2.25 / nyx_core::SLOW_HZ;
    let page = live.get_page();
    let side = |delay| Opts { window: 20.0, delay, grid: &[], smooth: crate::chart::SMOOTH, bare: true, top: 3.0 };
    let line = |s, on: bool, hi: Bound, col: [u8; 3]| Line {
        s,
        color: rgba(col, if on { 1.0 } else { 0.85 }),
        fill: Some(rgba(col, if on { 0.28 } else { 0.16 })),
        width: 1.5,
        lo: Bound::Fixed(0.0),
        hi,
        dot: false,
    };
    let main = main_gpu(app, st, now);
    if app.frame % app.every == 0 {
        if let Some(g) = main.map(|i| &st.gpus[i]) {
            app.render_chart(SIDE_GPU, dpr, now, &side(slow_delay), &[line(&g.util, page == 3, Bound::Fixed(100.0), pal().gpu)], None);
        }
        app.render_chart(SIDE_DISK, dpr, now, &side(fast_delay), &[line(&st.disk_total, page == 4, Bound::Auto { floor: 1.0 * MIB as f32 }, pal().disk)], None);
        app.render_chart(SIDE_NET, dpr, now, &side(slow_delay), &[line(&st.net_total, page == 5, Bound::Auto { floor: 64.0 * 1024.0 }, pal().net)], None);
    }
    if text {
        live.set_has_gpu(main.is_some());
        if let Some(i) = main {
            let g = &st.gpus[i];
            let kinds: Vec<DeviceKind> = st.gpus.iter().map(|g| g.info.kind).collect();
            // "GPU 1" when there are several, so it is clear which one the tile shows
            live.set_side_gpu_label(device_label(&kinds, i).into());
            live.set_side_gpu(format!("{}%", g.util.at(now - slow_delay).round()).into());
        }
        live.set_side_disk(format!("{:.1} MB/s", st.disk_total.at(now - fast_delay) as f64 / MIB).into());
        live.set_has_net(!st.nets.is_empty());
        live.set_side_net(rate_text(st.net_total.at(now - slow_delay) as f64).into());
    }
}

pub fn gpu(app: &mut App, live: &Live, st: &State, now: f64, dpr: f32, hover: Option<f64>, text: bool) {
    if st.gpus.is_empty() {
        return;
    }
    let sel = (live.get_gpu_sel().max(0) as usize).min(st.gpus.len() - 1);
    if sel as i32 != app.p.gpu_sel {
        app.p.gpu_sel = sel as i32;
        for id in GPU_MAIN..=GPU_POWER {
            app.charts[id] = Default::default();
        }
        app.p.touch();
    }
    let g = &st.gpus[sel];
    let delay = 2.25 / nyx_core::FAST_HZ;
    let r = now - delay;
    let window = 60.0;
    let main = Opts { window, delay, grid: &[0.25, 0.5, 0.75], smooth: crate::chart::SMOOTH, bare: false, top: 4.0 };

    // an engine is drawn while it is in use (or always, for 3D), unless the user hid it
    let mut nth = std::collections::HashMap::new();
    let colors: Vec<[u8; 3]> = g
        .info
        .engines
        .iter()
        .map(|(_, k)| {
            let n = nth.entry(*k).or_insert(0usize);
            *n += 1;
            engine_color(*k, *n - 1)
        })
        .collect();
    let active: Vec<bool> = g.engines.iter().zip(&g.info.engines).map(|(s, (_, k))| *k == EngineKind::Graphics || max_in(s, r - window) > 0.5).collect();
    let mut lines = Vec::new();
    for (i, s) in g.engines.iter().enumerate() {
        if active[i] && !app.p.hidden.contains(&(sel, i)) {
            let main_engine = g.info.engines[i].1 == EngineKind::Graphics && lines.is_empty();
            lines.push(Line {
                s,
                color: rgba(colors[i], 1.0),
                fill: main_engine.then(|| rgba(colors[i], 0.08)),
                width: if main_engine { 2.5 } else { 2.0 },
                lo: Bound::Fixed(0.0),
                hi: Bound::Fixed(100.0),
                dot: true,
            });
        }
    }
    app.axis(GPU_MAIN, 1.0, |v| format!("{v:.0}%"));
    app.render_chart(GPU_MAIN, dpr, now, &main, &lines, hover);

    if text && now - app.p.last_text >= 0.5 {
        let kinds: Vec<DeviceKind> = st.gpus.iter().map(|g| g.info.kind).collect();
        sync(
            &app.p.gpu_devs,
            st.gpus.iter().enumerate().map(|(i, d)| DevTab { label: format!("{} · {}", device_label(&kinds, i), short_name(&d.info.name)).into(), value: format!("{}%", d.util.at(now - 2.25).round()).into() }).collect(),
        );
        live.set_gpu_name(g.info.name.clone().into());
        let mut meta = vec![g.info.kind.label().to_string()];
        if g.info.dedicated > 0 {
            meta.push(format!("{} GB dedicated", gb(g.info.dedicated as f64)));
        }
        if !g.info.location.is_empty() {
            meta.push(g.info.location.clone());
        }
        live.set_gpu_meta(meta.join(" · ").into());
        let t = r - hover.unwrap_or(0.0);
        let vals: Vec<f32> = g.engines.iter().map(|s| s.at(t)).collect();
        let busiest = vals.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map(|(i, v)| (i, *v));
        live.set_gpu_util(format!("{}%", g.util.at(t).round()).into());
        live.set_gpu_util_frac((g.util.at(t) / 100.0).clamp(0.0, 1.0));
        live.set_gpu_busiest(match busiest {
            Some((i, v)) if v >= 1.0 => format!("Mostly {}", g.info.engines[i].0).into(),
            _ => "Idle".into(),
        });
        // who is using each engine, from the per-process reading
        let names = |pid: u32| st.procs.iter().find(|p| p.pid == pid).map(|p| p.name.clone()).unwrap_or_else(|| format!("PID {pid}"));
        let top: Vec<Option<String>> = (0..g.info.engines.len())
            .map(|e| g.procs.iter().filter(|p| p.engines.get(e).copied().unwrap_or(0.0) > 0.5).max_by(|a, b| a.engines[e].total_cmp(&b.engines[e])).map(|p| names(p.pid)))
            .collect();
        // the utilization tile: what is busy, who is using it, and the minute's peak
        let peak = (0..=60).map(|k| g.util.raw_at(t - k as f64)).fold(0.0f32, f32::max);
        let (engine, app_name) = match busiest {
            Some((i, v)) if v >= 1.0 => (
                g.info.engines[i].0.clone(),
                top[i].clone().map(|n| n.trim_end_matches(".exe").to_string()).unwrap_or_else(|| "System".into()),
            ),
            _ => ("Idle".into(), "None".into()),
        };
        stats(&app.p.gpu_util_stats, &[("Busiest", engine), ("Top app", app_name), ("1 min peak", format!("{}%", peak.round()))]);
        let rows: Vec<EngineRow> = g
            .info
            .engines
            .iter()
            .enumerate()
            .map(|(i, (name, _))| EngineRow {
                name: name.clone().into(),
                value: format!("{}%", vals[i].round()).into(),
                note: top[i].clone().unwrap_or_else(|| if vals[i] >= 0.5 { "In use".into() } else { "Idle".into() }).into(),
                color: color(colors[i]),
                active: active[i],
                shown: !app.p.hidden.contains(&(sel, i)),
            })
            .collect();
        sync(&app.p.gpu_engines, rows);

        let (used, total) = if g.info.dedicated > 0 { (g.last.dedicated_used, g.info.dedicated) } else { (g.last.shared_used, g.info.shared) };
        live.set_gpu_mem_title(if g.info.dedicated > 0 { "Dedicated memory".into() } else { "Shared memory".into() });
        live.set_gpu_mem(gb(used as f64).into());
        live.set_gpu_mem_of(format!("/ {} GB", gb(total as f64)).into());
        live.set_gpu_mem_note(if g.info.dedicated > 0 { format!("Shared {} GB in use", gb(g.last.shared_used as f64)).into() } else { SharedString::new() });
        live.set_gpu_has_temp(g.last.temperature.is_some());
        if let Some(tc) = g.last.temperature {
            live.set_gpu_temp(format!("{tc:.0}").into());
            live.set_gpu_temp_note(g.last.fan_rpm.map(|f| format!("Fan {f} RPM")).unwrap_or_default().into());
        }
        let has_power = g.last.power_pct.is_some() || g.last.power_watts.is_some();
        live.set_gpu_has_power(has_power);
        if let Some(w) = g.last.power_watts {
            live.set_gpu_power(format!("{w:.0}").into());
            live.set_gpu_power_unit("W".into());
            live.set_gpu_power_note(match (g.last.power_pct, g.last.power_limit) {
                (Some(p), Some(l)) => format!("{p:.0}% of the {l:.0} W limit").into(),
                (Some(p), None) => format!("{p:.0}% of the power limit").into(),
                _ => "Drawn right now".into(),
            });
        } else if let Some(p) = g.last.power_pct {
            live.set_gpu_power(format!("{p:.0}").into());
            live.set_gpu_power_unit("%".into());
            live.set_gpu_power_note("Of the power limit".into());
        }
        live.set_gpu_mem_frac(if total > 0 { used as f32 / total as f32 } else { 0.0 });
        live.set_gpu_temp_frac(g.last.temperature.map(|t| t as f32 / 100.0).unwrap_or(0.0));
        live.set_gpu_power_frac(g.last.power_pct.map(|p| p as f32 / 100.0).unwrap_or(0.0));
        live.set_gpu_has_clock(g.last.core_mhz.is_some());
        if let Some(m) = g.last.core_mhz {
            app.p.gpu_clock_max = app.p.gpu_clock_max.max(m as u32);
            live.set_gpu_clock(m.to_string().into());
            live.set_gpu_clock_frac(m as f32 / app.p.gpu_clock_max.max(1) as f32);
            live.set_gpu_clock_note(g.last.mem_mhz.map(|mm| format!("Memory {mm} MHz")).unwrap_or_else(|| format!("Peak seen {} MHz", app.p.gpu_clock_max)).into());
        }

        // engine rhythm: each engine's average over 2-second steps, the last minute
        let mut heat: Vec<HeatRow> = Vec::new();
        let mut order: Vec<usize> = (0..g.engines.len()).collect();
        // engines that did something this minute first, keeping their order
        order.sort_by_key(|&i| !(active[i] || (0..30).any(|k| g.engines[i].at(t - k as f64 * 2.0) >= 1.0)));
        for &i in order.iter().take(5) {
            let s = &g.engines[i];
            let cells: Vec<f32> = (0..30)
                .rev()
                .map(|k| {
                    let end = t - k as f64 * 2.0;
                    // square root so light use still shows
                    ((0..4).map(|j| s.at(end - j as f64 * 0.5)).sum::<f32>() / 400.0).clamp(0.0, 1.0).sqrt()
                })
                .collect();
            heat.push(HeatRow { name: g.info.engines[i].0.clone().into(), color: color(colors[i]), cells: ModelRc::new(VecModel::from(cells)) });
        }
        live.set_gpu_heat(ModelRc::new(VecModel::from(heat)));

        // dedicated (or shared) memory split by the processes holding the most
        let ded = g.info.dedicated > 0;
        let held = |p: &nyx_core::gpu::DeviceProc| if ded { p.dedicated } else { p.shared };
        let mut holders: Vec<_> = g.procs.iter().filter(|p| held(p) > 0).collect();
        holders.sort_by_key(|p| std::cmp::Reverse(held(p)));
        let tot = total.max(1) as f32;
        let tints = [pal().mem, pal().gpu, pal().cpu, pal().disk];
        let mut parts: Vec<MemSeg> = Vec::new();
        let mut named = 0u64;
        for (k, p) in holders.iter().take(3).enumerate() {
            let name = st.procs.iter().find(|q| q.pid == p.pid).map(|q| q.name.trim_end_matches(".exe").to_string()).unwrap_or_else(|| format!("PID {}", p.pid));
            named += held(p);
            parts.push(MemSeg { label: name.into(), value: mem_text(held(p)).into(), frac: held(p) as f32 / tot, color: color(tints[k]), tip: SharedString::new() });
        }
        let rest = used.saturating_sub(named);
        if rest > 0 {
            parts.push(MemSeg { label: "Other".into(), value: mem_text(rest).into(), frac: rest as f32 / tot, color: color(themes::rgb(pal().t3)), tip: SharedString::new() });
        }
        live.set_gpu_mem_split(ModelRc::new(VecModel::from(parts)));
        live.set_gpu_mem_split_note(format!("{} of {} GB", gb(used as f64), gb(total as f64)).into());
        app.p.last_text = now;
    }

    if st.gpu_gen != app.p.last_gpu_gen {
        app.p.last_gpu_gen = st.gpu_gen;
        let mut rows: Vec<(f32, u64, GpuProcRow)> = g
            .procs
            .iter()
            .filter(|p| p.dedicated > 0 || p.engines.iter().any(|&e| e > 0.1))
            .map(|p| {
                let name = st.procs.iter().find(|q| q.pid == p.pid).map(|q| q.name.clone()).unwrap_or_else(|| "Unknown".into());
                let busy = p.engines.iter().copied().fold(0.0f32, f32::max);
                let used: Vec<&str> = p.engines.iter().enumerate().filter(|(_, v)| **v > 0.5).map(|(i, _)| g.info.engines[i].0.as_str()).collect();
                let row = GpuProcRow {
                    pid: p.pid as i32,
                    pid_text: p.pid.to_string().into(),
                    initial: name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(),
                    tint: hue_color(&name),
                    name: name.trim_end_matches(".exe").into(),
                    engines: if used.is_empty() { "None right now".into() } else { used.join(", ").into() },
                    gpu: busy / 100.0,
                    gpu_text: format!("{}%", busy.round()).into(),
                    ded_text: if g.info.dedicated > 0 { mem_text(p.dedicated).into() } else { "–".into() },
                    shared_text: mem_text(p.shared).into(),
                };
                (busy, p.dedicated, row)
            })
            .collect();
        rows.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
        let n = rows.len();
        sync(&app.p.gpu_procs, rows.into_iter().map(|r| r.2).collect());
        live.set_gpu_procs_note(if cfg!(windows) {
            if st.gpu_gen == 0 { SharedString::new() } else { format!("{n} processes · sorted by busiest engine").into() }
        } else {
            "Per-process use is not read on Linux yet".into()
        });
    }
}

pub fn disk(app: &mut App, live: &Live, st: &State, now: f64, dpr: f32, hover: Option<f64>, text: bool) {
    if !st.disks.iter().map(|d| &d.info.id).eq(&app.p.disk_ids) {
        disks_changed(app, live, st);
    }
    if st.disks.is_empty() {
        return;
    }
    if !live.get_disk_detail() {
        disk_tiles(app, live, st, now, dpr, text);
        return;
    }
    let sel = (live.get_disk_sel().max(0) as usize).min(st.disks.len() - 1);
    if sel as i32 != app.p.disk_sel {
        app.p.disk_sel = sel as i32;
        app.charts[DISK_MAIN] = Default::default();
        app.charts[DISK_ACTIVE] = Default::default();
        app.p.touch();
    }
    let d = &st.disks[sel];
    let delay = 2.25 / nyx_core::FAST_HZ;
    let main = Opts { window: 60.0, delay, grid: &[0.25, 0.5, 0.75], smooth: crate::chart::SMOOTH, bare: false, top: 4.0 };
    app.axis(DISK_MAIN, MIB as f32, |v| axis_num(v as f64 / MIB, "MB/s"));
    app.axis(DISK_ACTIVE, 1.0, |v| format!("{v:.0}%"));
    app.render_chart(
        DISK_MAIN,
        dpr,
        now,
        &main,
        &[
            Line { s: &d.read, color: rgba(pal().disk, 1.0), fill: Some(rgba(pal().disk, 0.10)), width: 2.0, lo: Bound::Fixed(0.0), hi: Bound::AutoAll { floor: 1.0 * MIB as f32 }, dot: true },
            Line { s: &d.write, color: rgba(pal().disk2, 1.0), fill: None, width: 2.0, lo: Bound::Fixed(0.0), hi: Bound::First, dot: true },
        ],
        hover,
    );
    let act = Opts { window: 60.0, delay, grid: &[0.5], smooth: crate::chart::SMOOTH, bare: false, top: 4.0 };
    app.render_chart(DISK_ACTIVE, dpr, now, &act, &[Line { s: &d.active, color: rgba(pal().disk, 1.0), fill: Some(rgba(pal().disk, 0.14)), width: 2.0, lo: Bound::Fixed(0.0), hi: Bound::Fixed(100.0), dot: false }], None);

    if text && now - app.p.last_text >= 0.5 {
        app.p.last_text = now;
        let label = |i: usize| disk_label(&st.disks[i]);
        sync(&app.p.disk_devs, (0..st.disks.len()).map(|i| DevTab { label: label(i).into(), value: format!("{}%", st.disks[i].active.at(now - 2.25).round()).into() }).collect());
        live.set_disk_name(label(sel).into());
        live.set_disk_meta(format!("{} · {} · {}", d.info.model, d.info.kind, size_text(d.info.size)).into());
        let t = now - delay - hover.unwrap_or(0.0);
        live.set_disk_read(format!("{:.1}", d.read.at(t) as f64 / MIB).into());
        live.set_disk_write(format!("{:.1}", d.write.at(t) as f64 / MIB).into());
        live.set_disk_active(format!("{}", d.active.at(t).round()).into());
        live.set_disk_resp(format!("{:.1}", d.last.response_ms).into());
        sync(
            &app.p.disk_vols,
            d.info
                .volumes
                .iter()
                .map(|v| {
                    let used = v.total.saturating_sub(v.free);
                    let name = if v.label.is_empty() { format!("{} ({})", v.mount, v.fs) } else { format!("{} {} ({})", v.mount, v.label, v.fs) };
                    VolRow { name: name.into(), detail: format!("{} free of {}", size_text(v.free), size_text(v.total)).into(), frac: if v.total > 0 { used as f32 / v.total as f32 } else { 0.0 } }
                })
                .collect(),
        );
        stats(&app.p.disk_stats, &[("Capacity", size_text(d.info.size)), ("Type", d.info.kind.clone())]);
        let answer = health_of(app, &d.info, now);
        let unknown = if answer.is_some() { "Not reported" } else { "Checking" };
        let h = answer.unwrap_or_default();
        let mut hs: Vec<(&str, String)> = vec![("Condition", h.status.unwrap_or(unknown).to_string())];
        if let Some(t) = h.temp_c {
            hs.push(("Temperature", format!("{t:.0} °C")));
        }
        if let Some(w) = h.wear_pct {
            hs.push(("Wear", format!("{w}% of rated writes used")));
        }
        if let Some(s) = h.spare_pct {
            hs.push(("Spare blocks", format!("{s}% left")));
        }
        if let Some(p) = h.power_on_hours {
            hs.push(("Powered on", format!("{} hours ({} days)", p, p / 24)));
        }
        if let Some(w) = h.written {
            hs.push(("Written in its life", size_text(w)));
        }
        if let Some(u) = h.unsafe_shutdowns {
            hs.push(("Unsafe shutdowns", u.to_string()));
        }
        stats(&app.p.disk_health, &hs);
        live.set_disk_health_ok(h.status.is_none_or(|s| s == "Healthy"));
        let mount = d.info.volumes.first().map(|v| v.mount.clone()).unwrap_or_default();
        live.set_scan_target(mount.clone().into());
        scan_text(app, live, &mount);
    }
}

pub fn net(app: &mut App, live: &Live, st: &State, now: f64, dpr: f32, hover: Option<f64>, text: bool) {
    if st.nets.is_empty() {
        return;
    }
    let sel = (live.get_net_sel().max(0) as usize).min(st.nets.len() - 1);
    if sel as i32 != app.p.net_sel {
        app.p.net_sel = sel as i32;
        app.charts[NET_MAIN] = Default::default();
        app.p.touch();
    }
    let n = &st.nets[sel];
    let delay = 2.25 / nyx_core::SLOW_HZ;
    let main = Opts { window: 60.0, delay, grid: &[0.25, 0.5, 0.75], smooth: crate::chart::SMOOTH, bare: false, top: 4.0 };
    app.axis(NET_MAIN, 0.125, |v| {
        let bits = v as f64 * 8.0;
        let (div, unit) = if bits >= 1e9 { (1e9, "Gbps") } else if bits >= 1e6 { (1e6, "Mbps") } else { (1e3, "Kbps") };
        axis_num(bits / div, unit)
    });
    app.render_chart(
        NET_MAIN,
        dpr,
        now,
        &main,
        &[
            Line { s: &n.rx, color: rgba(pal().net, 1.0), fill: Some(rgba(pal().net, 0.10)), width: 2.0, lo: Bound::Fixed(0.0), hi: Bound::AutoAll { floor: 64.0 * 1024.0 }, dot: true },
            Line { s: &n.tx, color: rgba(pal().net2, 1.0), fill: None, width: 2.0, lo: Bound::Fixed(0.0), hi: Bound::First, dot: true },
        ],
        hover,
    );
    if text && now - app.p.last_text >= 0.5 {
        app.p.last_text = now;
        sync(&app.p.net_devs, st.nets.iter().map(|x| DevTab { label: x.info.name.clone().into(), value: rate_text((x.last.rx + x.last.tx) as f64).into() }).collect());
        live.set_net_name(n.info.name.clone().into());
        let link = if n.info.link_bps > 0 { rate_text(n.info.link_bps as f64 / 8.0) } else { "speed not reported".into() };
        live.set_net_meta(format!("{} · {} · {link}", n.info.description, n.info.kind).into());
        let t = now - delay - hover.unwrap_or(0.0);
        let (rx, tx) = (n.rx.at(t) as f64, n.tx.at(t) as f64);
        let (div, unit) = bit_unit(rx.max(tx));
        let f = |v: f64| {
            let x = v * 8.0 / div;
            if x >= 100.0 { format!("{x:.0}") } else { format!("{x:.1}") }
        };
        live.set_net_rx(f(rx).into());
        live.set_net_tx(f(tx).into());
        live.set_net_unit(unit.into());
        let mut s = vec![("Link speed", link.clone()), ("Type", n.info.kind.clone())];
        s.push(("IPv4", if n.info.ipv4.is_empty() { "None".into() } else { n.info.ipv4.join(", ") }));
        let v6: Vec<&String> = n.info.ipv6.iter().filter(|a| !a.starts_with("fe80")).collect();
        s.push(("IPv6", v6.first().map(|a| a.to_string()).or_else(|| n.info.ipv6.first().cloned()).unwrap_or_else(|| "None".into())));
        s.push(("Physical address", n.info.mac.clone()));
        stats(&app.p.net_stats, &s);

        let d = st.net_detail.get(sel).cloned().unwrap_or_default();
        let none = || "None".to_string();
        let mut conn = vec![("Type", n.info.kind.clone()), ("Link speed", link.clone())];
        if let Some(w) = &d.wifi {
            conn.push(("Network", if w.ssid.is_empty() { "Hidden (Windows location access is off)".into() } else { w.ssid.clone() }));
            let sig = match (w.signal, w.rssi_dbm) {
                (Some(q), Some(r)) => format!("{q}% · {r} dBm"),
                (Some(q), None) => format!("{q}%"),
                (None, Some(r)) => format!("{r} dBm"),
                _ => "Not reported".into(),
            };
            conn.push(("Signal", sig));
            if let Some(s) = &w.standard {
                conn.push(("Standard", s.clone()));
            }
            if let Some(ch) = w.channel {
                conn.push(("Channel", ch.to_string()));
            }
            if let Some(s) = &w.security {
                conn.push(("Security", s.clone()));
            }
        } else {
            conn.push(("Physical address", n.info.mac.clone()));
            if let Some(m) = d.mtu {
                conn.push(("MTU", format!("{m} bytes")));
            }
        }
        stats(&app.p.net_conn, &conn);
        let mut addr = vec![("IPv4", if n.info.ipv4.is_empty() { none() } else { n.info.ipv4.join(", ") })];
        addr.push(("IPv6", v6.first().map(|a| a.to_string()).or_else(|| n.info.ipv6.first().cloned()).unwrap_or_else(none)));
        addr.push(("Gateway", if d.gateways.is_empty() { none() } else { d.gateways.join(", ") }));
        addr.push(("DNS servers", if d.dns.is_empty() { none() } else { d.dns.iter().take(2).cloned().collect::<Vec<_>>().join(", ") }));
        if let Some(dh) = d.dhcp {
            addr.push(("Assigned by", if dh { "DHCP (automatic)".into() } else { "Set by hand".into() }));
        }
        if !d.dns_suffix.is_empty() {
            addr.push(("DNS suffix", d.dns_suffix.clone()));
        }
        stats(&app.p.net_addr, &addr);
        let total = |v: Option<u64>| v.map(size_text).unwrap_or_else(|| "Not reported".into());
        let mut tr = vec![("Received", total(d.rx_total)), ("Sent", total(d.tx_total))];
        tr.push(("Errors", d.errors.map(|e| e.to_string()).unwrap_or_else(|| "Not reported".into())));
        tr.push(("Dropped packets", d.discards.map(|e| e.to_string()).unwrap_or_else(|| "Not reported".into())));
        if d.wifi.is_some() {
            tr.push(("Physical address", n.info.mac.clone()));
        }
        stats(&app.p.net_traffic, &tr);
    }

    // the speed test runs on its own threads; show where it is
    let sp = app.p.speed.lock().unwrap().clone();
    if sp.version != app.p.last_speed {
        app.p.last_speed = sp.version;
        use nyx_core::speedtest::Phase;
        // megabits per second as (number, unit), switching to Gbps or Kbps where that reads better
        let rate = |v: f32| -> (String, &'static str) {
            if v >= 1000.0 { (format!("{:.2}", v / 1000.0), "Gbps") } else if v >= 100.0 { (format!("{v:.0}"), "Mbps") } else if v >= 1.0 { (format!("{v:.1}"), "Mbps") } else { (format!("{:.0}", v * 1000.0), "Kbps") }
        };
        let mbps = |v: f32| rate(v).0;
        let unit = |v: Option<f32>| v.map(|v| rate(v).1).unwrap_or("Mbps");
        live.set_sp_phase(match sp.phase {
            Phase::Idle => 0,
            Phase::Latency => 1,
            Phase::Download => 2,
            Phase::Upload => 3,
            Phase::Done => 4,
            Phase::Failed => 5,
        });
        live.set_sp_progress(match sp.phase {
            Phase::Latency => 0.05,
            Phase::Download | Phase::Upload => sp.progress,
            Phase::Done => 1.0,
            _ => 0.0,
        });
        let dash = || "–".to_string();
        live.set_sp_down(match (sp.phase, sp.down) {
            (Phase::Download, _) => mbps(sp.live),
            (_, Some(v)) => mbps(v),
            _ => dash(),
        }.into());
        live.set_sp_down_unit(unit(if sp.phase == Phase::Download { Some(sp.live) } else { sp.down }).into());
        live.set_sp_up_unit(unit(if sp.phase == Phase::Upload { Some(sp.live) } else { sp.up }).into());
        live.set_sp_up(match (sp.phase, sp.up) {
            (Phase::Upload, _) => mbps(sp.live),
            (_, Some(v)) => mbps(v),
            _ => dash(),
        }.into());
        live.set_sp_latency(sp.latency_ms.map(|v| format!("{v:.0} ms")).unwrap_or_else(dash).into());
        live.set_sp_jitter(sp.jitter_ms.map(|v| format!("{v:.1} ms")).unwrap_or_else(dash).into());
        let place = if sp.colo.is_empty() { String::new() } else { format!("Server {} · ", sp.colo) };
        let note = match sp.phase {
            Phase::Idle => None,
            Phase::Latency => Some("Measuring latency…".to_string()),
            Phase::Download => Some(format!("{place}measuring download speed…")),
            Phase::Upload => Some(format!("{place}measuring upload speed…")),
            Phase::Done => Some(format!("{place}your address {}. Used {} of data.", sp.ip, size_text(sp.used_bytes))),
            Phase::Failed => Some(sp.error.clone()),
        };
        if let Some(n) = note {
            live.set_sp_note(n.into());
        }
    }

    let mode = live.get_conn_mode();
    let key = (st.conn_gen, mode, app.p.conn_query.clone());
    if key != app.p.last_conn {
        app.p.last_conn = key;
        let q = app.p.conn_query.to_lowercase();
        let name_of = |pid: u32| match pid {
            0 => "System Idle Process".to_string(),
            4 => "System".to_string(),
            _ => st.procs.iter().find(|p| p.pid == pid).map(|p| p.name.clone()).unwrap_or_else(|| "Unknown".into()),
        };
        let ep = |a: &str, p: u16| if a.contains(':') { format!("[{a}]:{p}") } else { format!("{a}:{p}") };
        let mut rows: Vec<(String, u16, ConnRow)> = st
            .conns
            .iter()
            .filter(|c| match mode {
                0 => c.state == "Listening" || !c.tcp,
                1 => c.state == "Established",
                _ => true,
            })
            .map(|c| {
                let name = name_of(c.pid);
                let row = ConnRow {
                    pid: c.pid as i32,
                    initial: name.chars().next().map(|x| x.to_uppercase().to_string()).unwrap_or_default().into(),
                    tint: hue_color(&name),
                    pid_text: c.pid.to_string().into(),
                    proto: if c.tcp { "TCP".into() } else { "UDP".into() },
                    local: ep(&c.local_addr, c.local_port).into(),
                    remote: if c.tcp && c.state != "Listening" { ep(&c.remote_addr, c.remote_port).into() } else { SharedString::new() },
                    state: if c.tcp { c.state.into() } else { "Open".into() },
                    name: name.trim_end_matches(".exe").into(),
                };
                (name.to_lowercase(), c.local_port, row)
            })
            .filter(|(n, port, r)| q.is_empty() || n.contains(&q) || port.to_string().starts_with(&q) || r.remote.contains(q.as_str()) || r.local.contains(q.as_str()))
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        let total = rows.len();
        live.set_conn_note(
            if st.conn_gen == 0 { "reading…".into() } else { format!("{total} {}", match mode { 0 => "open ports", 1 => "active connections", _ => "sockets" }) }.into(),
        );
        rows.truncate(3000);
        sync(&app.p.conns, rows.into_iter().map(|r| r.2).collect());
    }
}

pub fn system(app: &mut App, live: &Live, st: &State) {
    let key = (st.sys_gen ^ app.procs.loaded.rotate_left(32), app.p.svc_query.clone());
    if key == app.p.last_sys {
        return;
    }
    app.p.last_sys = key;
    let on = st.startup.iter().filter(|a| a.enabled).count();
    live.set_startup_note(
        if st.sys_gen == 0 { "Reading…".into() } else { format!("Changes apply the next time you sign in to {}", if cfg!(windows) { "Windows" } else { "your session" }) }.into(),
    );
    live.set_startup_all(st.startup.len().to_string().into());
    live.set_startup_on(on.to_string().into());
    live.set_startup_off((st.startup.len() - on).to_string().into());
    let sf = live.get_startup_filter();
    app.p.startup_list = st.startup.iter().filter(|a| sf == 0 || (sf == 1) == a.enabled).cloned().collect();
    // the ones that start come first
    app.p.startup_list.sort_by_key(|a| !a.enabled);
    let list = app.p.startup_list.clone();
    let rows: Vec<StartupRow> = list
        .iter()
        .map(|a| {
            let path = command_path(&a.command);
            let lower = path.to_lowercase();
            let icon = if lower.ends_with(".exe") || lower.ends_with(".lnk") { app.procs.icon_at(&path, 28.0) } else { None };
            StartupRow {
                initial: a.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(),
                tint: hue_color(&a.name),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                name: a.name.trim().into(),
                command: a.command.clone().into(),
                source: a.source.clone().into(),
                enabled: a.enabled,
            }
        })
        .collect();
    sync(&app.p.startup, rows);

    let q = app.p.svc_query.to_lowercase();
    let auto = |s: &nyx_core::system::Service| matches!(s.start.as_str(), "Automatic" | "Boot" | "System" | "enabled");
    let disabled = |s: &nyx_core::system::Service| matches!(s.start.as_str(), "Disabled" | "disabled" | "masked");
    let running = st.services.iter().filter(|s| s.running).count();
    live.set_services_note(if st.sys_gen == 0 { "Reading…".into() } else { "Select one to start, stop or restart it".into() });
    live.set_svc_all(st.services.len().to_string().into());
    live.set_svc_running(running.to_string().into());
    live.set_svc_stopped((st.services.len() - running).to_string().into());
    live.set_svc_auto(st.services.iter().filter(|s| auto(s)).count().to_string().into());
    live.set_svc_disabled(st.services.iter().filter(|s| disabled(s)).count().to_string().into());
    let f = live.get_svc_filter();
    sync(
        &app.p.services,
        st.services
            .iter()
            .filter(|s| match f {
                1 => s.running,
                2 => !s.running,
                3 => auto(s),
                4 => disabled(s),
                _ => true,
            })
            .filter(|s| q.is_empty() || s.display.to_lowercase().contains(&q) || s.name.to_lowercase().contains(&q) || s.description.to_lowercase().contains(&q))
            .map(|s| ServiceRow {
                name: s.name.clone().into(),
                display: s.display.clone().into(),
                state: s.state.clone().into(),
                running: s.running,
                start: s.start.clone().into(),
                pid_text: if s.pid > 0 { s.pid.to_string().into() } else { SharedString::new() },
                description: s.description.clone().into(),
            })
            .collect(),
    );
    let sel = live.get_svc_sel();
    if let Some(s) = st.services.iter().find(|s| s.name == sel.as_str()) {
        live.set_svc_d_display(s.display.clone().into());
        live.set_svc_d_desc(if s.description.is_empty() { "No description.".into() } else { s.description.clone().into() });
        live.set_svc_d_state(if s.pid > 0 { format!("{} · PID {}", s.state, s.pid) } else { s.state.clone() }.into());
        live.set_svc_d_start(format!("Starts: {}", s.start).into());
        live.set_svc_d_running(s.running);
    }
}

/// The executable (or shortcut) a startup command points at.
fn command_path(cmd: &str) -> String {
    let c = cmd.trim();
    if let Some(rest) = c.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").to_string();
    }
    let lower = c.to_lowercase();
    // unquoted paths can hold spaces ("Start Menu"), so cut at the extension, not the first space
    if let Some(i) = [".exe", ".lnk"].iter().filter_map(|e| lower.find(e)).min() {
        return c[..i + 4].to_string();
    }
    c.split_whitespace().next().unwrap_or("").to_string()
}

/// Callbacks for these pages. `toast` shows a short message.
pub fn connect(ui: &AppWindow, app: &Rc<std::cell::RefCell<App>>, shared: Arc<Mutex<State>>, toast: impl Fn(String) + Clone + 'static) {
    let live = ui.global::<Live>();
    let a = app.clone();
    live.on_toggle_engine(move |i| {
        let mut app = a.borrow_mut();
        let key = (app.p.gpu_sel.max(0) as usize, i as usize);
        if !app.p.hidden.remove(&key) {
            app.p.hidden.insert(key);
        }
        app.p.touch();
    });
    let a = app.clone();
    live.on_conn_query(move |q| a.borrow_mut().p.conn_query = q.to_string());
    let a = app.clone();
    live.on_speed_start(move || nyx_core::speedtest::start(&a.borrow().p.speed));
    let a = app.clone();
    live.on_problems_refresh(move || a.borrow_mut().p.problems_at = -1000.0);
    let (a, t) = (app.clone(), toast.clone());
    live.on_power_plan(move |id| {
        if let Err(e) = nyx_core::power::set_plan(&id) {
            t(e);
        }
        // read again at once, so the new plan shows as active
        a.borrow_mut().p.power_at = -10.0;
    });
    let a = app.clone();
    live.on_upd_check(move || nyx_core::update::check(&a.borrow().p.upd));
    let a = app.clone();
    live.on_upd_install(move || nyx_core::update::install(&a.borrow().p.upd));
    let (a, t) = (app.clone(), toast.clone());
    live.on_upd_restart(move || match nyx_core::update::restart(&a.borrow().p.upd) {
        Ok(()) => {
            let _ = slint::quit_event_loop();
        }
        Err(e) => t(e),
    });
    let a = app.clone();
    live.on_svc_query(move |q| a.borrow_mut().p.svc_query = q.to_string());
    let a = app.clone();
    live.on_filters_changed(move || a.borrow_mut().p.last_sys.0 = u64::MAX);

    let (a, s, t) = (app.clone(), shared.clone(), toast.clone());
    live.on_set_startup(move |i, on| {
        let entry = a.borrow().p.startup_list.get(i as usize).cloned();
        let Some(entry) = entry else { return };
        match nyx_core::system::set_startup(&entry, on) {
            Ok(()) => {
                t(format!("{} will {}start with {}", entry.name.trim(), if on { "" } else { "no longer " }, if cfg!(windows) { "Windows" } else { "your session" }));
                if let Ok(mut st) = s.lock() {
                    if let Some(x) = st.startup.iter_mut().find(|x| x.name == entry.name && x.source == entry.source) {
                        x.enabled = on;
                    }
                    st.sys_gen += 1;
                    st.sys_dirty = true;
                }
            }
            Err(e) => t(e),
        }
    });
    let (a, t) = (app.clone(), toast.clone());
    live.on_startup_location(move |i| {
        let entry = a.borrow().p.startup_list.get(i as usize).cloned();
        let Some(entry) = entry else { return };
        let path = command_path(&entry.command);
        if path.is_empty() || nyx_core::open_location(&path).is_err() {
            t("Could not find the file this entry starts.".into());
        }
    });
    let (s, w) = (shared, ui.as_weak());
    live.on_svc_action(move |name, act| {
        let name = name.to_string();
        let action = match act {
            0 => ServiceAction::Start,
            1 => ServiceAction::Stop,
            _ => ServiceAction::Restart,
        };
        let verb = ["Started", "Stopped", "Restarted"][act.clamp(0, 2) as usize];
        let (s, w) = (s.clone(), w.clone());
        // stopping or restarting can take seconds; keep the window responsive
        std::thread::spawn(move || {
            let msg = match nyx_core::system::service_action(&name, action) {
                Ok(()) => format!("{verb} {name}"),
                Err(e) => e,
            };
            if let Ok(mut st) = s.lock() {
                st.sys_dirty = true;
            }
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = w.upgrade() {
                    ui.global::<Live>().set_toast(msg.into());
                }
            });
        });
    });
}


/// The overview: one tile per resource, the heaviest processes, and system facts.
pub fn overview(app: &mut App, live: &Live, st: &State, now: f64, dpr: f32) {
    let fast = 2.25 / nyx_core::FAST_HZ;
    let slow = 2.25 / nyx_core::SLOW_HZ;
    if app.frame % app.every == 0 {
        let tile = |delay| Opts { window: 60.0, delay, grid: &[], smooth: crate::chart::SMOOTH, bare: true, top: 3.0 };
        let line = |s, hi: Bound, c: [u8; 3]| Line { s, color: rgba(c, 1.0), fill: Some(rgba(c, 0.14)), width: 2.0, lo: Bound::Fixed(0.0), hi, dot: false };
        app.render_chart(OV_CPU, dpr, now, &tile(fast), &[line(&st.cpu_total, Bound::Fixed(100.0), pal().cpu)], None);
        app.render_chart(OV_MEM, dpr, now, &tile(fast), &[line(&st.mem_used, Bound::Fixed(st.mem.total.max(1) as f32), pal().mem)], None);
        if let Some(g) = main_gpu(app, st, now).map(|i| &st.gpus[i]) {
            app.render_chart(OV_GPU, dpr, now, &tile(slow), &[line(&g.util, Bound::Fixed(100.0), pal().gpu)], None);
        }
        app.render_chart(OV_DISK, dpr, now, &tile(fast), &[line(&st.disk_total, Bound::Auto { floor: MIB as f32 }, pal().disk)], None);
        app.render_chart(OV_NET, dpr, now, &tile(slow), &[line(&st.net_total, Bound::Auto { floor: 64.0 * 1024.0 }, pal().net)], None);
    }
    if now - app.p.last_text < 0.5 {
        return;
    }
    app.p.last_text = now;
    let r = now - fast;
    let total = st.mem.total.max(1) as f64;
    let used = st.mem_used.at(r) as f64;
    // the heading is how long the machine has been up; a mood line here changed with every spike
    live.set_ov_headline(format!("Up {}", duration_text(st.uptime)).into());
    live.set_ov_meta(format!("{} processes", st.procs.len()).into());
    live.set_ov_cpu(format!("{}%", st.cpu_total.at(r).round()).into());
    // like the GPU tile: speed and threads, and the temperature when the sensors read it
    let mut cpu_sub = if st.cpu_mhz > 0 { format!("{:.2} GHz · {} threads", st.cpu_mhz as f64 / 1000.0, st.cpu.logical) } else { format!("{} threads", st.cpu.logical) };
    if let Some(t) = st.temps.cpu {
        cpu_sub += &format!(" · {t:.0} °C");
    }
    live.set_ov_cpu_sub(cpu_sub.into());
    live.set_ov_mem(format!("{} GB", gb(used)).into());
    live.set_ov_mem_sub(format!("of {} GB · {}% in use", gb(total), (used / total * 100.0).round()).into());
    let main = main_gpu(app, st, now);
    if let Some(g) = main.map(|i| &st.gpus[i]) {
        let mut s = short_name(&g.info.name);
        if let Some(t) = g.last.temperature {
            s += &format!(" · {t:.0} °C");
        }
        live.set_ov_gpu_sub(s.into());
    }
    let busiest = st.disks.iter().max_by(|a, b| a.active.at(r).total_cmp(&b.active.at(r)));
    live.set_ov_disk_sub(busiest.map(|d| format!("{} is {}% busy", disk_label(d), d.active.at(r).round())).unwrap_or_default().into());
    let (rx, tx) = st.nets.iter().fold((0.0, 0.0), |(a, b), n| (a + n.last.rx as f64, b + n.last.tx as f64));
    live.set_ov_net_sub(format!("Receive {} · Send {}", rate_text(rx), rate_text(tx)).into());

    let mut list = programs(st);
    let mut busy = std::mem::take(&mut app.p.busy);
    let (top_cpu, busiest) = {
        let ranked = busy.rank(now, &list);
        let rows: Vec<TopRow> = ranked.iter().take(7).map(|(g, v)| top_row(app, g, format!("{v:.1}%"), v / 100.0)).collect();
        let first = ranked.first().map(|(g, v)| (app.procs.display_name(g.lead), *v));
        (rows, first)
    };
    app.p.busy = busy;
    list.sort_by(|a, b| b.mem.cmp(&a.mem));
    let max_mem = list.first().map(|g| g.mem).unwrap_or(1).max(1) as f32;
    let top_mem: Vec<TopRow> = list.iter().take(7).map(|g| top_row(app, g, mem_text(g.mem), g.mem as f32 / max_mem)).collect();
    let largest = list.first().map(|g| (app.procs.display_name(g.lead), g.mem, g.n));
    sync(&app.p.ov_top_cpu, top_cpu);
    sync(&app.p.ov_top_mem, top_mem);

    let cpu = st.cpu_total.at(r);
    let gpu = main.map(|i| st.gpus[i].util.at(now - slow)).unwrap_or(0.0);
    live.set_ov_cpu_frac((cpu / 100.0).clamp(0.0, 1.0));
    live.set_ov_mem_frac((used / total).clamp(0.0, 1.0) as f32);
    live.set_ov_gpu_frac(if main.is_none() { -1.0 } else { (gpu / 100.0).clamp(0.0, 1.0) });
    let disk_busy = st.disks.iter().map(|d| d.active.at(r)).fold(0.0f32, f32::max);
    live.set_ov_disk_frac(if st.disks.is_empty() { -1.0 } else { (disk_busy / 100.0).clamp(0.0, 1.0) });

    // a few plain observations
    let tint = |c: [u8; 3]| slint::Color::from_rgb_u8(c[0], c[1], c[2]);
    let warn = slint::Color::from_rgb_u8(255, 143, 143);
    let mut ins: Vec<Insight> = Vec::new();
    let mut say = |text: String, c: slint::Color| ins.push(Insight { text: text.into(), tint: c });
    if let Some((name, c)) = busiest.filter(|b| b.1 >= 3.0) {
        say(format!("{name} is the busiest program, using {c:.0}% of the processor."), tint(pal().cpu));
    } else {
        say("Nothing is keeping the processor busy right now.".into(), tint(pal().cpu));
    }
    if let Some((name, m, n)) = largest {
        let across = if n > 1 { format!(" across {n} processes") } else { String::new() };
        say(format!("{name} holds the most memory: {}{across}.", mem_text(m)), tint(pal().mem));
    }
    if let Some(sb) = st.mem.extra.standby.filter(|&s| s as f64 > total * 0.15) {
        say(format!("{} of memory is cache. Windows hands it back the moment a program needs it.", mem_text(sb)), tint(pal().mem));
    }
    let vols: Vec<&nyx_core::disk::Volume> = st.disks.iter().flat_map(|d| d.info.volumes.iter()).filter(|v| v.total > 0).collect();
    if let Some(v) = vols.iter().max_by(|a, b| ((a.total - a.free) as f64 / a.total as f64).total_cmp(&((b.total - b.free) as f64 / b.total as f64))) {
        let pct = (v.total - v.free) as f64 / v.total as f64 * 100.0;
        if pct >= 85.0 {
            say(format!("Drive {} is {pct:.0}% full, with {} left.", v.mount, size_text(v.free)), warn);
        } else {
            say(format!("Every drive has room. The fullest, {}, is {pct:.0}% full.", v.mount), tint(pal().disk));
        }
    }
    // any GPU, not only the one on the tile
    let hot = st.gpus.iter().filter_map(|g| g.last.temperature.map(|t| (g, t))).max_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((g, t)) = hot.filter(|h| h.1 >= 83.0) {
        let which = if st.gpus.iter().filter(|g| is_gpu(g.info.kind)).count() > 1 { short_name(&g.info.name) } else { "The graphics card".to_string() };
        say(format!("{which} is running hot, at {t:.0} °C."), warn);
    }
    if st.uptime > 7 * 86_400 {
        say(format!("Up for {}. A restart clears leftovers and finishes pending updates.", duration_text(st.uptime)), tint(pal().net));
    }
    ins.truncate(5);
    sync(&app.p.ov_insights, ins);

    let x = &st.mem.extra;
    let mut s = vec![("Up time", duration_text(st.uptime)), ("Processes", st.procs.len().to_string())];
    if let Some(t) = x.threads {
        s.push(("Threads", t.to_string()));
    }
    if let Some(h) = x.handles {
        s.push(("Handles", h.to_string()));
    }
    if let (Some(c), Some(l)) = (x.committed, x.commit_limit) {
        s.push(("Committed", format!("{} of {} GB", gb(c as f64), gb(l as f64))));
    }
    stats(&app.p.ov_sys, &s);
}

/// The busiest programs, in a steady order: each program is ranked by the higher of its CPU now
/// and its average over the last minute, so a spike moves it up at once; and a program passes the
/// one above it only when clearly busier, so the list does not shuffle with every sample.
#[derive(Default)]
struct Busy {
    /// each program's CPU over the last minute: (time, percent)
    hist: HashMap<String, std::collections::VecDeque<(f64, f32)>>,
    order: Vec<String>,
    last: f64,
}

impl Busy {
    /// The programs in order, each with the figure it is ranked by.
    fn rank<'a>(&mut self, now: f64, progs: &'a [Prog<'a>]) -> Vec<(&'a Prog<'a>, f32)> {
        let key = |p: &Prog| p.lead.name.to_lowercase();
        if now - self.last >= 0.9 {
            self.last = now;
            for p in progs {
                let h = self.hist.entry(key(p)).or_default();
                h.push_back((now, p.cpu));
                while h.front().is_some_and(|(t, _)| now - t > 60.0) {
                    h.pop_front();
                }
            }
            let live: HashSet<String> = progs.iter().map(key).collect();
            self.hist.retain(|k, _| live.contains(k));
        }
        let score = |p: &Prog| {
            let avg = self.hist.get(&key(p)).filter(|h| !h.is_empty()).map(|h| h.iter().map(|x| x.1).sum::<f32>() / h.len() as f32).unwrap_or(0.0);
            p.cpu.max(avg)
        };
        let by: HashMap<String, &Prog> = progs.iter().map(|p| (key(p), p)).collect();
        // the previous order, then everything else by score
        let mut order: Vec<String> = self.order.iter().filter(|k| by.contains_key(*k)).cloned().collect();
        let mut rest: Vec<&Prog> = progs.iter().filter(|p| !order.contains(&key(p))).collect();
        rest.sort_by(|a, b| score(b).total_cmp(&score(a)));
        order.extend(rest.iter().map(|p| key(p)));
        let s: Vec<f32> = order.iter().map(|k| score(by[k])).collect();
        let mut s = s;
        // move up whatever is clearly busier than the program above it (two that are close keep
        // their places, which is what keeps the list from shuffling)
        for _ in 0..order.len() {
            let mut moved = false;
            for i in 1..order.len() {
                if s[i] > s[i - 1] * 1.3 + 0.3 {
                    order.swap(i, i - 1);
                    s.swap(i, i - 1);
                    moved = true;
                }
            }
            if !moved {
                break;
            }
        }
        self.order = order.clone();
        order.iter().zip(s).map(|(k, v)| (by[k], v)).collect()
    }
}

/// A program: every process of one executable counted together.
struct Prog<'a> {
    lead: &'a nyx_core::ProcInfo,
    n: usize,
    cpu: f32,
    mem: u64,
}

fn programs(st: &State) -> Vec<Prog<'_>> {
    let mut progs: HashMap<String, Prog> = HashMap::new();
    for p in st.procs.iter().filter(|p| p.pid > 4) {
        let e = progs.entry(p.name.to_lowercase()).or_insert(Prog { lead: p, n: 0, cpu: 0.0, mem: 0 });
        e.n += 1;
        e.cpu += p.cpu;
        e.mem += p.mem;
    }
    progs.into_values().collect()
}

fn top_row(app: &mut App, g: &Prog, value: String, frac: f32) -> TopRow {
    let icon = app.procs.icon(&g.lead.exe);
    let name = app.procs.display_name(g.lead);
    TopRow {
        pid: g.lead.pid as i32,
        key: if g.n > 1 { format!("p:{}", g.lead.name.to_lowercase()) } else { String::new() }.into(),
        initial: g.lead.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(),
        tint: hue_color(&g.lead.name),
        has_icon: icon.is_some(),
        icon: icon.unwrap_or_default(),
        name: if g.n > 1 { format!("{name}  ({})", g.n) } else { name }.into(),
        value: value.into(),
        frac,
    }
}

/// The busiest programs for the CPU page, refreshed twice a second.
pub fn cpu_top(app: &mut App, now: f64, st: &State) {
    if now - app.p.last_text < 0.5 {
        return;
    }
    app.p.last_text = now;
    let list = programs(st);
    let mut busy = std::mem::take(&mut app.p.busy);
    let ranked = busy.rank(now, &list);
    let rows: Vec<TopRow> = ranked.iter().take(5).map(|(g, v)| top_row(app, g, format!("{v:.1}%"), v / 100.0)).collect();
    app.p.busy = busy;
    sync(&app.p.ov_top_cpu, rows);
}

/// A disk was connected or removed. An open details view stays on its disk, or goes back to the
/// list when that disk is gone.
fn disks_changed(app: &mut App, live: &Live, st: &State) {
    let ids: Vec<String> = st.disks.iter().map(|d| d.info.id.clone()).collect();
    if live.get_disk_detail() && !app.p.disk_ids.is_empty() {
        let shown = app.p.disk_ids.get(live.get_disk_sel().max(0) as usize);
        match shown.and_then(|id| ids.iter().position(|i| i == id)) {
            Some(p) => {
                live.set_disk_sel(p as i32);
                app.p.disk_sel = p as i32;
            }
            None => {
                live.set_disk_detail(false);
                app.p.disk_sel = -1;
            }
        }
    } else {
        app.p.disk_sel = -1;
    }
    for c in &mut app.charts[DISK_TILE..DISK_TILE + DISK_TILES] {
        *c = Default::default();
    }
    app.p.health.retain(|id, _| ids.contains(id));
    app.p.disk_ids = ids;
    if st.disks.is_empty() {
        sync(&app.p.disk_tiles, Vec::new());
    }
    app.p.touch();
}

/// A disk's name: the names its volumes were given ("fatso (F:)"), or, when none has one,
/// "Local Disk (C:)" as Explorer says on Windows and "Disk 0 (/home)" elsewhere.
fn disk_label(d: &nyx_core::DiskState) -> String {
    let vols = &d.info.volumes;
    if vols.iter().any(|v| !v.label.trim().is_empty()) {
        return vols
            .iter()
            .map(|v| if v.label.trim().is_empty() { v.mount.clone() } else { format!("{} ({})", v.label.trim(), v.mount) })
            .collect::<Vec<_>>()
            .join(" \u{00b7} ");
    }
    let letters: Vec<&str> = vols.iter().map(|v| v.mount.as_str()).collect();
    if letters.is_empty() {
        format!("Disk {}", d.info.index)
    } else if cfg!(windows) {
        // what Explorer calls a drive nobody named
        format!("{} ({})", if d.info.kind == "USB" { "USB Drive" } else { "Local Disk" }, letters.join(" "))
    } else {
        format!("Disk {} ({})", d.info.index, letters.join(" "))
    }
}

/// The Disks mosaic: a small read and write graph per disk, its figures and how full it is.
fn disk_tiles(app: &mut App, live: &Live, st: &State, now: f64, dpr: f32, text: bool) {
    let delay = 2.25 / nyx_core::FAST_HZ;
    let o = Opts { window: 60.0, delay, grid: &[0.5], smooth: crate::chart::SMOOTH, bare: false, top: 4.0 };
    for (i, d) in st.disks.iter().take(DISK_TILES).enumerate() {
        app.axis(DISK_TILE + i, MIB as f32, |_| String::new());
        app.render_chart(
            DISK_TILE + i,
            dpr,
            now,
            &o,
            &[
                Line { s: &d.read, color: rgba(pal().disk, 1.0), fill: Some(rgba(pal().disk, 0.12)), width: 1.75, lo: Bound::Fixed(0.0), hi: Bound::AutoAll { floor: 1.0 * MIB as f32 }, dot: false },
                Line { s: &d.write, color: rgba(pal().disk2, 1.0), fill: None, width: 1.75, lo: Bound::Fixed(0.0), hi: Bound::First, dot: false },
            ],
            None,
        );
    }
    if !(text && now - app.p.last_text >= 0.5) {
        return;
    }
    app.p.last_text = now;
    let t = now - delay;
    let rate = |b: f32| {
        let m = b as f64 / MIB;
        if m >= 100.0 { format!("{m:.0} MB/s") } else { format!("{m:.1} MB/s") }
    };
    let tiles: Vec<DiskTile> = st
        .disks
        .iter()
        .map(|d| {
            let answer = health_of(app, &d.info, now);
            let unknown = if answer.is_some() { "Health not reported" } else { "Checking health" };
            let h = answer.unwrap_or_default();
            let health = match (h.status, h.temp_c) {
                (Some(s), Some(t)) => format!("{s} · {t:.0} °C"),
                (Some(s), None) => s.to_string(),
                (None, Some(t)) => format!("{t:.0} °C"),
                (None, None) => unknown.to_string(),
            };
            let health_ok = h.status.is_none_or(|s| s == "Healthy");
            let (total, free) = d.info.volumes.iter().fold((0u64, 0u64), |(t, f), v| (t + v.total, f + v.free));
            let used_frac = if total > 0 { (total - free) as f32 / total as f32 } else { 0.0 };
            DiskTile {
                name: disk_label(d).into(),
                model: format!("{} · {}", d.info.model, size_text(d.info.size)).into(),
                kind: d.info.kind.clone().into(),
                read: rate(d.read.at(t)).into(),
                write: rate(d.write.at(t)).into(),
                active: format!("{}%", d.active.at(t).round()).into(),
                used_frac,
                used_text: if total > 0 { format!("{} free of {}", size_text(free), size_text(total)) } else { "No volumes with a drive letter".into() }.into(),
                health: health.into(),
                health_ok,
            }
        })
        .collect();
    sync(&app.p.disk_tiles, tiles);
    let _ = live;
}

/// None until the disk has answered for the first time.
fn health_of(app: &mut App, d: &nyx_core::disk::DiskInfo, now: f64) -> Option<nyx_core::disk::Health> {
    let c = app.p.health.entry(d.id.clone()).or_insert(HealthCheck { asked: f64::NEG_INFINITY, last: None, coming: None });
    if let Some(h) = c.coming.as_ref().and_then(|r| r.try_recv().ok()) {
        c.last = Some(h);
        c.coming = None;
    }
    // a minute between questions: temperature and health change slowly
    if c.coming.is_none() && now - c.asked >= 60.0 {
        let (tx, rx) = std::sync::mpsc::channel();
        let index = d.index;
        std::thread::spawn(move || tx.send(nyx_core::disk::health(index)));
        c.asked = now;
        c.coming = Some(rx);
    }
    c.last.clone()
}

/// The space card: progress while a scan runs on this volume, the split once it is done.
fn scan_text(app: &mut App, live: &Live, mount: &str) {
    use std::sync::atomic::Ordering::Relaxed;
    use nyx_core::scan::Cat;
    // NYX_AUTOSCAN=1 starts the scan on its own, for checking it without clicking
    if app.p.scan.is_none() && !mount.is_empty() && std::env::var_os("NYX_AUTOSCAN").is_some() {
        let root = if cfg!(windows) { format!("{mount}\\") } else { mount.to_string() };
        app.p.scan = Some((mount.to_string(), nyx_core::scan::start(&root)));
    }
    let Some((m, s)) = app.p.scan.clone().filter(|(m, _)| m == mount) else {
        live.set_scan_state(0);
        return;
    };
    let _ = m;
    let (files, bytes, skipped) = (s.files.load(Relaxed), s.bytes.load(Relaxed), s.skipped.load(Relaxed));
    let done = s.done.load(Relaxed);
    let cancelled = s.cancel.load(Relaxed);
    live.set_scan_state(if done { 2 } else { 1 });
    let files_text = files.to_string().as_bytes().rchunks(3).rev().map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join(",");
    live.set_scan_note(
        if !done {
            format!("{files_text} files so far · {}", bytes_text(bytes))
        } else {
            let mut n = format!("{files_text} files · {}", bytes_text(bytes));
            if cancelled {
                n += " · stopped early";
            }
            if skipped > 0 {
                n += &format!(" · {skipped} folders could not be read");
            }
            n
        }
        .into(),
    );
    let color = |c: Cat| {
        let p = pal();
        let rgb = match c {
            Cat::Games => p.gpu,
            Cat::Apps => p.cpu,
            Cat::System => themes::rgb(p.cached),
            Cat::Videos => p.disk2,
            Cat::Images => p.mem,
            Cat::Music => p.net,
            Cat::Documents => p.net2,
            Cat::Archives => p.disk,
            Cat::Developer => themes::rgb(p.violet),
            Cat::RecycleBin => themes::rgb(p.warn),
            Cat::Other => themes::rgb(p.t3),
        };
        Color::from_rgb_u8(rgb[0], rgb[1], rgb[2])
    };
    let total = bytes.max(1) as f32;
    let mut parts: Vec<(Cat, u64)> = Cat::ALL.iter().map(|&c| (c, s.cat_bytes(c))).filter(|&(_, b)| b > 0).collect();
    parts.sort_by(|a, b| b.1.cmp(&a.1));
    // "Other" goes last whatever its size, so the named parts read first
    if let Some(i) = parts.iter().position(|p| p.0 == Cat::Other) {
        let o = parts.remove(i);
        parts.push(o);
    }
    sync(
        &app.p.scan_parts,
        parts
            .iter()
            .enumerate()
            // seven named parts, and Other when it is there
            .filter(|(i, (c, _))| *i < 7 || *c == Cat::Other)
            .map(|(_, &(c, b))| MemSeg { label: c.name().into(), value: bytes_text(b).into(), frac: b as f32 / total, color: color(c), tip: SharedString::default() })
            .collect(),
    );
    if done {
        let top = s.top.lock().unwrap().iter().take(4).map(|(n, b)| Stat { label: n.clone().into(), value: bytes_text(*b).into() }).collect();
        sync(&app.p.scan_top, top);
    } else {
        sync(&app.p.scan_top, Vec::new());
    }
}

/// The updater runs on its own threads; show where it is, and announce a new version once.
pub fn updates(app: &mut App, live: &Live) {
    let u = app.p.upd.lock().unwrap().clone();
    if u.version == app.p.last_upd {
        return;
    }
    app.p.last_upd = u.version;
    use nyx_core::update::Phase;
    let (phase, note) = match u.phase {
        Phase::Idle => (0, "Nyx checks for a new version when it starts.".to_string()),
        Phase::Checking => (1, "Checking for a new version…".into()),
        Phase::Current => (2, "Nyx is up to date.".into()),
        Phase::Available => (3, format!("Version {} is available.", u.latest)),
        Phase::Downloading if u.progress > 0.0 => (4, format!("Downloading version {}… {:.0}%", u.latest, u.progress * 100.0)),
        Phase::Downloading => (4, format!("Downloading version {}…", u.latest)),
        Phase::Ready => (5, format!("Version {} is installed and starts the next time Nyx opens, or restart now.", u.latest)),
        Phase::Failed => (6, u.error.clone()),
    };
    live.set_upd_phase(phase);
    live.set_upd_note(note.into());
    if u.phase == Phase::Available && app.settings.auto_update {
        // updating by itself: download now, quietly; the new version runs from the next start
        nyx_core::update::install(&app.p.upd);
    } else if u.phase == Phase::Available && app.p.told != u.latest {
        app.p.told = u.latest.clone();
        live.set_toast(format!("Nyx {} is available. Update it in Settings, About Nyx.", u.latest).into());
    }
}

/// The per-core view: builds the groups and lanes once (and again if the processor count
/// changes), draws an eighth of the sparklines each frame, and keeps the summary line current.
pub fn core_lanes(app: &mut App, live: &Live, st: &State, r: f64, now_t: f64, dpr: f32, opts: &Opts) {
    let n = st.cores.len();
    if app.core_n != n {
        app.core_n = n;
        // the system's grouping when it covers every processor once, else one group per processor
        let mut groups: Vec<Vec<usize>> = st.hw.cores.iter().map(|g| g.iter().copied().filter(|&i| i < n).collect::<Vec<_>>()).filter(|g| !g.is_empty()).collect();
        if groups.iter().map(|g| g.len()).sum::<usize>() != n {
            groups = (0..n).map(|i| vec![i]).collect();
        }
        let lane = |i: usize| CoreLane { name: format!("CPU {i}").into(), index: i as i32, chart: if i < CORE_SPARKS { (CORE_SPARK + i) as i32 } else { -1 } };
        let block = |(k, g): (usize, &Vec<usize>)| CoreGroup {
            name: format!("Core {}", k + 1).into(),
            lanes: ModelRc::new(VecModel::from(g.iter().map(|&i| lane(i)).collect::<Vec<_>>())),
        };
        let all: Vec<CoreGroup> = groups.iter().enumerate().map(block).collect();
        let half = all.len().div_ceil(2);
        live.set_core_groups_a(ModelRc::new(VecModel::from(all[..half].to_vec())));
        live.set_core_groups_b(ModelRc::new(VecModel::from(all[half..].to_vec())));
    }
    // an eighth of the sparklines each frame: each one moves 7.5 times a second, a third of a
    // pixel at the 2.5 pixels a second they scroll, which still looks smooth
    for (i, s) in st.cores.iter().enumerate().take(CORE_SPARKS) {
        if (i as u64 + app.frame) % 8 == 0 {
            app.render_chart(CORE_SPARK + i, dpr, now_t, opts, &[Line {
                s,
                color: rgba(pal().cpu, 1.0),
                fill: Some(rgba(pal().cpu, 0.16)),
                width: 1.5,
                lo: Bound::Fixed(0.0),
                hi: Bound::Fixed(100.0),
                dot: false,
            }], None);
        }
    }
    if app.frame % 30 != 0 {
        return;
    }
    let now: Vec<f32> = st.cores.iter().map(|s| s.at(r)).collect();
    if let (Some((hi, &hv)), Some((lo, &lv))) = (
        now.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)),
        now.iter().enumerate().min_by(|a, b| a.1.total_cmp(b.1)),
    ) {
        let avg = now.iter().sum::<f32>() / now.len() as f32;
        let note = format!("Average {}% · busiest CPU {hi} at {}% · quietest CPU {lo} at {}%", avg.round(), hv.round(), lv.round());
        if live.get_core_note() != note.as_str() {
            live.set_core_note(note.into());
        }
    }
}

/// The Power page: asks for a fresh reading every two seconds, and shows the last one.
pub fn power(app: &mut App, live: &Live, now: f64) {
    if now - app.p.power_at >= 2.0 {
        app.p.power_at = now;
        let slot = app.p.power.clone();
        let _ = std::thread::Builder::new().name("nyx-power".into()).spawn(move || {
            let r = (nyx_core::power::batteries(), nyx_core::power::plans());
            *slot.lock().unwrap() = Some(r);
        });
    }
    let Some((bats, plans)) = app.p.power.lock().unwrap().take() else { return };
    let hm = |s: f64| {
        let m = (s / 60.0).round() as u64;
        if m >= 60 { format!("{} h {} min", m / 60, m % 60) } else { format!("{m} min") }
    };
    let cards: Vec<BatteryCard> = bats.iter().map(|b| battery_card(b, &hm)).collect();
    let own = bats.iter().find(|b| !b.ups);
    let note = match own {
        Some(b) if !b.plugged => "On battery".to_string(),
        Some(_) => "Plugged in".to_string(),
        None if bats.iter().any(|b| b.ups && !b.plugged) => "On UPS battery".to_string(),
        None => "On mains power".to_string(),
    };
    live.set_power_note(note.into());
    live.set_batteries(ModelRc::new(VecModel::from(cards)));
    live.set_power_plan_note(
        if plans.is_empty() {
            if cfg!(windows) { "Windows did not list any power plans." } else { "Install power-profiles-daemon to switch power profiles." }
        } else {
            "Switching needs no administrator rights."
        }
        .into(),
    );
    live.set_power_plans(ModelRc::new(VecModel::from(plans.into_iter().map(|p| PowerPlan { id: p.id.into(), name: p.name.into(), active: p.active }).collect::<Vec<_>>())));
}

/// "Today 2:14 PM", "Yesterday 9:03 AM", "Mon 9:03 AM", or "Nov 27" further back
fn when_text(unix: u64, now_unix: u64) -> String {
    use nyx_core::problems::local;
    let (Some(t), Some(n)) = (local(unix), local(now_unix)) else { return String::new() };
    let h = if t.hour % 12 == 0 { 12 } else { t.hour % 12 };
    let clock = format!("{h}:{:02} {}", t.minute, if t.hour < 12 { "AM" } else { "PM" });
    // whole calendar days between the two local dates
    let day_no = |l: &nyx_core::problems::Local| {
        let (y, m) = if l.month <= 2 { (l.year as i64 - 1, l.month as i64 + 9) } else { (l.year as i64, l.month as i64 - 3) };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * m + 2) / 5 + l.day as i64
    };
    let diff = day_no(&n) - day_no(&t);
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    if diff == 0 {
        format!("Today {clock}")
    } else if diff == 1 {
        format!("Yesterday {clock}")
    } else if diff < 7 {
        format!("{} {clock}", DAYS[t.weekday as usize % 7])
    } else {
        format!("{} {}", MONTHS[(t.month as usize).saturating_sub(1) % 12], t.day)
    }
}

/// The Recent problems page: reads the last week when the page opens and every minute while
/// it stays open (on a thread: the event log takes about a tenth of a second), then shows it
/// grouped, newest first.
pub fn problems(app: &mut App, live: &Live, now: f64) {
    if now - app.p.problems_at >= 60.0 {
        app.p.problems_at = now;
        let slot = app.p.problems.clone();
        let _ = std::thread::Builder::new().name("nyx-problems".into()).spawn(move || {
            let r = nyx_core::problems::recent(7);
            *slot.lock().unwrap() = Some(r);
        });
    }
    let fresh = app.p.problems.lock().unwrap().take();
    let fresh = match fresh {
        Some(list) => {
            app.p.problem_list = list;
            true
        }
        None => false,
    };
    let filter = live.get_problems_filter();
    let key = (filter, app.p.problem_list.len() as u64 ^ app.p.problem_list.first().map(|p| p.when).unwrap_or(0));
    if !fresh && app.p.problems_shown == key {
        return;
    }
    app.p.problems_shown = key;
    use nyx_core::problems::Kind;
    const ORDER: [Kind; 8] = [Kind::Crash, Kind::Hang, Kind::BlueScreen, Kind::Restart, Kind::Driver, Kind::Disk, Kind::Hardware, Kind::Error];
    let idx = |k: Kind| ORDER.iter().position(|&o| o == k).unwrap_or(7) as i32;
    let now_unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // the same problem again is one row with a count; the list is newest first, so the first one seen is the latest
    let mut rows: Vec<(ProblemRow, String)> = Vec::new();
    for p in &app.p.problem_list {
        let k = idx(p.kind);
        if filter >= 0 && k != filter {
            continue;
        }
        let group = format!("{k}|{}|{}", p.title, p.detail);
        if let Some(r) = rows.iter_mut().find(|r| r.1 == group) {
            r.0.count += 1;
        } else {
            rows.push((ProblemRow { kind: k, title: p.title.clone().into(), detail: p.detail.clone().into(), when: when_text(p.when, now_unix).into(), count: 1 }, group));
        }
    }
    let kinds: Vec<ProblemKind> = ORDER
        .iter()
        .filter_map(|&k| {
            let n = app.p.problem_list.iter().filter(|p| p.kind == k).count();
            (n > 0).then(|| ProblemKind { kind: idx(k), label: k.label().into(), count: n as i32 })
        })
        .collect();
    let total = app.p.problem_list.len();
    live.set_problems_note(if total == 0 { "Last 7 days".into() } else { format!("{total} in the last 7 days").into() });
    live.set_problem_kinds(ModelRc::new(VecModel::from(kinds)));
    live.set_problems(ModelRc::new(VecModel::from(rows.into_iter().map(|r| r.0).collect::<Vec<_>>())));
}

/// One battery's card on the Power page: a laptop's own, or a UPS with what it reports about itself.
fn battery_card(b: &nyx_core::power::Battery, hm: &dyn Fn(f64) -> String) -> BatteryCard {
    let mut stats: Vec<(&str, String)> = Vec::new();
    let joined = |parts: &[String]| parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(" \u{00b7} ");
    if let Some(u) = &b.ups_info {
        let on_battery = u.on_battery;
        let mut state = match (on_battery, u.runtime) {
            (true, Some(r)) => format!("On battery, {} left", hm(r as f64)),
            (true, None) => "On battery".to_string(),
            (false, Some(r)) => format!("On mains power \u{00b7} {} of backup at this load", hm(r as f64)),
            (false, None) => "On mains power".to_string(),
        };
        for (on, what) in [(u.overload, "overloaded"), (u.replace_battery, "battery needs replacing"), (u.low_battery && on_battery, "battery low")] {
            if on {
                state.push_str(&format!(" \u{00b7} {what}"));
            }
        }
        if let Some(r) = u.runtime {
            stats.push(("Backup time", hm(r as f64)));
        }
        // the watt rating: reported, or estimated from the VA rating (home UPSes give about 0.6 W per VA)
        let (rated_w, estimated) = match (u.rated_w, u.rated_va) {
            (Some(w), _) => (Some(w), false),
            (None, Some(va)) => (Some((va * 0.6 / 10.0).round() * 10.0), true),
            _ => (None, false),
        };
        let about = if estimated { "about " } else { "" };
        if let Some(l) = u.load {
            stats.push(("Load", match rated_w { Some(w) => format!("{l:.0}% of {about}{w:.0} W"), None => format!("{l:.0}%") }));
        }
        match (u.power_w, u.load, rated_w) {
            (Some(w), _, _) => stats.push(("Power draw", format!("{w:.0} W"))),
            (None, Some(l), Some(r)) => stats.push(("Power draw", format!("{about}{:.0} W", l / 100.0 * r))),
            _ => {}
        }
        if u.input_v.is_some() || u.input_hz.is_some() {
            stats.push(("Input", joined(&[u.input_v.map(|v| format!("{v:.1} V")).unwrap_or_default(), u.input_hz.map(|h| format!("{h:.1} Hz")).unwrap_or_default()])));
        }
        if let Some(v) = u.output_v {
            stats.push(("Output", format!("{v:.1} V")));
        }
        if u.battery_v.is_some() || !b.chemistry.is_empty() {
            stats.push(("Battery", joined(&[u.battery_v.map(|v| format!("{v:.1} V")).unwrap_or_default(), b.chemistry.clone()])));
        }
        stats.push(("Battery condition", if u.replace_battery { "Replace soon".into() } else { "Good".into() }));
        let name = if u.product.is_empty() { "UPS".to_string() } else { format!("UPS \u{00b7} {}", u.product) };
        return BatteryCard {
            name: name.into(),
            percent: u.charge.unwrap_or(b.percent),
            state: state.into(),
            charging: !on_battery,
            stats: ModelRc::new(VecModel::from(stats.into_iter().map(|(l, v)| Stat { label: l.into(), value: v.into() }).collect::<Vec<_>>())),
        };
    }
    let left = b.seconds_left();
    let state = if b.ups && b.plugged {
        // a UPS tops itself up all the time; what matters is that it is on mains power
        "On mains power".to_string()
    } else if b.charging {
        match left { Some(s) => format!("Charging, full in {}", hm(s)), None => "Charging".into() }
    } else if b.plugged {
        if b.ups { "On mains power".into() } else if b.percent >= 99.5 { "Fully charged".into() } else { "Plugged in, not charging".into() }
    } else {
        match left { Some(s) => format!("On battery, {} left", hm(s)), None => "On battery".into() }
    };
    if let Some(s) = left {
        stats.push((if b.charging { "Time to full" } else if b.plugged { "Time left" } else { "Time to empty" }, hm(s)));
    }
    if let Some(r) = b.rate_w.filter(|r| r.abs() >= 0.05) {
        stats.push((if r > 0.0 { "Charging at" } else { "Using" }, format!("{:.1} W", r.abs())));
    }
    if let Some(n) = b.now_wh {
        stats.push(("Charge now", format!("{n:.1} Wh")));
    }
    if let Some(f) = b.full_wh {
        stats.push(("Full charge", format!("{f:.1} Wh")));
    }
    if let Some(d) = b.design_wh {
        stats.push(("When new", format!("{d:.1} Wh")));
    }
    if let Some(h) = b.health() {
        stats.push(("Health", format!("{}% of when new", h.round())));
    }
    if let Some(c) = b.cycles {
        stats.push(("Charge cycles", c.to_string()));
    }
    if let Some(v) = b.volts {
        stats.push(("Voltage", format!("{v:.2} V")));
    }
    if !b.chemistry.is_empty() {
        stats.push(("Chemistry", b.chemistry.clone()));
    }
    let model = joined(&[b.maker.clone(), b.model.clone()]);
    if !model.is_empty() {
        stats.push(("Model", model));
    }
    BatteryCard {
        name: b.name.clone().into(),
        percent: b.percent,
        state: state.into(),
        charging: b.charging,
        stats: ModelRc::new(VecModel::from(stats.into_iter().map(|(l, v)| Stat { label: l.into(), value: v.into() }).collect::<Vec<_>>())),
    }
}
