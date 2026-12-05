fn main() {
    println!("{:#?}", nyx_core::hwinfo::read());
    let s = nyx_core::Sampler::start();
    std::thread::sleep(std::time::Duration::from_millis(2500));
    let x = s.state().mem.extra.clone();
    println!("{x:#?}");
}
