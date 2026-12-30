//! Gives the Windows program its icon, which Explorer, the taskbar and the installer's shortcuts
//! read from the executable itself, and its manifest, which keeps Windows from opening a terminal
//! beside it (`src/console.rs`).  Nothing to do on other systems.

fn main() {
    const ICON: &str = "assets/icon/studio-worker.ico";
    const MANIFEST: &str = "assets/windows/studio-worker.manifest";
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed={MANIFEST}");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon(ICON)
        .set_manifest(&std::fs::read_to_string(MANIFEST).expect("reading the manifest"))
        .compile()
        .expect("embedding the icon and the manifest in the Windows executable");
}
