//! Prints every GPU, NPU and accelerator with its engines, then three readings a second apart.
fn main() {
    let mut d = nyx_core::gpu::Devices::new();
    for i in &d.info {
        println!("{} | {:?} | ded {} MB shared {} MB | {}", i.name, i.kind, i.dedicated >> 20, i.shared >> 20, i.location);
        println!("   engines: {:?}", i.engines.iter().map(|e| e.0.as_str()).collect::<Vec<_>>());
    }
    d.read();
    let procs: Vec<(u32, u64)> = std::fs::read_dir(".").map(|_| Vec::new()).unwrap_or_default();
    let _ = procs;
    for _ in 0..3 {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let rs = d.read();
        for (i, r) in d.info.iter().zip(rs) {
            let e: Vec<String> = i.engines.iter().zip(&r.engines).map(|(e, v)| format!("{} {:.0}%", e.0, v)).collect();
            println!("{}: {} | ded {} MB sh {} MB | {:?}C pow {:?}% fan {:?} core {:?} mem {:?}", i.name, e.join(", "), r.dedicated_used >> 20, r.shared_used >> 20, r.temperature, r.power_pct, r.fan_rpm, r.core_mhz, r.mem_mhz);
        }
    }
}
