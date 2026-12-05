//! Prints the batteries and power plans Nyx sees, and how long reading them takes. Read only.
fn main() {
    let t = std::time::Instant::now();
    let b = nyx_core::power::batteries();
    let tb = t.elapsed();
    let t = std::time::Instant::now();
    let u = nyx_core::ups::raw();
    println!("batteries {:?} (ups raw alone {:?}, {} devices)", tb, t.elapsed(), u.len());
    println!("{:#?}", b.iter().map(|b| (&b.name, b.percent, b.seconds_left())).collect::<Vec<_>>());
    for p in nyx_core::power::plans() {
        println!("{} {} ({})", if p.active { "*" } else { " " }, p.name, p.id);
    }
}
