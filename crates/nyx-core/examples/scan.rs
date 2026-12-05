use std::sync::atomic::Ordering;
fn main() {
    let root = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let t = std::time::Instant::now();
    let s = nyx_core::scan::start(&root);
    while !s.done.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    println!("{:?}: {} files, {:.2} GB, skipped {}", t.elapsed(), s.files.load(Ordering::Relaxed), s.bytes.load(Ordering::Relaxed) as f64 / 1e9, s.skipped.load(Ordering::Relaxed));
    for c in nyx_core::scan::Cat::ALL { println!("  {:<26} {:.2} GB", c.name(), s.cat_bytes(c) as f64 / 1e9); }
    for (n, b) in s.top.lock().unwrap().iter().take(5) { println!("  top {n}: {:.2} GB", *b as f64 / 1e9); }
}
