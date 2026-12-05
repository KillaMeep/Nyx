//! Prints every USB UPS's raw HID values and what Nyx makes of them. Read only.
fn main() {
    for d in nyx_core::ups::raw() {
        println!("{} | {} | {}", d.manufacturer, d.product, d.serial);
        for f in &d.fields {
            println!("  {:02X}:{:02X} in {:02X}:{:02X}  raw {} exp {} -> {}", f.page, f.usage, f.link_page, f.link_usage, f.raw, f.exp, f.value);
        }
        println!("  flags reported: {:02X?}", d.flags_all);
        println!("  flags on:       {:02X?}", d.flags_on);
        println!("{:#?}", nyx_core::ups::interpret(&d));
    }
}
