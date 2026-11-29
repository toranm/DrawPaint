//! Embeds the application icon into the Windows executable, so Explorer and
//! the taskbar show it.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    // Only when building on Windows for Windows: the resource compiler is
    // part of the Windows SDK.
    #[cfg(windows)]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("../../assets/icon.ico");
        if let Err(error) = resource.compile() {
            // The app works without it; only the file's icon is missing.
            println!("cargo:warning=could not embed the application icon: {error}");
        }
    }
}
