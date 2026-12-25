//! Installing a proven release, through the installer script and in this process, with a runner that
//! records what it is asked.

use std::cell::RefCell;
use std::path::Path;

use anyhow::{bail, Result};

use super::*;
use crate::self_install::{archive_asset_name, binary_name};
use crate::test_support::capture;

const TAG: &str = "studio-worker-v0.2.0";
const LINUX_X64: &str = "x86_64-unknown-linux-gnu";
const WINDOWS: &str = "x86_64-pc-windows-msvc";
const CUDA: &str = "studio-worker-x86_64-unknown-linux-gnu-cuda.tar.xz";
const INSTALLER: &[u8] = b"#!/bin/sh\ncase \"${STUDIO_WORKER_VARIANT:-auto}\" in esac\n";
/// As cargo-dist generates it.
const NO_VARIANTS: &[u8] = b"#!/bin/sh\necho one build\n";

/// Serves `content` at every address and counts the installers it runs.
#[derive(Default)]
struct Runner {
    content: Vec<u8>,
    offline: bool,
    installer_fails: bool,
    downloads: RefCell<Vec<String>>,
    installs: RefCell<Vec<Variant>>,
}

impl Runner {
    fn serving(content: &[u8]) -> Self {
        Self {
            content: content.to_vec(),
            ..Self::default()
        }
    }
}

impl UpdateRunner for Runner {
    fn download(&self, url: &str, dest: &Path) -> Result<()> {
        self.downloads.borrow_mut().push(url.into());
        if self.offline {
            bail!("no route");
        }
        Ok(std::fs::write(dest, &self.content)?)
    }

    fn run_installer(&self, installer: &Path, variant: Variant) -> Result<()> {
        assert_eq!(std::fs::read(installer)?, self.content);
        self.installs.borrow_mut().push(variant);
        if self.installer_fails {
            bail!("installer exited with 1");
        }
        Ok(())
    }
}

fn linux(running: Variant, nvidia_driver: bool) -> UpdateHost<'static> {
    UpdateHost {
        running,
        target: Some(LINUX_X64),
        nvidia_driver,
        self_install_exe: None,
    }
}

fn release(installer: &[u8], with_cuda: bool) -> ProvenRelease {
    let mut files = vec![(installer_asset_name(), installer)];
    if with_cuda {
        files.push((CUDA, b"cuda"));
    }
    ProvenRelease::of(TAG, &files)
}

/// The installer script's path is covered on Unix: on Windows it parks the running test binary.
#[cfg(unix)]
mod installer {
    use super::*;

    #[test]
    fn a_signed_installer_runs_once_and_every_step_is_logged() {
        let logs = capture(|| {
            let runner = Runner::serving(INSTALLER);
            let host = linux(Variant::Cpu, false);
            apply_variant_with(&release(INSTALLER, true), host, &runner).unwrap();
            assert_eq!(*runner.installs.borrow(), [Variant::Cpu]);
            assert!(runner.downloads.borrow()[0].ends_with(installer_asset_name()));
        });
        for step in [
            "applying update",
            "downloading installer",
            "the file is the signed one",
            "running installer",
            "installer completed",
            TAG,
        ] {
            assert!(logs.contains(step), "no {step:?} in {logs}");
        }
    }

    #[test]
    fn an_installer_that_fails_is_an_error() {
        let runner = Runner {
            installer_fails: true,
            ..Runner::serving(INSTALLER)
        };
        let host = linux(Variant::Cpu, false);
        let error = apply_variant_with(&release(INSTALLER, false), host, &runner).unwrap_err();
        assert!(error.to_string().contains("exited with 1"), "{error}");
    }

    /// The build that runs, the driver, the CUDA archive in the release; what is installed and why.
    #[test]
    fn each_worker_gets_the_build_for_its_machine() {
        let cases = [
            (
                Variant::Cuda,
                true,
                true,
                Variant::Cuda,
                "keeping the CUDA build",
            ),
            (
                Variant::Cuda,
                true,
                false,
                Variant::Cpu,
                "no CUDA build for this target",
            ),
            (
                Variant::Cpu,
                false,
                true,
                Variant::Cpu,
                "no NVIDIA driver; keeping the CPU build",
            ),
            (
                Variant::Cpu,
                true,
                true,
                Variant::Cuda,
                "moving to the CUDA build",
            ),
            (
                Variant::Cpu,
                true,
                false,
                Variant::Cpu,
                "keeping the CPU build",
            ),
        ];
        for (running, driver, with_cuda, installed, why) in cases {
            let logs = capture(move || {
                let runner = Runner::serving(INSTALLER);
                let host = linux(running, driver);
                apply_variant_with(&release(INSTALLER, with_cuda), host, &runner).unwrap();
                assert_eq!(*runner.installs.borrow(), [installed]);
            });
            assert!(logs.contains(why), "no {why:?} in {logs}");
        }
    }
}

#[test]
fn an_installer_that_is_not_the_signed_one_never_runs() {
    let runner = Runner::serving(b"#!/bin/sh\necho something else\n");
    let host = linux(Variant::Cpu, false);
    let error = apply_variant_with(&release(INSTALLER, false), host, &runner).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("is not the file that was signed"),
        "{error}"
    );
    assert!(runner.installs.borrow().is_empty());
}

#[test]
fn a_release_without_an_installer_or_an_answer_installs_nothing() {
    let host = linux(Variant::Cpu, false);
    let runner = Runner::serving(INSTALLER);
    let error = apply_variant_with(&ProvenRelease::of(TAG, &[]), host, &runner).unwrap_err();
    assert!(
        error.to_string().contains("missing installer asset"),
        "{error}"
    );
    assert!(runner.downloads.borrow().is_empty());

    let offline = Runner {
        offline: true,
        ..Runner::default()
    };
    let error = apply_variant_with(&release(INSTALLER, false), host, &offline).unwrap_err();
    assert!(error.to_string().contains("no route"), "{error}");
    assert!(offline.installs.borrow().is_empty());
}

#[test]
fn an_installer_that_knows_no_cuda_build_never_runs_for_one() {
    for running in [Variant::Cuda, Variant::Cpu] {
        let runner = Runner::serving(NO_VARIANTS);
        let host = linux(running, true);
        let error = apply_variant_with(&release(NO_VARIANTS, true), host, &runner).unwrap_err();
        assert!(
            error.to_string().contains("STUDIO_WORKER_VARIANT"),
            "{error}"
        );
        assert!(runner.installs.borrow().is_empty());
    }
}

/// On Windows no script host runs: the archive's binary is put in place by this process.
#[test]
fn a_windows_update_swaps_the_signed_binary_and_runs_no_installer() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join(binary_name());
    std::fs::write(&exe, b"old").unwrap();
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file(binary_name(), zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"new").unwrap();
    let archive = zip.finish().unwrap().into_inner();

    let in_thread = exe.clone();
    let logs = capture(move || {
        let name = archive_asset_name(WINDOWS);
        let release = ProvenRelease::of(TAG, &[(&name, &archive)]);
        let runner = Runner::serving(&archive);
        let host = UpdateHost {
            target: Some(WINDOWS),
            self_install_exe: Some(&in_thread),
            ..linux(Variant::Cpu, false)
        };
        apply_variant_with(&release, host, &runner).unwrap();
        assert!(runner.installs.borrow().is_empty());
    });
    assert_eq!(std::fs::read(&exe).unwrap(), b"new");
    for step in ["download", "verify", "extract", "swap"] {
        assert!(
            logs.contains(&format!("step=\"{step}\"")),
            "no {step} in {logs}"
        );
    }
}
