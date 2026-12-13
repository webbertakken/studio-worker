//! Integration cover for `acemusic` provisioning (`studio_worker::engine::acemusic::provision`)
//! against a `wiremock` release: archives made here, their sha256 computed here, no GPU and no
//! network.
//!
//! - a gzipped tar unpacks with the program executable, and a second call downloads nothing;
//! - a zip (the Windows packing) unpacks the same way;
//! - an archive whose sha256 does not match the pin fails and installs nothing;
//! - an archive without the program fails naming it.

use std::io::Write;

use sha2::{Digest, Sha256};
use studio_worker::engine::acemusic::provision::{self, Packing, Release};
use wiremock::matchers::{method, path as match_path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// `reqwest::blocking` runs its own runtime, which panics inside a tokio context.
fn detached<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::spawn(f)
        .join()
        .expect("worker thread panicked")
}

fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (name, bytes) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, name, *bytes).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut zw = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        let opts: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
        for (name, bytes) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(bytes).unwrap();
        }
        zw.finish().unwrap();
    }
    buf
}

async fn serve(server: &MockServer, name: &str, bytes: Vec<u8>, packing: Packing) -> Release {
    Mock::given(method("GET"))
        .and(match_path(format!("/{name}")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.clone()))
        .expect(1)
        .mount(server)
        .await;
    Release {
        url: format!("{}/{name}", server.uri()),
        sha256: hex::encode(Sha256::digest(&bytes)),
        packing,
    }
}

#[tokio::test]
async fn a_tar_gz_release_installs_the_program_once() {
    let server = MockServer::start().await;
    let archive = tar_gz(&[(provision::tool_name(), b"#!/bin/sh\necho acemusic\n")]);
    let release = serve(&server, "acemusic.tar.gz", archive, Packing::TarGz).await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();

    let (r, rel) = (root.clone(), release.clone());
    let tool = detached(move || provision::ensure(&r, &rel).unwrap());

    let install = provision::install_dir(&root);
    assert_eq!(tool, install.join(provision::tool_name()));
    assert!(install.join(provision::MARKER).is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&tool).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "the program is executable");
    }
    let litter: Vec<_> = std::fs::read_dir(root.join("bin"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != "acemusic")
        .collect();
    assert!(litter.is_empty(), "staging left behind: {litter:?}");

    // The same release again: nothing is downloaded (`expect(1)` above).
    let again = detached(move || provision::ensure(&root, &release).unwrap());
    assert_eq!(again, tool);
}

#[tokio::test]
async fn a_zip_release_installs_the_program() {
    let server = MockServer::start().await;
    let archive = zip_of(&[(provision::tool_name(), b"MZ")]);
    let release = serve(&server, "acemusic.zip", archive, Packing::Zip).await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let tool = detached(move || provision::ensure(&root, &release).unwrap());
    assert_eq!(std::fs::read(tool).unwrap(), b"MZ");
}

#[tokio::test]
async fn an_archive_that_does_not_match_its_pin_installs_nothing() {
    let server = MockServer::start().await;
    let archive = tar_gz(&[(provision::tool_name(), b"tool")]);
    let mut release = serve(&server, "acemusic.tar.gz", archive, Packing::TarGz).await;
    release.sha256 = "0".repeat(64);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let r = root.clone();
    let err = detached(move || provision::ensure(&r, &release).unwrap_err());
    assert!(format!("{err:#}").contains("sha256"), "{err:#}");
    assert!(!provision::install_dir(&root).exists());
}

#[tokio::test]
async fn an_archive_without_the_program_fails_naming_it() {
    let server = MockServer::start().await;
    let archive = tar_gz(&[("README.md", b"hello")]);
    let release = serve(&server, "acemusic.tar.gz", archive, Packing::TarGz).await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let r = root.clone();
    let err = detached(move || provision::ensure(&r, &release).unwrap_err());
    assert!(err.to_string().contains(provision::tool_name()), "{err:#}");
    assert!(!provision::install_dir(&root).exists());
}
