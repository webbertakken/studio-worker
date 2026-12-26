//! Gives the Windows program its icon, which Explorer, the taskbar and the installer's shortcuts
//! read from the executable itself.  Nothing to do on other systems.

fn main() {
    const ICON: &str = "assets/icon/studio-worker.ico";
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon(ICON)
        .compile()
        .expect("embedding the icon in the Windows executable");
}
