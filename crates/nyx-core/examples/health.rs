fn main() {
    for i in 0..4 {
        println!("{i}: {:?}", nyx_core::disk::health(i));
    }
}
