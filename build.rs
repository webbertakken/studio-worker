//! Gives the Windows program its icon, which Explorer, the taskbar and the installer's shortcuts
//! read from the executable itself, and its manifest, which keeps Windows from opening a terminal
//! beside it (`src/console.rs`).
//!
//! On every system it reads out of the source all that error reports may tell (`src/error_reports.rs`).

#[path = "build/error_vocabulary.rs"]
mod error_vocabulary;

fn write_error_vocabulary() -> std::io::Result<()> {
    let folder = std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR");
    let vocabulary = error_vocabulary::vocabulary("src".as_ref())?;
    std::fs::write(
        std::path::Path::new(&folder).join("error-vocabulary.json"),
        vocabulary,
    )
}

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=build");
    write_error_vocabulary().expect("reading the error vocabulary out of the source");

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
