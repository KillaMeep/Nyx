#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod chart;
mod procs;
mod glass;
mod nav;
mod titlebar;
mod drops;
mod themes;
use themes::pal;

use std::cell::RefCell;

use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chart::{Bound, Chart, Line, Opts};
use nyx_core::{FAST_HZ, ProcAction, ProcStatus, SLOW_HZ, Sampler, clock, open_location, proc_action};
use slint::{Color, ComponentHandle, Image, Model, SharedString, Timer, TimerMode, VecModel};

slint::include_modules!();

const N_CHARTS: usize = pages::LAST_CHART + 1;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const MIB: f64 = 1024.0 * 1024.0;

fn rgba(c: [u8; 3], a: f32) -> [u8; 4] {
    [c[0], c[1], c[2], (a * 255.0) as u8]
}

struct App {
    sampler: Sampler,
    charts: Vec<Chart>,
    sizes: Vec<(f32, f32)>,
    images: Rc<VecModel<Image>>,
    /// axis labels per graph: the value at the top line and at the middle line
    axis_top: Rc<VecModel<SharedString>>,
    axis_mid: Rc<VecModel<SharedString>>,
    axis_at: Vec<f32>,
    rows: Rc<VecModel<ProcRow>>,
    query: String,
    procs: procs::Procs,
    last_gen: u64,
    last_text: f64,
    last_sort: f64,
    /// the process table was last built as a tree
    last_tree: bool,
    toast_until: f64,
    nav: nav::History,
    frame: u64,
    cores: Rc<VecModel<f32>>,
    /// each logical processor's sparkline in the per-core view (path commands)
    /// processors the per-core view was built for
    core_n: usize,
    cpu_stats: Rc<VecModel<Stat>>,
    cpu_figs: Rc<VecModel<Stat>>,
    mem_stats: Rc<VecModel<Stat>>,
    mem_figs: Rc<VecModel<Stat>>,
    mem_comp: Rc<VecModel<MemSeg>>,
    facts: Rc<VecModel<Stat>>,
    cb_time: f64,
    p: pages::PageModels,
    last_page: i32,
    settings: prefs::Settings,
    /// small graphs are considered every very frames
    every: u64,
    last_clean: f64,
}

fn gb(b: f64) -> String {
    format!("{:.1}", b / GIB)
}

fn mem_text(bytes: u64) -> String {
    let mb = bytes as f64 / MIB;
    if mb >= 1024.0 { format!("{:.1} GB", mb / 1024.0) } else { format!("{:.0} MB", mb) }
}

fn opt_bytes(v: Option<u64>) -> String {
    v.map(|b| mem_text(b)).unwrap_or_else(|| "Not reported".into())
}

fn duration_text(secs: u64) -> String {
    let (d, h, m) = (secs / 86400, secs / 3600 % 24, secs / 60 % 60);
    if d > 0 { format!("{d} d {h} h {m} min") } else if h > 0 { format!("{h} h {m} min") } else { format!("{m} min") }
}

fn hue_color(name: &str) -> Color {
    let mut h: u32 = 0;
    for c in name.chars() {
        h = (h.wrapping_mul(31).wrapping_add(c as u32)) % 360;
    }
    // HSL(h, 46%, 72%)
    let (s, l) = (0.46f32, 0.72f32);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h as f32 / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    Color::from_rgb_f32(r + m, g + m, b + m)
}

fn ago(age: f64) -> String {
    let s = age.round() as i64;
    if s <= 0 { "Now".into() } else { format!("{s} s ago") }
}

/// Updates a model in place so Slint only repaints rows that actually changed.
fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, items: Vec<T>) {
    if model.row_count() != items.len() {
        model.set_vec(items);
        return;
    }
    for (i, it) in items.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&it) {
            model.set_row_data(i, it);
        }
    }
}

fn stats(model: &VecModel<Stat>, items: &[(&str, String)]) {
    sync(model, items.iter().map(|(l, v)| Stat { label: SharedString::from(*l), value: SharedString::from(v.as_str()) }).collect());
}

/// Sets a string property only when its text changes.
macro_rules! set_text {
    ($live:expr, $get:ident, $set:ident, $val:expr) => {{
        let v: SharedString = $val.into();
        if $live.$get() != v {
            $live.$set(v);
        }
    }};
}

mod pages;
mod prefs;

impl App {
    /// Sets graph `id`'s display unit and labels its scale with `fmt` (top line and middle line).
    /// Call it before drawing; the labels follow the scale the graph is heading to.
    fn axis(&mut self, id: usize, unit: f32, fmt: impl Fn(f32) -> String) {
        self.charts[id].unit = unit;
        let s = self.charts[id].scale;
        if s > 0.0 && s != self.axis_at[id] {
            self.axis_at[id] = s;
            self.axis_top.set_row_data(id, fmt(s).into());
            self.axis_mid.set_row_data(id, fmt(s / 2.0).into());
        }
    }

    fn render_chart(&mut self, id: usize, dpr: f32, now: f64, o: &Opts, lines: &[Line], hover: Option<f64>) {
        let (w, h) = self.sizes[id];
        let (pw, ph) = ((w * dpr).round() as u32, (h * dpr).round() as u32);
        if let Some(img) = self.charts[id].render(pw, ph, dpr, now, o, lines, hover) {
            if std::env::var_os("NYX_NOIMG").is_none() { self.images.set_row_data(id, img); }
        }
    }
}

fn main() -> Result<(), slint::PlatformError> {
    // arguments handed over by the copy that started Nyx through the "run as administrator" task
    let mut handed: Vec<String> = Vec::new();
    // the elevated cleaner: does its work and exits without opening a window
    {
        let args: Vec<String> = std::env::args().collect();
        if args.get(1).map(|s| s.as_str()) == Some("--clean-helper") {
            std::process::exit(nyx_core::clean::helper_main(&args[2..]));
        }
        // the elevated helper that sets up or removes the "run as administrator" task
        if args.get(1).map(|s| s.as_str()) == Some("--admin-task") {
            std::process::exit(nyx_core::admin::helper_main(&args[2..]));
        }
        if args.iter().any(|a| a == "--from-task") {
            let (exe, rest) = nyx_core::admin::take_handoff();
            let me = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
            if let Some(exe) = exe.filter(|e| e.to_lowercase() != me && std::path::Path::new(e).exists()) {
                // another copy of Nyx asked (the task points at whichever set it up): start that one,
                // which inherits the rights, and close
                let mut pass = rest.clone();
                pass.push("--no-elevate".into());
                if std::process::Command::new(&exe).args(&pass).spawn().is_ok() {
                    return Ok(());
                }
            }
            handed = rest;
        }
        // "run as administrator without asking": start the elevated copy through the task and close
        if cfg!(windows)
            && !args.iter().any(|a| a == "--from-task" || a == "--no-elevate")
            && !nyx_core::clean::is_elevated()
            && nyx_core::admin::task_exists()
            && nyx_core::admin::launch_through_task(&args[1..])
        {
            return Ok(());
        }
    }
    // The software renderer keeps Nyx at a fraction of the memory a GPU context costs (about 35 MB
    // instead of 115 MB); SLINT_BACKEND still overrides it.
    if std::env::var_os("SLINT_BACKEND").is_none() {
        // always created with per-pixel alpha, so translucency can be turned on and off without a restart
        slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name("software".into())
            .with_winit_window_attributes_hook(|a| {
                // NYX_BACKGROUND: open without taking focus (for screenshots taken while someone works)
                let quiet = std::env::var_os("NYX_BACKGROUND").is_some();
                a.with_transparent(true).with_active(!quiet)
            })
            .select()?;
    }
    let ui = AppWindow::new()?;
    let live = ui.global::<Live>();
    let images = Rc::new(VecModel::from(vec![Image::default(); N_CHARTS]));
    let rows = Rc::new(VecModel::<ProcRow>::default());
    live.set_charts(images.clone().into());
    let axis_top = Rc::new(VecModel::from(vec![SharedString::default(); N_CHARTS]));
    let axis_mid = Rc::new(VecModel::from(vec![SharedString::default(); N_CHARTS]));
    live.set_axis_top(axis_top.clone().into());
    live.set_axis_mid(axis_mid.clone().into());
    live.set_procs(rows.clone().into());
    // "nyx --page cpu" or "--page memory" opens on that page
    let settings = prefs::Settings::load();
    let mut args: Vec<String> = std::env::args().collect();
    // started by the task: take the arguments the first copy was given
    args.extend(handed);
    // automatic cleaning needs administrator rights for its deeper steps; ask once, when Nyx opens,
    // rather than in the middle of whatever the person is doing later
    if cfg!(windows)
        && settings.auto_clean
        && nyx_core::clean::needs_admin(&settings.clean)
        && !nyx_core::clean::is_elevated()
        && !args.iter().any(|a| a == "--no-elevate")
    {
        let mut pass: Vec<&str> = args.iter().skip(1).map(|s| s.as_str()).collect();
        pass.push("--no-elevate");
        if let Ok(true) = nyx_core::clean::relaunch_elevated(&pass) {
            return Ok(());
        }
    }
    live.set_page(settings.start_page());
    if let Some(i) = args.iter().position(|a| a == "--page") {
        live.set_page(match args.get(i + 1).map(|s| s.as_str()) { Some("cpu") => 1, Some("memory") => 2, Some("gpu") => 3, Some("disk") => 4, Some("network") => 5, Some("startup") => 6, Some("services") => 7, Some("overview") => 8, Some("settings") => 9, Some("power") => 10, Some("problems") => 11, Some("locks") => 12, _ => 0 });
    }
    // "--select 1234" (or "--select self") opens with that process selected
    if let Some(i) = args.iter().position(|a| a == "--select") {
        let pid = match args.get(i + 1).map(|s| s.as_str()) {
            Some("self") => Some(std::process::id() as i32),
            v => v.and_then(|s| s.parse().ok()),
        };
        if let Some(pid) = pid {
            live.set_page(0);
            // through the same callback a click uses, once the first process sample is in
            let w = ui.as_weak();
            Timer::single_shot(Duration::from_millis(3000), move || {
                if let Some(ui) = w.upgrade() {
                    ui.global::<Live>().invoke_select(pid);
                }
            });
        }
    }
    // "--lock C:\path" opens the File in use page on that file
    if let Some(path) = args.iter().position(|a| a == "--lock").and_then(|i| args.get(i + 1)).cloned() {
        live.set_page(12);
        live.set_lock_path(path.clone().into());
        let w = ui.as_weak();
        Timer::single_shot(Duration::from_millis(300), move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<Live>().invoke_lock_check(path.into());
            }
        });
    }
    // "--tree" shows the process table as a tree
    if args.iter().any(|a| a == "--tree") {
        live.set_proc_tree(true);
    }
    // "--page cores" opens the CPU page on its logical processors
    if args.iter().any(|a| a == "cores") && args.iter().any(|a| a == "--page") {
        live.set_page(1);
        live.set_cpu_per_core(true);
    }
    // "--page about" opens Settings on About Nyx
    if args.iter().any(|a| a == "about") && args.iter().any(|a| a == "--page") {
        live.set_page(9);
        live.set_s_section(3);
    }
    // "--disk 2" opens the Disks page on disk 2's details
    if let Some(i) = args.iter().position(|a| a == "--disk") {
        live.set_page(4);
        live.set_disk_sel(args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(0));
        live.set_disk_detail(true);
    }
    live.set_version(env!("CARGO_PKG_VERSION").into());
    live.set_proc_gpu_chart(pages::PROC_GPU as i32);
    live.set_os(if cfg!(windows) { "Windows".into() } else if cfg!(target_os = "linux") { "Linux".into() } else { "Unknown OS".into() });

    let app = Rc::new(RefCell::new(App {
        sampler: Sampler::start(),
        charts: (0..N_CHARTS).map(|_| Chart::default()).collect(),
        sizes: vec![(0.0, 0.0); N_CHARTS],
        images,
        axis_top: axis_top.clone(),
        axis_mid: axis_mid.clone(),
        axis_at: vec![f32::NAN; N_CHARTS],
        rows,
        query: String::new(),
        procs: Default::default(),
        last_gen: 0,
        last_text: -1.0,
        last_sort: -10.0,
        last_tree: false,
        toast_until: 0.0,
        nav: Default::default(),
        frame: 0,
        cores: Rc::new(VecModel::default()),
        core_n: 0,
        cpu_stats: Rc::new(VecModel::default()),
        cpu_figs: Rc::new(VecModel::default()),
        mem_stats: Rc::new(VecModel::default()),
        mem_figs: Rc::new(VecModel::default()),
        mem_comp: Rc::new(VecModel::default()),
        facts: Rc::new(VecModel::default()),
        cb_time: 0.0,
        p: pages::PageModels::new(&live),
        last_page: -1,
        every: 2,
        settings,
        last_clean: -1e9,
    }));

    {
        let a = app.borrow();
        live.set_cores(a.cores.clone().into());
        live.set_cpu_stats(a.cpu_stats.clone().into());
        live.set_cpu_figs(a.cpu_figs.clone().into());
        live.set_mem_stats(a.mem_stats.clone().into());
        live.set_mem_figs(a.mem_figs.clone().into());
        live.set_mem_comp(a.mem_comp.clone().into());
        live.set_d_facts(a.facts.clone().into());
    }
    {
        let st = app.borrow().sampler.state().cpu.clone();
        live.set_cpu_name(st.brand.clone().into());
    }

    let a = app.clone();
    live.on_chart_size(move |id, w, h| {
        if std::env::var_os("NYX_DEBUG").is_some() { eprintln!("chart {id}: {w} x {h}"); }
        if let Some(s) = a.borrow_mut().sizes.get_mut(id as usize) {
            *s = (w, h);
        }
    });
    live.set_size_epoch(1);
    let a = app.clone();
    live.on_query_changed(move |q| a.borrow_mut().query = q.to_string());
    let (a, w) = (app.clone(), ui.as_weak());
    live.on_sort(move |col| {
        let ui = w.unwrap();
        let l = ui.global::<Live>();
        if l.get_sort_col() == col {
            l.set_sort_desc(!l.get_sort_desc());
        } else {
            l.set_sort_col(col);
            l.set_sort_desc(col >= 2);
        }
        let mut app = a.borrow_mut();
        app.procs.clear_order();
        app.last_gen = 0;
    });
    let (a, w) = (app.clone(), ui.as_weak());
    live.on_select(move |pid| {
        w.unwrap().global::<Live>().set_selected_pid(pid);
        let mut app = a.borrow_mut();
        app.charts[4] = Chart::default();
        app.charts[5] = Chart::default();
        app.last_text = -1.0;
    });

    let toast = {
        let (a, w) = (app.clone(), ui.as_weak());
        move |msg: String| {
            w.unwrap().global::<Live>().set_toast(msg.into());
            a.borrow_mut().toast_until = clock() + 3.5;
        }
    };
    let (a, w, t) = (app.clone(), ui.as_weak(), toast.clone());
    live.on_end_task(move |pid| {
        if pid < 0 {
            return;
        }
        let name = a.borrow().sampler.state().procs.iter().find(|p| p.pid == pid as u32).map(|p| p.name.clone()).unwrap_or_default();
        match proc_action(pid as u32, ProcAction::End) {
            Ok(()) => {
                w.unwrap().global::<Live>().set_selected_pid(-1);
                t(format!("Ended {name}"));
            }
            Err(e) => t(e),
        }
    });
    // the space scan of the selected disk's first volume, and Windows Disk Cleanup for it
    let (a, w) = (app.clone(), ui.as_weak());
    live.on_scan_start(move || {
        let ui = w.unwrap();
        let l = ui.global::<Live>();
        let mount = l.get_scan_target().to_string();
        if mount.is_empty() {
            return;
        }
        let root = if cfg!(windows) { format!("{mount}\\") } else { mount.clone() };
        a.borrow_mut().p.scan = Some((mount, nyx_core::scan::start(&root)));
        l.set_scan_state(1);
    });
    let a = app.clone();
    live.on_scan_cancel(move || {
        if let Some((_, s)) = &a.borrow().p.scan {
            s.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    let (w, t) = (ui.as_weak(), toast.clone());
    live.on_disk_cleanup(move || {
        let mount = w.unwrap().global::<Live>().get_scan_target().to_string();
        let letter = mount.trim_end_matches(':').to_string();
        if cfg!(windows) && !letter.is_empty() {
            if std::process::Command::new("cleanmgr.exe").args(["/d", &letter]).spawn().is_err() {
                t("Could not open Disk Cleanup".into());
            }
        }
    });
    let (a, w, t) = (app.clone(), ui.as_weak(), toast.clone());
    live.on_restart_task(move |pid| {
        if pid < 0 {
            return;
        }
        let p = a.borrow().sampler.state().procs.iter().find(|p| p.pid == pid as u32).cloned();
        let Some(p) = p else { return };
        // the button's label can trail the selection by a moment: only shell parts are restarted
        if !nyx_core::restartable(&p.name) {
            let msg = match proc_action(p.pid, ProcAction::End) {
                Ok(()) => {
                    w.unwrap().global::<Live>().set_selected_pid(-1);
                    format!("Ended {}", p.name)
                }
                Err(e) => e,
            };
            t(msg);
            return;
        }
        let shown = a.borrow().procs.display_name(&p);
        match nyx_core::restart(&[p.pid], &p.name, &p.exe) {
            Ok(()) => {
                w.unwrap().global::<Live>().set_selected_pid(-1);
                t(format!("Restarting {shown}"));
            }
            Err(e) => t(e),
        }
    });
    let (a, t) = (app.clone(), toast.clone());
    live.on_suspend(move |pid| {
        if pid < 0 {
            return;
        }
        // the app and the sampler state are released before the toast, which borrows the app itself
        let msg = {
            let app = a.borrow();
            let mut st = app.sampler.state();
            let pid = pid as u32;
            let was = st.suspended.contains(&pid);
            match proc_action(pid, if was { ProcAction::Resume } else { ProcAction::Suspend }) {
                Ok(()) => {
                    if was { st.suspended.remove(&pid); } else { st.suspended.insert(pid); }
                    if let Some(p) = st.procs.iter_mut().find(|p| p.pid == pid) {
                        p.status = if was { ProcStatus::Running } else { ProcStatus::Suspended };
                    }
                    st.proc_gen += 1;
                    if was { "Resumed".to_string() } else { "Suspended. Resume it from the same button.".to_string() }
                }
                Err(e) => e,
            }
        };
        t(msg);
    });
    let (a, t) = (app.clone(), toast.clone());
    live.on_open_location(move |pid| {
        let path = a.borrow().sampler.state().procs.iter().find(|p| p.pid == pid as u32).map(|p| p.exe.clone()).unwrap_or_default();
        if path.is_empty() {
            t("Windows does not reveal the location of this process.".into());
        } else if let Err(e) = open_location(&path) {
            t(e);
        }
    });

    let (w, a) = (ui.as_weak(), app.clone());
    live.on_sensors_enable(move || {
        let Some(ui) = w.upgrade() else { return };
        let l = ui.global::<Live>();
        if !nyx_core::clean::is_elevated() {
            // the driver can only be used with administrator rights: send them to the switch for that
            l.set_s_section(1);
            l.set_page(9);
            l.set_toast("Turn on Run as administrator without asking: that also sets up temperature and fans.".into());
            return;
        }
        l.set_cpu_temp_state(4);
        let (w, shared) = (w.clone(), a.borrow().sampler.shared());
        std::thread::spawn(move || {
            let r = nyx_core::sensors::install_pawnio();
            if let Ok(mut s) = shared.lock() {
                s.sensor_retry = true;
            }
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = w.upgrade() {
                    let l = ui.global::<Live>();
                    if let Err(e) = r {
                        l.set_cpu_temp_state(1);
                        l.set_toast(e.into());
                    }
                }
            });
        });
    });

    // temperature and fans are on by default: running as administrator without the driver, Nyx
    // installs it (once per run, a few seconds after opening)
    if cfg!(windows) && nyx_core::clean::is_elevated() && !nyx_core::sensors::pawnio_present() {
        let w = ui.as_weak();
        Timer::single_shot(Duration::from_secs(3), move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<Live>().invoke_sensors_enable();
            }
        });
    }

    let w = ui.as_weak();
    live.on_lock_check(move |path| {
        let Some(ui) = w.upgrade() else { return };
        let l = ui.global::<Live>();
        if path.trim().is_empty() || l.get_lock_busy() {
            return;
        }
        l.set_lock_busy(true);
        l.set_lock_note("".into());
        let (w, path) = (w.clone(), path.to_string());
        std::thread::spawn(move || {
            let r = nyx_core::lockers::who_uses(&path);
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = w.upgrade() else { return };
                let l = ui.global::<Live>();
                l.set_lock_busy(false);
                let (rows, note) = match r {
                    Ok(v) if v.is_empty() => (Vec::new(), "Nothing has it open.".to_string()),
                    Ok(v) => {
                        use nyx_core::lockers::How;
                        let holding = v.iter().filter(|x| x.how == How::Holds).count();
                        let showing = v.len() - holding;
                        let rows = v
                            .into_iter()
                            .map(|x| LockRow {
                                pid: x.pid as i32,
                                name: if x.name.is_empty() { format!("PID {}", x.pid) } else { x.name }.into(),
                                sub: match x.how {
                                    How::Holds if x.service.is_empty() => format!("PID {} \u{00b7} holds it open", x.pid),
                                    How::Holds => format!("PID {} \u{00b7} service {} \u{00b7} holds it open", x.pid, x.service),
                                    How::Shows => format!("PID {} \u{00b7} shows it in a window, without locking it", x.pid),
                                    How::ProbablyShows => format!("PID {} \u{00b7} a window shows a file of this name, without locking it", x.pid),
                                }
                                .into(),
                                lines: x.files.len().min(4) as i32,
                                files: {
                                    // the folder itself shows as such; past four files, a count of the rest
                                    let mut v: Vec<String> = x.files.iter().take(if x.files.len() > 4 { 3 } else { 4 }).map(|f| if f.is_empty() { "The folder itself (open as a working folder or in a window)".to_string() } else { f.clone() }).collect();
                                    if x.files.len() > 4 {
                                        v.push(format!("and {} more files", x.files.len() - 3));
                                    }
                                    v.join("\n")
                                }
                                .into(),
                            })
                            .collect();
                        let plural = |n: usize| if n == 1 { "1 program".to_string() } else { format!("{n} programs") };
                        let note = match (holding, showing) {
                            (h, 0) => format!("{} {} it open.", plural(h), if h == 1 { "holds" } else { "hold" }),
                            (0, s) => format!("Nothing holds it open, so it can be moved or deleted. {} {} it in a window.", plural(s), if s == 1 { "shows" } else { "show" }),
                            (h, s) => format!("{} {} it open; {} more {} it in a window.", plural(h), if h == 1 { "holds" } else { "hold" }, s, if s == 1 { "shows" } else { "show" }),
                        };
                        (rows, note)
                    }
                    Err(e) => (Vec::new(), e),
                };
                l.set_lock_note(note.into());
                l.set_lockers(slint::ModelRc::new(slint::VecModel::from(rows)));
            });
        });
    });

    let a = app.clone();
    live.on_toggle_group(move |key| {
        let mut app = a.borrow_mut();
        let key = key.to_string();
        if !app.procs.expanded.remove(&key) {
            app.procs.expanded.insert(key);
        }
        app.last_gen = 0;
    });
    let (a, w) = (app.clone(), ui.as_weak());
    live.on_menu_open(move |key, pid| {
        let ui = w.unwrap();
        let l = ui.global::<Live>();
        let app = a.borrow();
        let st = app.sampler.state();
        let members = app.procs.members(&st, key.as_str(), pid as u32);
        l.set_menu_key(key.clone());
        l.set_menu_pid(pid);
        l.set_menu_group(members.len() > 1);
        l.set_menu_app(members.iter().any(|p| st.windowed.contains_key(p)));
        l.set_menu_suspended(members.iter().all(|p| st.suspended.contains(p)));
        l.set_menu_restart(st.procs.iter().any(|p| p.pid == pid as u32 && nyx_core::restartable(&p.name)));
    });
    let (a, w, t) = (app.clone(), ui.as_weak(), toast.clone());
    live.on_proc_menu(move |action| {
        let ui = w.unwrap();
        let l = ui.global::<Live>();
        let (key, pid) = (l.get_menu_key().to_string(), l.get_menu_pid() as u32);
        // everything borrowed is released before the toast, which borrows the app itself
        let msg = {
        let app = a.borrow();
        let mut st = app.sampler.state();
        let members = app.procs.members(&st, &key, pid);
        let info = st.procs.iter().find(|p| p.pid == pid).cloned().unwrap_or_default();
        let name = app.procs.display_name(&info);
        let msg: Option<String> = match action.as_str() {
            "switch" => {
                if let Some(h) = members.iter().find_map(|p| st.windowed.get(p)) {
                    nyx_core::appinfo::switch_to(*h);
                }
                None
            }
            "restart" => {
                drop(st);
                Some(match nyx_core::restart(&members, &info.name, &info.exe) {
                    Ok(()) => {
                        l.set_selected_pid(-1);
                        format!("Restarting {name}")
                    }
                    Err(e) => e,
                })
            }
            "end" | "tree" => {
                let pids: Vec<u32> = if action == "tree" { members.iter().flat_map(|&p| procs::tree(&st, p)).collect() } else { members.clone() };
                drop(st);
                let (n, err) = procs::end_all(&pids);
                if n > 0 {
                    l.set_selected_pid(-1);
                }
                Some(match (n, err) {
                    (0, Some(e)) => e,
                    (n, Some(e)) => format!("Ended {n} of {}. {e}", pids.len()),
                    (1, None) => format!("Ended {name}"),
                    (n, None) => format!("Ended {name} ({n} processes)"),
                })
            }
            "suspend" => {
                let resume = members.iter().all(|p| st.suspended.contains(p));
                let mut err = None;
                for &p in &members {
                    match proc_action(p, if resume { ProcAction::Resume } else { ProcAction::Suspend }) {
                        Ok(()) => {
                            if resume { st.suspended.remove(&p); } else { st.suspended.insert(p); }
                            if let Some(q) = st.procs.iter_mut().find(|q| q.pid == p) {
                                q.status = if resume { ProcStatus::Running } else { ProcStatus::Suspended };
                            }
                        }
                        Err(e) => {
                            err.get_or_insert(e);
                        }
                    }
                }
                st.proc_gen += 1;
                Some(err.unwrap_or_else(|| if resume { format!("Resumed {name}") } else { format!("Suspended {name}. Resume it from the same menu.") }))
            }
            "location" => (!info.exe.is_empty()).then(|| open_location(&info.exe).err()).flatten().or_else(|| info.exe.is_empty().then(|| "Windows does not reveal the location of this process.".into())),
            "properties" => {
                if info.exe.is_empty() { Some("Windows does not reveal the file of this process.".into()) } else { nyx_core::appinfo::properties(&info.exe).err() }
            }
            "search" => procs::search(&name).err(),
            "copy-name" => Some(nyx_core::appinfo::copy_text(&name).map(|_| "Copied the name".into()).unwrap_or_else(|e| e)),
            "copy-path" => Some(if info.exe.is_empty() { "Windows does not reveal the path of this process.".into() } else { nyx_core::appinfo::copy_text(&info.exe).map(|_| "Copied the path".into()).unwrap_or_else(|e| e) }),
            _ => None,
        };
        msg
        };
        if let Some(m) = msg {
            t(m);
        }
    });

    pages::connect(&ui, &app, app.borrow().sampler.shared(), toast.clone());
    app.borrow().nav.hook(ui.window());
    let w = ui.as_weak();
    live.on_win_minimize(move || {
        if let Some(ui) = w.upgrade() {
            ui.window().set_minimized(true);
        }
    });
    let w = ui.as_weak();
    live.on_win_close(move || {
        if let Some(ui) = w.upgrade() {
            let _ = ui.hide();
        }
    });
    // remove the executable a previous update moved aside, then look for a newer version a few
    // seconds after start (release builds only; NYX_UPDATE_URL points a test build at a test server)
    nyx_core::update::cleanup();
    if (!cfg!(debug_assertions) || std::env::var_os("NYX_UPDATE_URL").is_some()) && std::env::var_os("NYX_NO_UPDATE").is_none() {
        let a = app.clone();
        slint::Timer::single_shot(std::time::Duration::from_secs(4), move || nyx_core::update::check(&a.borrow().p.upd));
        // Nyx often stays open for days: look again every six hours
        let a = app.clone();
        let every = slint::Timer::default();
        every.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(6 * 3600), move || nyx_core::update::check(&a.borrow().p.upd));
        std::mem::forget(every);
    }
    prefs::connect(&ui, &app, toast.clone());
    if args.iter().any(|a| a == "--clean-now") {
        let w = ui.as_weak();
        Timer::single_shot(Duration::from_millis(1500), move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<Live>().invoke_clean_now();
            }
        });
    }
    if args.iter().any(|a| a == "--minimized") {
        let w = ui.as_weak();
        Timer::single_shot(Duration::from_millis(50), move || {
            if let Some(ui) = w.upgrade() {
                ui.window().set_minimized(true);
            }
        });
    }

    // Frame loop: charts move every frame; text refreshes twice a second; the table on each new process sample.
    let timer = Timer::default();
    let w = ui.as_weak();
    let a = app.clone();
    // 60 frames a second, graphs scrolling by fractions of a pixel so they glide instead of stepping;
    // Light graph motion uses every other tick. Nothing is drawn while the window is minimized.
    let tick = std::cell::Cell::new(0u64);
    timer.start(TimerMode::Repeated, Duration::from_micros(16_667), move || {
        let Some(ui) = w.upgrade() else { return };
        if ui.window().is_minimized() { return; }
        tick.set(tick.get() + 1);
        if crate::chart::light() && tick.get() % 2 == 1 { return; }
        let t_start = std::time::Instant::now();
        let live = ui.global::<Live>();
        let mut app = a.borrow_mut();
        let now = clock();
        let dpr = ui.window().scale_factor();
        app.procs.scale = dpr;
        app.nav.tick(&live);
        let dropped = app.nav.dropped.borrow_mut().take().or_else(drops::take);
        if let Some(p) = dropped {
            // a file dropped anywhere: show what is using it
            let p = p.to_string_lossy().to_string();
            live.set_page(12);
            live.set_lock_path(p.clone().into());
            live.invoke_lock_check(p.into());
        }
        if live.get_custom_title() {
            let (hov, down, max) = (titlebar::max_hover(), titlebar::max_pressed(), ui.window().is_maximized());
            if live.get_max_hover() != hov { live.set_max_hover(hov); }
            if live.get_max_pressed() != down { live.set_max_pressed(down); }
            if live.get_maximized() != max { live.set_maximized(max); }
        }
        let page = live.get_page();
        let hv = live.get_hover();
        let fast_delay = 2.25 / FAST_HZ;
        let slow_delay = 2.25 / SLOW_HZ;
        let hover_age = |window: f64| if hv >= 0.0 { Some(hv as f64 * window) } else { None };

        let shared = app.sampler.shared();
        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
        let t_lock = t_start.elapsed().as_secs_f64();
        st.view = pages::view_of(page);
        if page != app.last_page {
            app.last_page = page;
            app.p.touch();
            // let go of the graphs of the page just left; only the sidebar's stay drawn
            for id in 0..N_CHARTS {
                if ![2, 3, 7, 8, 9].contains(&id) {
                    app.charts[id] = Chart::default();
                    app.images.set_row_data(id, Image::default());
                }
            }
        }
        let total = st.mem.total.max(1) as f32;

        let main = Opts { window: 60.0, delay: fast_delay, grid: &[0.25, 0.5, 0.75], smooth: crate::chart::SMOOTH, bare: false, top: 4.0 };
        let side = Opts { window: 20.0, delay: fast_delay, grid: &[], smooth: crate::chart::SMOOTH, bare: true, top: 3.0 };
        // absolute scales everywhere: 0 at the bottom, 100% (or all memory) at the top, so height always means the same thing
        let side_line = |s, on: bool, max: f32, col: [u8; 3]| Line {
            s,
            color: rgba(col, if on { 1.0 } else { 0.85 }),
            fill: Some(rgba(col, if on { 0.28 } else { 0.16 })),
            width: 1.5,
            lo: Bound::Fixed(0.0),
            hi: Bound::Fixed(max),
            dot: false,
        };
        // sidebar graphs move ~10 px a second, so every other frame is plenty
        app.frame += 1;
        app.every = if crate::chart::light() { 2 } else { 1 };
        if app.frame % app.every == 0 {
            app.render_chart(2, dpr, now, &side, &[side_line(&st.cpu_total, page == 1, 100.0, pal().cpu)], None);
            app.render_chart(3, dpr, now, &side, &[side_line(&st.mem_used, page == 2, total, pal().mem)], None);
        }

        let r = now - fast_delay;
        match page {
            1 => {
                let ha = hover_age(60.0);
                app.axis(0, 1.0, |v| format!("{v:.0}%"));
                app.render_chart(0, dpr, now, &main, &[Line {
                    s: &st.cpu_total, color: rgba(pal().cpu, 1.0), fill: Some(rgba(pal().cpu, 0.12)), width: 2.5,
                    lo: Bound::Fixed(0.0), hi: Bound::Fixed(100.0), dot: true,
                }], ha);
                let t = r - ha.unwrap_or(0.0);
                let u = st.cpu_total.at(t);
                set_text!(live, get_cpu_util, set_cpu_util, format!("{}%", u.round()));
                let frac = (u / 100.0).clamp(0.0, 1.0);
                if (live.get_cpu_util_frac() - frac).abs() > 0.004 {
                    live.set_cpu_util_frac(frac);
                }
                set_text!(live, get_cpu_when, set_cpu_when, ha.map(ago).unwrap_or_else(|| "Now".into()));
                if !live.get_cpu_per_core() {
                    pages::cpu_top(&mut app, now, &st);
                }
                if app.frame % 8 == 0 {
                    let cores: Vec<f32> = st.cores.iter().map(|s| s.at(r).round()).collect();
                    sync(&app.cores, cores);
                }
                // the per-core view: a meter and a sparkline per logical processor
                if live.get_cpu_per_core() {
                    let spark = Opts { window: 60.0, delay: fast_delay, grid: &[], smooth: crate::chart::SMOOTH, bare: true, top: 3.0 };
                    pages::core_lanes(&mut app, &live, &st, r, now, dpr, &spark);
                }
            }
            2 => {
                let ha = hover_age(60.0);
                app.axis(1, 1.0, |v| pages::axis_gb(v as f64));
                app.render_chart(1, dpr, now, &main, &[Line {
                    s: &st.mem_used, color: rgba(pal().mem, 1.0), fill: Some(rgba(pal().mem, 0.14)), width: 2.5,
                    lo: Bound::Fixed(0.0), hi: Bound::Fixed(total), dot: true,
                }], ha);
                let used = st.mem_used.at(r - ha.unwrap_or(0.0)) as f64;
                set_text!(live, get_mem_when, set_mem_when, ha.map(|h| format!("{} GB · {}", gb(used), ago(h))).unwrap_or_default());
            }
            3 => pages::gpu(&mut app, &live, &st, now, dpr, hover_age(60.0), true),
            4 => pages::disk(&mut app, &live, &st, now, dpr, hover_age(60.0), true),
            5 => pages::net(&mut app, &live, &st, now, dpr, hover_age(60.0), true),
            6 | 7 => pages::system(&mut app, &live, &st),
            8 => pages::overview(&mut app, &live, &st, now, dpr),
            10 => pages::power(&mut app, &live, now),
            11 => pages::problems(&mut app, &live, now),
            _ => {}
        }
        let text_due = now - app.last_text >= 0.5;
        pages::sidebar(&mut app, &live, &st, now, dpr, text_due);
        pages::updates(&mut app, &live);
        if !live.get_toast().is_empty() && app.toast_until == 0.0 {
            app.toast_until = now + 3.5; // set from another thread
        }

        let sel = live.get_selected_pid();
        if page == 0 && sel >= 0 {
            if let Some(h) = st.proc_hist.get(&(sel as u32)) {
                let (c, m) = (&h.cpu, &h.mem);
                let po = Opts { window: 60.0, delay: slow_delay, grid: &[0.5], smooth: crate::chart::SMOOTH, bare: false, top: 4.0 };
                app.axis(4, 1.0, |v| format!("{v:.0}%"));
                app.axis(5, MIB as f32, |v| mem_text(v as u64));
                app.render_chart(4, dpr, now, &po, &[Line {
                    s: c, color: rgba(pal().cpu, 1.0), fill: Some(rgba(pal().cpu, 0.10)), width: 2.0,
                    lo: Bound::Fixed(0.0), hi: Bound::Auto { floor: 5.0 }, dot: true,
                }], hover_age(60.0));
                app.render_chart(5, dpr, now, &po, &[Line {
                    s: m, color: rgba(pal().mem, 1.0), fill: Some(rgba(pal().mem, 0.10)), width: 2.0,
                    lo: Bound::Fixed(0.0), hi: Bound::Auto { floor: 8.0 * MIB as f32 }, dot: true,
                }], hover_age(60.0));
                app.axis(pages::PROC_DISK, MIB as f32, |v| format!("{:.1} MB/s", v as f64 / MIB));
                app.render_chart(pages::PROC_DISK, dpr, now, &po, &[Line {
                    s: &h.disk, color: rgba(pal().disk, 1.0), fill: Some(rgba(pal().disk, 0.10)), width: 2.0,
                    lo: Bound::Fixed(0.0), hi: Bound::Auto { floor: 1.0 * MIB as f32 }, dot: true,
                }], hover_age(60.0));
                app.axis(pages::PROC_GPU, 1.0, |v| format!("{v:.0}%"));
                app.render_chart(pages::PROC_GPU, dpr, now, &po, &[Line {
                    s: &h.gpu, color: rgba(pal().gpu, 1.0), fill: Some(rgba(pal().gpu, 0.10)), width: 2.0,
                    lo: Bound::Fixed(0.0), hi: Bound::Auto { floor: 5.0 }, dot: true,
                }], hover_age(60.0));
            }
        }

        // text, twice a second
        if now - app.last_text >= 0.5 {
            app.last_text = now;
            live.set_side_cpu(format!("{}%", st.cpu_total.at(r).round()).into());
            let used = st.mem_used.at(r) as f64;
            let tot = st.mem.total as f64;
            live.set_side_mem(format!("{}%", (used / tot.max(1.0) * 100.0).round()).into());

            let x = &st.mem.extra;
            let unix = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let hw = &st.hw;
            let cache = |b: Option<u64>| b.map(|v| if v >= 1 << 20 { format!("{} MB", v >> 20) } else { format!("{} KB", v >> 10) }).unwrap_or_else(|| "Not reported".into());
            stats(&app.cpu_figs, &[
                ("Processes", st.procs.len().to_string()),
                ("Threads", x.threads.map(|v| v.to_string()).unwrap_or_else(|| "–".into())),
                ("Handles", x.handles.map(|v| v.to_string()).unwrap_or_else(|| "–".into())),
                ("Up time", duration_text(st.uptime)),
            ]);
            stats(&app.cpu_stats, &[
                ("Base speed", hw.base_mhz.map(|m| format!("{:.2} GHz", m as f64 / 1000.0)).unwrap_or_else(|| "Not reported".into())),
                ("Sockets", hw.sockets.map(|s| s.to_string()).unwrap_or_else(|| "1".into())),
                ("Cores", st.cpu.physical.to_string()),
                ("Logical processors", st.cpu.logical.to_string()),
                ("Virtualization", match hw.virtualization { Some(true) => "Enabled".into(), Some(false) => "Disabled".into(), None => "Not reported".into() }),
                ("L1 cache", cache(hw.l1)),
                ("L2 cache", cache(hw.l2)),
                ("L3 cache", cache(hw.l3)),
            ]);
            live.set_cpu_speed(if st.cpu_mhz > 0 { format!("{:.2} GHz", st.cpu_mhz as f64 / 1000.0) } else { "–".into() }.into());
            {
                use nyx_core::sensors::Status;
                if live.get_cpu_temp_state() != 4 || st.sensor_status == Status::Ok {
                    live.set_cpu_temp_state(match st.sensor_status {
                        Status::Ok if st.temps.cpu.is_some() => 0,
                        Status::Ok | Status::Unsupported => 3,
                        Status::NoDriver => 1,
                        Status::NeedsAdmin => 2,
                    });
                }
                live.set_cpu_temp(st.temps.cpu.map(|t| format!("{t:.0} \u{00b0}C")).unwrap_or_default().into());
                let mut parts: Vec<String> = st.temps.ccds.iter().enumerate().map(|(i, t)| if st.temps.ccds.len() > 1 { format!("CCD {} {t:.0} \u{00b0}C", i + 1) } else { format!("CCD {t:.0} \u{00b0}C") }).collect();
                parts.extend(st.temps.fans.iter().map(|(n, r)| format!("{n} {r} RPM")));
                live.set_cpu_sensors(parts.join("   \u{00b7}   ").into());
            }
            let pf = if cfg!(windows) { "page file" } else { "swap" };
            let installed = hw.mem_installed.unwrap_or(st.mem.total);
            let kind = hw.mem_kind.clone().map(|k| format!(" {k}")).unwrap_or_default();
            live.set_mem_meta(format!("{:.0} GB{kind} installed · {} GB usable", installed as f64 / GIB, gb(tot)).into());
            live.set_mem_total(format!("{} GB", gb(tot)).into());
            // the four lists every page of memory is on; without them (Linux), cached and free stand in
            let modified = if cfg!(windows) { x.modified } else { None };
            let standby = x.standby.or(x.cached);
            let free = x.free.unwrap_or_else(|| (tot - used - standby.unwrap_or(0) as f64).max(0.0) as u64);
            let in_use = (tot - modified.unwrap_or(0) as f64 - standby.unwrap_or(0) as f64 - free as f64).max(0.0);
            let compressed = st.procs.iter().find(|p| p.name == "Memory Compression").map(|p| p.mem).filter(|&m| m > 0);
            let seg = |label: &str, bytes: f64, col: [u8; 3], tip: &str| MemSeg {
                label: label.into(),
                value: format!("{} GB", gb(bytes)).into(),
                frac: (bytes / tot.max(1.0)) as f32,
                color: Color::from_rgb_u8(col[0], col[1], col[2]),
                tip: tip.into(),
            };
            let mut comp = vec![seg("In use", in_use, pal().mem, "Memory programs, drivers and the system are using right now.")];
            if let Some(m) = modified {
                comp.push(seg("Modified", m as f64, pal().disk, "Changed data that has to be written to disk before this memory can hold anything else."));
            }
            comp.push(seg(
                if cfg!(windows) { "Standby" } else { "Cached" },
                standby.unwrap_or(0) as f64,
                [111, 134, 184],
                "Recently used files and programs kept in memory. Any program that needs memory gets it straight away, so this counts as available.",
            ));
            comp.push(seg("Free", free as f64, [70, 80, 104], "Memory holding nothing at all. The system keeps memory busy as cache, so a small number here is normal."));
            sync(&app.mem_comp, comp);
            stats(&app.mem_figs, &[
                ("In use", format!("{} GB", gb(used))),
                ("Available", format!("{} GB", gb(st.mem.available as f64))),
                ("Committed", match (x.committed, x.commit_limit) { (Some(c), Some(l)) => format!("{} / {} GB", gb(c as f64), gb(l as f64)), _ => "–".into() }),
                ("Cached", format!("{} GB", gb(standby.unwrap_or(0) as f64))),
                (if cfg!(windows) { "Compressed" } else { "Swap in use" }, if cfg!(windows) { compressed.map(mem_text).unwrap_or_else(|| "None".into()) } else { mem_text(st.mem.swap_used) }),
            ]);
            let mut ms = Vec::new();
            if let Some(sp) = hw.mem_speed_mts {
                ms.push(("Speed", format!("{sp} MT/s")));
            }
            if let (Some(u), Some(t)) = (hw.mem_slots_used, hw.mem_slots_total) {
                ms.push(("Slots used", format!("{u} of {t}")));
            }
            if let Some(f) = &hw.mem_form {
                ms.push(("Form factor", f.clone()));
            }
            if let Some(k) = &hw.mem_kind {
                ms.push(("Type", k.clone()));
            }
            if installed > st.mem.total {
                ms.push(("Hardware reserved", mem_text(installed - st.mem.total)));
            }
            if cfg!(windows) {
                ms.push(("Paged pool", opt_bytes(x.paged_pool)));
                ms.push(("Non-paged pool", opt_bytes(x.nonpaged_pool)));
            } else {
                ms.push(("Waiting to be written", opt_bytes(x.modified)));
                ms.push(("Kernel slab", opt_bytes(x.paged_pool)));
            }
            ms.push((if cfg!(windows) { "Page file in use" } else { "Swap in use" }, format!("{} of {}", mem_text(st.mem.swap_used), mem_text(st.mem.swap_total))));
            let _ = pf;
            stats(&app.mem_stats, &ms);

            if sel >= 0 {
                if let Some(p) = st.procs.iter().find(|p| p.pid == sel as u32) {
                    live.set_d_name(app.procs.display_name(p).into());
                    live.set_d_sub(format!("{} · PID {}", p.name, p.pid).into());
                    live.set_d_cpu(format!("{:.1}%", p.cpu).into());
                    live.set_d_mem(mem_text(p.mem).into());
                    live.set_d_disk(format!("{:.1} MB/s", p.disk / MIB).into());
                    let gpu = st.proc_hist.get(&p.pid).map(|h| h.gpu.last()).unwrap_or(0.0);
                    live.set_d_gpu(format!("{}%", gpu.round()).into());
                    live.set_d_suspended(p.status == ProcStatus::Suspended);
                    live.set_d_restart(nyx_core::restartable(&p.name));
                    let parent = p.parent.and_then(|pp| st.procs.iter().find(|q| q.pid == pp)).map(|q| format!("{} ({})", q.name, q.pid));
                    stats(&app.facts, &[
                        ("Parent", parent.unwrap_or_else(|| "None".into())),
                        ("Status", if p.status == ProcStatus::Suspended { "Suspended".into() } else { "Running".into() }),
                        ("Started", if p.start_time > 0 { format!("{} ago", duration_text(unix.saturating_sub(p.start_time))) } else { "Unknown".into() }),
                        ("Path", if p.exe.is_empty() { "Not available".into() } else { p.exe.clone() }),
                    ]);
                } else {
                    live.set_selected_pid(-1);
                }
            }
            // automatic memory cleaning, only when the user turned it on
            let s = app.settings.clone();
            if s.auto_clean && used / tot.max(1.0) * 100.0 > s.clean_at as f64 && now - app.last_clean > s.clean_every as f64 * 60.0 {
                app.last_clean = now;
                prefs::start_clean(w.clone(), s.clean, st.procs.iter().map(|p| p.pid).collect(), true);
            }
            if app.toast_until > 0.0 && now > app.toast_until {
                app.toast_until = 0.0;
                live.set_toast(SharedString::new());
            }
        }

        // the process table, whenever a new process sample lands or new icons arrive
        if app.procs.poll() {
            app.last_gen = 0;
        }
        if st.proc_gen != app.last_gen {
            app.last_gen = st.proc_gen;
            // keep the order still while the pointer is over the table, and re-sort at most every two seconds
            let held = live.get_hover_pid() != -1;
            let frozen = held || now - app.last_sort < 2.0;
            if !frozen {
                app.last_sort = now;
            }
            let q = app.query.clone();
            let tree = live.get_proc_tree();
            if tree != app.last_tree {
                // a different view: start from a fresh order
                app.last_tree = tree;
                app.procs.clear_order();
            }
            let mut rows = if tree {
                app.procs.tree_rows(&st, &q, frozen, live.get_sort_col(), live.get_sort_desc())
            } else {
                app.procs.rows(&st, &q, frozen, live.get_sort_col(), live.get_sort_desc())
            };
            // under the pointer nothing moves: ended processes keep their row until it leaves
            if held {
                let old: Vec<ProcRow> = app.rows.iter().collect();
                rows = procs::hold_order(&old, rows);
            }
            if rows.len() == app.rows.row_count() {
                for (i, r) in rows.into_iter().enumerate() {
                    // only touch rows that changed, so the UI repaints as little as possible
                    if app.rows.row_data(i).as_ref() != Some(&r) {
                        app.rows.set_row_data(i, r);
                    }
                }
            } else {
                app.rows.set_vec(rows);
            }
            let cpu: f32 = st.cpu_total.last();
            let disk: f64 = st.procs.iter().map(|p| p.disk).sum();
            live.set_tot_cpu(format!("{}%", cpu.round()).into());
            live.set_tot_mem(format!("{}%", (st.mem.used as f64 / st.mem.total.max(1) as f64 * 100.0).round()).into());
            live.set_tot_disk(format!("{:.1}", disk / MIB).into()); // MB/s; the header label carries the unit
            live.set_net_known(st.net_known);
            // Mbps; the header label carries the unit, like Disk's, so a big number still fits
            let bits: f64 = st.procs.iter().map(|p| p.net).sum::<f64>() * 8.0;
            let giga = bits >= 1e9;
            live.set_tot_net(if giga { format!("{:.2}", bits / 1e9) } else { format!("{:.1}", bits / 1e6) }.into());
            live.set_tot_net_label(if giga { "Network Gbps" } else { "Network Mbps" }.into());
            let gpu = st.gpus.iter().map(|g| g.util.last()).fold(0.0f32, f32::max);
            live.set_tot_gpu(if st.gpus.is_empty() { SharedString::new() } else { format!("{}%", gpu.round()).into() });
            let threads = st.mem.extra.threads.map(|t| format!(" · {t} threads")).unwrap_or_default();
            let handles = st.mem.extra.handles.map(|h| format!(" · {h} handles")).unwrap_or_default();
            if let Some(me) = st.procs.iter().find(|p| p.pid == std::process::id()) {
                live.set_self_mem(mem_text(me.mem).into());
                live.set_self_cpu(format!("{:.1}%", me.cpu).into());
            }
            live.set_proc_summary(format!("{} processes{threads}{handles}", st.procs.len()).into());
        }
        // NYX_FRAMES=<file>: frame start, time waiting for the sampler, total work (ms), for checking pacing
        if let Some(f) = std::env::var_os("NYX_FRAMES") {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
                let _ = writeln!(f, "{:.2} {:.2} {:.2}", now * 1000.0, t_lock * 1000.0, t_start.elapsed().as_secs_f64() * 1000.0);
            }
        }
        if std::env::var_os("NYX_DEBUG").is_some() {
            app.cb_time += t_start.elapsed().as_secs_f64();
            if app.frame % 60 == 0 { eprintln!("frame callback: {:.2} ms per frame", app.cb_time / 60.0 * 1000.0); app.cb_time = 0.0; }
        }
    });

    let r = ui.run();
    // end the network trace session with the window, so none is left running
    nyx_core::netprocs::stop();
    r
}
