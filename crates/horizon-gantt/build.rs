//! Embeds the application icon and version information in the Windows .exe
//! (shown by Explorer, shortcuts, Alt+Tab and the taskbar before the window opens).

fn main() {
    println!("cargo:rerun-if-changed=../../assets/horizon-gantt.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/horizon-gantt.ico")
            .set("ProductName", "Horizon Gantt")
            .set("FileDescription", "Horizon Gantt");
        if let Err(e) = res.compile() {
            // Without the Windows SDK's resource compiler the app still builds,
            // just with the default .exe icon (the window icon is set at runtime).
            println!("cargo:warning=could not embed the application icon: {e}");
        }
    }
}
