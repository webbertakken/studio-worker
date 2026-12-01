//! Integration cover for `sa3-generate` provisioning (`studio_worker::engine::sa3::provision`)
//! against a `wiremock` release: archives made here, their sha256 computed here, no GPU and no
//! network.
//!
//! - two archives unpack side by side, folders kept, the tool executable, and a second call with
//!   the same release downloads nothing;
//! - an archive whose sha256 does not match the pin fails and installs nothing;
//! - an archive set without the tool fails naming it;
//! - an entry that would leave the install folder is refused;
//! - another release replaces the install.

use std::io::Write;
use std::path::Path;

use sha2::{Digest, Sha256};
use studio_worker::engine::sa3::provision::{self, Archive, Release};
use wiremock::matchers::{method, path as match_path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// `reqwest::blocking` runs its own runtime, which panics inside a tokio context.
fn detached<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::spawn(f)
        .join()
        .expect("worker thread panicked")
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut zw = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        let opts: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o755);
        for (name, bytes) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(bytes).unwrap();
        }
        zw.finish().unwrap();
    }
    buf
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Serve `archives` (name, bytes), each downloaded `expect` times, as a release pinned to their
/// real sha256.
async fn serve(server: &MockServer, archives: &[(&str, Vec<u8>)], expect: u64) -> Release {
    let mut out = Vec::new();
    for (name, bytes) in archives {
        Mock::given(method("GET"))
            .and(match_path(format!("/{name}")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.clone()))
            .expect(expect)
            .mount(server)
            .await;
        out.push(Archive {
            url: format!("{}/{name}", server.uri()),
            sha256: sha(bytes),
        });
    }
    Release {
        archives: out,
        vulkan: true,
    }
}

fn core() -> Vec<u8> {
    zip_of(&[
        (provision::tool_name(), b"#!/bin/sh\necho fake-sa3\n"),
        ("libsa3.so", b"pretend library"),
        ("prompts/defaults.json", b"{}"),
    ])
}

fn backend() -> Vec<u8> {
    zip_of(&[("libggml-vulkan.so", b"pretend backend")])
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    true
}

#[tokio::test]
async fn the_release_unpacks_side_by_side_once() {
    let server = MockServer::start().await;
    let release = serve(
        &server,
        &[("core.zip", core()), ("vulkan.zip", backend())],
        1,
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();

    let (r, rel) = (root.clone(), release.clone());
    let tool = detached(move || provision::ensure(&r, &rel).unwrap());

    let install = provision::install_dir(&root);
    assert_eq!(tool, install.join(provision::tool_name()));
    assert!(is_executable(&tool));
    assert!(install.join("libsa3.so").is_file());
    assert!(install.join("libggml-vulkan.so").is_file());
    assert!(install.join("prompts").join("defaults.json").is_file());
    assert!(install.join(provision::MARKER).is_file());
    let litter: Vec<_> = std::fs::read_dir(root.join("bin"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != "sa3")
        .collect();
    assert!(litter.is_empty(), "staging left behind: {litter:?}");

    // Same release again: nothing is downloaded (`expect(1)` above).
    let again = detached(move || provision::ensure(&root, &release).unwrap());
    assert_eq!(again, tool);
}

#[tokio::test]
async fn an_archive_that_does_not_match_its_pin_installs_nothing() {
    let server = MockServer::start().await;
    let mut release = serve(&server, &[("core.zip", core())], 1).await;
    release.archives[0].sha256 = "0".repeat(64);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();

    let r = root.clone();
    let err = detached(move || provision::ensure(&r, &release).unwrap_err());

    assert!(format!("{err:#}").contains("sha256"), "{err:#}");
    assert!(!provision::install_dir(&root).exists());
}

#[tokio::test]
async fn archives_without_the_tool_fail_naming_it() {
    let server = MockServer::start().await;
    let release = serve(&server, &[("vulkan.zip", backend())], 1).await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();

    let r = root.clone();
    let err = detached(move || provision::ensure(&r, &release).unwrap_err());

    assert!(err.to_string().contains(provision::tool_name()), "{err:#}");
    assert!(!provision::install_dir(&root).exists());
}

#[tokio::test]
async fn an_entry_that_would_leave_the_install_is_refused() {
    let server = MockServer::start().await;
    let evil = zip_of(&[
        (provision::tool_name(), b"tool"),
        ("../../escaped.txt", b"out"),
    ]);
    let release = serve(&server, &[("core.zip", evil)], 1).await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();

    let r = root.clone();
    let err = detached(move || provision::ensure(&r, &release).unwrap_err());

    assert!(format!("{err:#}").contains("would leave"), "{err:#}");
    assert!(!root.join("escaped.txt").exists());
    assert!(!dir.path().parent().unwrap().join("escaped.txt").exists());
    assert!(!provision::install_dir(&root).exists());
}

#[tokio::test]
async fn another_release_replaces_the_install() {
    let server = MockServer::start().await;
    let old = serve(&server, &[("old.zip", core())], 1).await;
    let new_core = zip_of(&[(provision::tool_name(), b"new tool")]);
    let new = serve(&server, &[("new.zip", new_core)], 1).await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();

    let (r, o) = (root.clone(), old);
    detached(move || provision::ensure(&r, &o).unwrap());
    let r = root.clone();
    let tool = detached(move || provision::ensure(&r, &new).unwrap());

    assert_eq!(std::fs::read(&tool).unwrap(), b"new tool");
    assert!(
        !provision::install_dir(&root).join("libsa3.so").exists(),
        "the old install's files are gone"
    );
}
