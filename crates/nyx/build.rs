fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("compile Slint UI");

    // the feather icon for Explorer, the taskbar and Alt+Tab
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/nyx.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/nyx.ico").set("FileDescription", "Nyx").set("ProductName", "Nyx");
        res.compile().expect("embed the Windows icon");
    }
}
