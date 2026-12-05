//! Prints the last week's problems Nyx would show.
fn main() {
    let t = std::time::Instant::now();
    let p = nyx_core::problems::recent(7);
    println!("{} problems in {:?}", p.len(), t.elapsed());
    for x in p.iter().take(15) {
        println!("{:?} | {} | {} | {}", x.kind, x.title, x.detail, x.when);
    }
}
