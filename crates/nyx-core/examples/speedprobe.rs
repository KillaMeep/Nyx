//! Runs the speed test once and prints its progress: `cargo run --release --example speedprobe`
fn main() {
    let s = nyx_core::speedtest::Shared::default();
    nyx_core::speedtest::start(&s);
    let mut last = u64::MAX;
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let v = s.lock().unwrap().clone();
        if v.version != last {
            last = v.version;
            println!("{:?} {:.0}% live {:.1} down {:?} up {:?} lat {:?} jit {:?} {} {} {}", v.phase, v.progress * 100.0, v.live, v.down, v.up, v.latency_ms, v.jitter_ms, v.colo, v.country, v.error);
        }
        if matches!(v.phase, nyx_core::speedtest::Phase::Done | nyx_core::speedtest::Phase::Failed) {
            println!("used {} MB", v.used_bytes >> 20);
            break;
        }
    }
    for a in nyx_core::net::Network::new().adapters {
        println!("{}: {:?}", a.name, nyx_core::netinfo::details(&a.name, &a.description, a.kind == "Wi-Fi"));
    }
}
