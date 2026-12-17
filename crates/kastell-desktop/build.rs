//! Embeds the Kastell icon into the Windows executables, so Explorer, the
//! taskbar and the window title bar show it.

fn main() {
    println!("cargo:rerun-if-changed=icons/kastell.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("icons/kastell.ico");
        resource.compile().expect("embed the Windows icon");
    }
}
