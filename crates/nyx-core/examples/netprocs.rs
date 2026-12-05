//! Prints the busiest processes on the network for a few seconds (needs administrator rights on Windows).
fn main() {
    let mut n = nyx_core::netprocs::NetProcs::new();
    println!("available: {}", n.available());
    for _ in 0..4 {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let mut v: Vec<_> = n.sample().into_iter().collect();
        v.sort_by(|a, b| (b.1.0 + b.1.1).total_cmp(&(a.1.0 + a.1.1)));
        println!("{:?}", v.iter().take(5).map(|(p, (r, t))| format!("{p}: {:.0} KB/s in, {:.0} KB/s out", r / 1024.0, t / 1024.0)).collect::<Vec<_>>());
    }
    nyx_core::netprocs::stop();
}
