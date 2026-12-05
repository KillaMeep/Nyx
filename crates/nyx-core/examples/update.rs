//! Runs the updater outside the UI: checks NYX_UPDATE_URL (or the real server), installs if there
//! is a newer version, and reports. It replaces its own executable, so run a copy.
use std::time::Duration;

fn main() {
    let shared = nyx_core::update::Shared::default();
    let wait = |want: &[nyx_core::update::Phase]| loop {
        let u = shared.lock().unwrap().clone();
        if want.contains(&u.phase) {
            return u;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    use nyx_core::update::Phase::*;
    nyx_core::update::check(&shared);
    let u = wait(&[Current, Available, Failed]);
    println!("check: {:?} latest={} {}", u.phase, u.latest, u.error);
    if u.phase != Available {
        return;
    }
    nyx_core::update::install(&shared);
    let u = wait(&[Ready, Failed]);
    println!("install: {:?} {}", u.phase, u.error);
    if u.phase == Ready && std::env::args().any(|a| a == "--restart") {
        println!("restart: {:?}", nyx_core::update::restart(&shared));
    }
}
