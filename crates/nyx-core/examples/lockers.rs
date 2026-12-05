//! Prints what holds a file or folder open: `lockers <path>`. Read only.
fn main() {
    let p = std::env::args().nth(1).unwrap_or_default();
    let t = std::time::Instant::now();
    let r = nyx_core::lockers::who_uses(&p);
    println!("in {:?}", t.elapsed());
    match r {
        Ok(v) => v.iter().for_each(|l| println!("{} ({}) {:?}", l.name, l.pid, l.files)),
        Err(e) => println!("error: {e}"),
    }
}
