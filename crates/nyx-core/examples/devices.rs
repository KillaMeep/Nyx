//! Prints every GPU, NPU and accelerator with its engines, then three readings a second apart.
fn main() {
    let mut d = nyx_core::gpu::Devices::new();
    for i in &d.info {
        println!("{} | {:?} | ded {} MB shared {} MB | {}", i.name, i.kind, i.dedicated >> 20, i.shared >> 20, i.location);
        println!("   engines: {:?}", i.engines.iter().map(|e| e.0.as_str()).collect::<Vec<_>>());
    }
    d.read();
    for _ in 0..3 {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let rs = d.read();
        for (i, r) in d.info.iter().zip(rs) {
            let e: Vec<String> = i.engines.iter().zip(&r.engines).map(|(e, v)| format!("{} {:.0}%", e.0, v)).collect();
            println!("{}: {} | ded {} MB sh {} MB | {:?}C pow {:?}% {:?} W fan {:?} core {:?} mem {:?}", i.name, e.join(", "), r.dedicated_used >> 20, r.shared_used >> 20, r.temperature, r.power_pct, r.power_watts, r.fan_rpm, r.core_mhz, r.mem_mhz);
        }
    }
    // per-process use, as the GPU page and the Processes page see it
    let all = d.processes(&[]);
    for (i, list) in d.info.iter().zip(all) {
        for p in list.iter().take(8) {
            let e: Vec<String> = i.engines.iter().zip(&p.engines).map(|(e, v)| format!("{} {:.0}%", e.0, v)).collect();
            println!("  {} pid {}: {} | ded {} MB sh {} MB", i.name, p.pid, e.join(", "), p.dedicated >> 20, p.shared >> 20);
        }
    }
}
