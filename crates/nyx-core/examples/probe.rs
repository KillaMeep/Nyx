//! Lists disks, network adapters, connections, startup apps and services once (read-only).
use nyx_core::{disk::Disks, net::Network, system};
fn main() {
    let t = std::time::Instant::now();
    let mut d = Disks::new();
    let mut n = Network::new();
    println!("init {:?}", t.elapsed());
    // the disks are listed on a thread of their own
    std::thread::sleep(std::time::Duration::from_secs(1));
    d.poll();
    for i in &d.info {
        println!("Disk {} {} [{}] {} GB vols {:?}", i.index, i.model, i.kind, i.size >> 30, i.volumes.iter().map(|v| format!("{} {} {}/{} GB", v.mount, v.label, (v.total - v.free) >> 30, v.total >> 30)).collect::<Vec<_>>());
    }
    for a in &n.adapters {
        println!("Net {} ({}) {} {} Mbps mac {} v4 {:?} v6 {}", a.name, a.description, a.kind, a.link_bps / 1_000_000, a.mac, a.ipv4, a.ipv6.len());
    }
    std::thread::sleep(std::time::Duration::from_secs(1));
    let t = std::time::Instant::now();
    let dr = d.read();
    let t1 = t.elapsed();
    let nr = n.read();
    let t2 = t.elapsed();
    println!("disk read {:?}  net read {:?}", t1, t2 - t1);
    for r in dr { println!("  disk r {:.0} KB/s w {:.0} KB/s active {:.1}% resp {:.2} ms", r.read_bps / 1024.0, r.write_bps / 1024.0, r.active, r.response_ms); }
    for r in nr { println!("  net rx {:.0} KB/s tx {:.0} KB/s", r.rx / 1024.0, r.tx / 1024.0); }
    let t = std::time::Instant::now();
    let c = n.connections();
    println!("{} connections in {:?}; listening tcp: {}", c.len(), t.elapsed(), c.iter().filter(|c| c.state == "Listening").count());
    for x in c.iter().filter(|c| c.state == "Established").take(3) { println!("  {}:{} -> {}:{} pid {}", x.local_addr, x.local_port, x.remote_addr, x.remote_port, x.pid); }
    let t = std::time::Instant::now();
    let s = system::startup_apps();
    println!("{} startup apps in {:?}", s.len(), t.elapsed());
    for a in &s { println!("  {} [{}] {} | {}", a.name, if a.enabled { "on" } else { "off" }, a.source, a.command); }
    let t = std::time::Instant::now();
    let sv = system::services(false);
    let t1 = t.elapsed();
    let svd = system::services(true);
    println!("{} services: {:?} plain, {:?} with details; running {}", sv.len(), t1, t.elapsed() - t1, sv.iter().filter(|s| s.running).count());
    for x in svd.iter().take(3) { println!("  {} ({}) {} {} pid {} | {}", x.display, x.name, x.state, x.start, x.pid, x.description.chars().take(60).collect::<String>()); }
}
