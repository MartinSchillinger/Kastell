//! Embeds the Kastell icon into the Windows executables, so Explorer, the
//! taskbar and the window title bar show it. Also gives their main thread as
//! much memory for its calls as Linux and macOS do.

fn main() {
    println!("cargo:rerun-if-changed=icons/kastell.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("icons/kastell.ico");
        resource.compile().expect("embed the Windows icon");
        // 8 MB instead of 1 MB. The interface goes deep into nested content.
        match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => println!("cargo:rustc-link-arg-bins=/STACK:8388608"),
            _ => println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608"),
        }
    }
}
