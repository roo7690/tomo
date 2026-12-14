fn main() {
    slint_build::compile("../../ui/app.slint").expect("Slint UI compiles");
    // Windows: the app icon on tomo.exe (Explorer, taskbar).
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon/tomo.ico");
        res.compile().expect("Windows resources compile");
    }
}
