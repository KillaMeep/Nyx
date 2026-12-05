//! Settings (saved to a small text file) and the memory cleaner's wiring.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use nyx_core::clean::{self, CleanOptions};
use slint::{ComponentHandle, ModelRc, VecModel, Weak};

use crate::{App, AppWindow, Live};

/// The page each "Open on" choice opens.
const START_PAGES: [i32; 4] = [8, 0, 1, 2];

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub theme: usize,
    pub glass: bool,
    /// how opaque the translucent window is, in percent
    pub glass_opacity: i32,
    /// 0 none, 1 light, 2 strong
    pub glass_blur: i32,
    pub smooth: bool,
    pub start: usize,
    pub on_top: bool,
    pub auto_clean: bool,
    pub clean_at: i32,
    pub clean_every: i32,
    pub clean: CleanOptions,
    /// download and put new versions in place by itself (they run from the next start)
    pub auto_update: bool,
}

impl Default for Settings {
    fn default() -> Self {
        // automatic cleaning stays off until the user turns it on
        Self { theme: 0, glass: false, glass_opacity: 40, glass_blur: 2, smooth: true, start: 0, on_top: false, auto_clean: false, clean_at: 80, clean_every: 15, clean: CleanOptions::default(), auto_update: true }
    }
}

fn path() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?).join("Nyx")
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?.join("nyx")
    };
    Some(base.join("settings.txt"))
}

/// The one-time offer to run as administrator (for copies installed before Nyx could): a marker
/// file beside the settings, written whatever the answer, so it is asked once.
fn offer_marker() -> Option<PathBuf> {
    Some(path()?.with_file_name("admin-offer-answered"))
}

pub fn admin_offer_due() -> bool {
    // NYX_ADMIN_OFFER shows it regardless (for screenshots)
    if std::env::var_os("NYX_ADMIN_OFFER").is_some() {
        return true;
    }
    cfg!(windows) && !nyx_core::clean::is_elevated() && !nyx_core::admin::task_exists() && offer_marker().is_some_and(|m| !m.exists())
}

fn admin_offer_answered() {
    if let Some(m) = offer_marker() {
        if let Some(dir) = m.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(m, "");
    }
}

impl Settings {
    pub fn load() -> Self {
        let mut s = Self::default();
        // NYX_THEME=<name> shows a theme for this run without changing the saved one (for screenshots)
        let forced = std::env::var("NYX_THEME").ok();
        let s_out = |mut s: Self| {
            if let Some(f) = &forced {
                s.theme = crate::themes::by_name(f);
            }
            s
        };
        let Some(text) = path().and_then(|p| std::fs::read_to_string(p).ok()) else { return s_out(s) };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let b = v == "true";
            let n = v.parse::<i32>().unwrap_or(0);
            match k {
                "theme" => s.theme = crate::themes::by_name(v),
                "glass" => s.glass = b,
                "glass_opacity" => s.glass_opacity = n.clamp(20, 95),
                "glass_blur" => s.glass_blur = n.clamp(0, 2),
                "smooth" => s.smooth = b,
                "start" => s.start = (n.max(0) as usize).min(START_PAGES.len() - 1),
                "on_top" => s.on_top = b,
                "auto_clean" => s.auto_clean = b,
                "clean_at" => s.clean_at = n.clamp(50, 95),
                "clean_every" => s.clean_every = n.clamp(1, 240),
                "clean_working_sets" => s.clean.working_sets = b,
                "clean_file_cache" => s.clean.file_cache = b,
                "clean_standby" => s.clean.standby = b,
                "clean_low_standby" => s.clean.low_standby = b,
                "clean_modified" => s.clean.modified = b,
                "auto_update" => s.auto_update = b,
                _ => {}
            }
        }
        s_out(s)
    }

    pub fn save(&self) {
        if std::env::var_os("NYX_THEME").is_some() {
            return;
        }
        let Some(p) = path() else { return };
        let c = &self.clean;
        let text = format!(
            "theme={}\nglass={}\nglass_opacity={}\nglass_blur={}\nsmooth={}\nstart={}\non_top={}\nauto_clean={}\nclean_at={}\nclean_every={}\nclean_working_sets={}\nclean_file_cache={}\nclean_standby={}\nclean_low_standby={}\nclean_modified={}\nauto_update={}\n",
            crate::themes::THEMES[self.theme.min(crate::themes::THEMES.len() - 1)].name, self.glass, self.glass_opacity, self.glass_blur, self.smooth, self.start, self.on_top, self.auto_clean, self.clean_at, self.clean_every, c.working_sets, c.file_cache, c.standby, c.low_standby, c.modified, self.auto_update
        );
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, text);
    }

    pub fn start_page(&self) -> i32 {
        START_PAGES[self.start]
    }

    fn to_ui(&self, live: &Live) {
        live.set_s_theme(self.theme as i32);
        live.set_s_glass(self.glass);
        live.set_s_glass_opacity(self.glass_opacity);
        live.set_s_glass_blur(self.glass_blur);
        live.set_s_smooth(self.smooth);
        live.set_s_start_page(self.start as i32);
        live.set_s_on_top(self.on_top);
        live.set_s_auto_clean(self.auto_clean);
        live.set_s_clean_at(self.clean_at);
        live.set_s_clean_every(self.clean_every);
        live.set_s_ws(self.clean.working_sets);
        live.set_s_fc(self.clean.file_cache);
        live.set_s_sb(self.clean.standby);
        live.set_s_lsb(self.clean.low_standby);
        live.set_s_mod(self.clean.modified);
        live.set_s_auto_update(self.auto_update);
    }

    fn from_ui(live: &Live) -> Self {
        Self {
            theme: (live.get_s_theme().max(0) as usize).min(crate::themes::THEMES.len() - 1),
            glass: live.get_s_glass(),
            glass_opacity: live.get_s_glass_opacity().clamp(20, 95),
            glass_blur: live.get_s_glass_blur().clamp(0, 2),
            smooth: live.get_s_smooth(),
            start: (live.get_s_start_page().max(0) as usize).min(START_PAGES.len() - 1),
            on_top: live.get_s_on_top(),
            auto_clean: live.get_s_auto_clean(),
            clean_at: live.get_s_clean_at(),
            clean_every: live.get_s_clean_every(),
            clean: CleanOptions { working_sets: live.get_s_ws(), file_cache: live.get_s_fc(), standby: live.get_s_sb(), low_standby: live.get_s_lsb(), modified: live.get_s_mod() },
            auto_update: live.get_s_auto_update(),
        }
    }
}

/// Sets the theme and the window's translucency.
pub fn apply_look(ui: &AppWindow, s: &Settings) {
    crate::themes::apply(ui, s.theme);
    let glass = s.glass && crate::glass::SUPPORTED;
    ui.global::<Live>().set_glass(glass);
    let opacity = s.glass_opacity as f32 / 100.0;
    // the window's own paint and the blur's tint both follow the chosen opacity
    ui.global::<crate::Theme>().set_glass_alpha(opacity);
    crate::glass::apply(ui.window(), glass, s.glass_blur, opacity, crate::themes::pal());
    crate::drops::install(ui.window());
    if crate::titlebar::install(ui.window()) {
        ui.global::<Live>().set_custom_title(true);
    }
}

/// Runs a clean on a worker thread and reports the result in the UI. Does not touch `App`, so the frame
/// loop can call it while it holds the app.
pub fn start_clean(ui: Weak<AppWindow>, opts: CleanOptions, pids: Vec<u32>, auto: bool) {
    if let Some(u) = ui.upgrade() {
        let live = u.global::<Live>();
        if live.get_cleaning() {
            return;
        }
        live.set_cleaning(true);
    }
    std::thread::spawn(move || {
        let report = clean::clean(opts, &pids);
        let msg = report.summary();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(u) = ui.upgrade() else { return };
            let live = u.global::<Live>();
            live.set_cleaning(false);
            let when = clean::local_time();
            live.set_clean_note(format!("{} {when}: {msg}.", if auto { "Cleaned automatically at" } else { "Last cleaned at" }).into());
            if !auto {
                live.set_toast(format!("{msg}.").into());
            }
        });
    });
}

/// Runs the deep steps through the elevated helper; if the person declines the prompt, does what
/// Nyx can without rights (trimming working sets) instead.
fn start_elevated_clean(ui: Weak<AppWindow>, opts: CleanOptions, pids: Vec<u32>) {
    if let Some(u) = ui.upgrade() {
        let live = u.global::<Live>();
        if live.get_cleaning() {
            return;
        }
        live.set_cleaning(true);
    }
    let dry = std::env::var_os("NYX_CLEAN_DRY").is_some();
    std::thread::spawn(move || {
        let (msg, declined) = match clean::clean_elevated(&opts, dry) {
            Ok(Some(r)) => (format!("{}.", r.summary()), false),
            Ok(None) => (String::new(), true),
            Err(e) => (e, true),
        };
        if declined && !dry {
            let r = clean::clean(opts, &pids);
            let note = if msg.is_empty() { "Without administrator rights Nyx could only trim working sets" } else { msg.trim_end_matches('.') };
            let msg = format!("{note}. {}.", r.summary());
            finish_clean(ui, msg);
        } else {
            finish_clean(ui, if declined { "Declined (test run).".into() } else { msg });
        }
    });
}

fn finish_clean(ui: Weak<AppWindow>, msg: String) {
    let _ = slint::invoke_from_event_loop(move || {
        let Some(u) = ui.upgrade() else { return };
        let live = u.global::<Live>();
        live.set_cleaning(false);
        let when = clean::local_time();
        live.set_clean_note(format!("Cleaned {when}: {}", msg.trim_end_matches('.')).into());
        live.set_toast(msg.into());
    });
}

/// Loads settings into the UI and wires the settings and cleaner callbacks.
pub fn connect(ui: &AppWindow, app: &Rc<RefCell<App>>, toast: impl Fn(String) + Clone + 'static) {
    let live = ui.global::<Live>();
    let s = app.borrow().settings.clone();
    live.set_themes(ModelRc::new(VecModel::from(crate::themes::cards())));
    s.to_ui(&live);
    apply_look(ui, &s);
    {
        // the window handle exists only once the event loop runs
        let (w, s) = (ui.as_weak(), s.clone());
        slint::Timer::single_shot(std::time::Duration::from_millis(30), move || {
            if let Some(ui) = w.upgrade() {
                apply_look(&ui, &s);
            }
        });
    }
    crate::chart::set_step(if s.smooth { 0.0 } else { 2.0 });
    live.set_elevated(clean::is_elevated());
    live.set_s_autostart(clean::autostart());
    live.set_s_run_admin(nyx_core::admin::task_exists());
    live.set_clean_note(if s.auto_clean { format!("Cleans when memory in use passes {}%.", s.clean_at) } else { String::new() }.into());

    let (a, w) = (app.clone(), ui.as_weak());
    live.on_settings_changed(move || {
        let Some(ui) = w.upgrade() else { return };
        let s = Settings::from_ui(&ui.global::<Live>());
        apply_look(&ui, &s);
        s.save();
        let mut app = a.borrow_mut();
        crate::chart::set_step(if s.smooth { 0.0 } else { 2.0 });
        app.settings = s;
        for c in app.charts.iter_mut() {
            *c = Default::default(); // redraw in the new color
        }
    });
    let w = ui.as_weak();
    live.on_set_autostart(move |on| match clean::set_autostart(on) {
        Ok(()) => {
            if let Some(ui) = w.upgrade() {
                ui.global::<Live>().set_s_autostart(on);
            }
        }
        Err(e) => toast(e),
    });
    let w = ui.as_weak();
    live.on_set_run_admin(move |on| {
        let Some(ui) = w.upgrade() else { return };
        let l = ui.global::<Live>();
        match nyx_core::admin::set_task(on) {
            Ok(true) => {
                l.set_s_run_admin(on);
                if on && !clean::is_elevated() {
                    l.set_toast("Nyx starts as administrator from now on. Use Restart as administrator to switch now.".into());
                }
            }
            // the person said no at the prompt: the toggle goes back
            Ok(false) => l.set_s_run_admin(!on),
            Err(e) => {
                l.set_s_run_admin(nyx_core::admin::task_exists());
                l.set_toast(e.into());
            }
        }
    });
    let w = ui.as_weak();
    live.set_admin_offer(admin_offer_due());
    live.on_admin_offer_answer(move |yes| {
        let Some(ui) = w.upgrade() else { return };
        let l = ui.global::<Live>();
        // remembered whatever happens next, so it is not asked again
        admin_offer_answered();
        l.set_admin_offer(false);
        if !yes {
            return;
        }
        match nyx_core::admin::set_task(true) {
            Ok(true) => {
                l.set_s_run_admin(true);
                // start the elevated copy through the new task and close this one
                if nyx_core::admin::launch_through_task(&[]) {
                    nyx_core::netprocs::stop();
                    std::process::exit(0);
                }
            }
            Ok(false) => {}
            Err(e) => l.set_toast(e.into()),
        }
    });
    live.on_restart_admin(move || {
        // through the task when it exists (no prompt), otherwise the usual permission prompt
        let args: Vec<String> = vec!["--page".into(), "processes".into()];
        let started = (nyx_core::admin::task_exists() && nyx_core::admin::launch_through_task(&args)) || nyx_core::clean::relaunch_elevated(&["--page", "processes", "--no-elevate"]).unwrap_or(false);
        if started {
            nyx_core::netprocs::stop();
            std::process::exit(0);
        }
    });
    let (a, w) = (app.clone(), ui.as_weak());
    live.on_clean_now(move || {
        let (opts, pids) = {
            let mut app = a.borrow_mut();
            app.last_clean = nyx_core::clock();
            let pids = app.sampler.state().procs.iter().map(|p| p.pid).collect();
            (app.settings.clean, pids)
        };
        // the cleaner's deeper steps need administrator rights: a short-lived elevated helper does them,
        // so Nyx itself keeps running as it is
        if cfg!(windows) && clean::needs_admin(&opts) && !clean::is_elevated() {
            start_elevated_clean(w.clone(), opts, pids);
            return;
        }
        start_clean(w.clone(), opts, pids, false);
    });
}
