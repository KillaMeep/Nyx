//! Measures the sampler's own CPU time: run it for 10 seconds with nothing else.
fn main() {
    let s = nyx_core::Sampler::start();
    std::thread::sleep(std::time::Duration::from_secs(12));
    println!("{} processes", s.state().procs.len());
}
