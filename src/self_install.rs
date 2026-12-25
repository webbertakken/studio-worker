//! Updating the worker from inside itself (docs/runtime/daemon-and-tray.md#install): download the
//! proven release's archive for this target, hold it to the digest that was signed, take the
//! binary out of the archive and swap it in place of the running one. No shell, no PowerShell and
//! no installer script run, so a managed Windows machine whose Attack Surface Reduction rules block
//! a script host changing an executable still updates.
//!
//! Every step logs under `studio_worker::update` with `op = "self_install"` and its step; a failure
//! the operating system caused (access denied, blocked by policy, flagged by the antivirus) reads
//! "update blocked by the OS: <reason>" ([`describe_failure`]).

use crate::release_origin::ProvenRelease;
use crate::update::ExeReplaceGuard;
use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};
use tracing::info;

const TRACE_TARGET: &str = "studio_worker::update";

/// The binary inside a release archive.
pub fn binary_name() -> &'static str {
    if cfg!(windows) {
        "studio-worker.exe"
    } else {
        "studio-worker"
    }
}

/// The release archive this self-install takes: `studio-worker-<target>.zip`.
pub fn archive_asset_name(target: &str) -> String {
    format!("studio-worker-{target}.zip")
}

/// Copy the entry named `name` (at the archive's root or in a folder) out of a zip into `dest`.
pub fn extract_named_file(archive: &Path, name: &str, dest: &Path) -> Result<()> {
    let file = std::fs::File::open(archive)
        .with_context(|| format!("opening the release archive {}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file).context("reading the release archive")?;
    let index = (0..zip.len())
        .find(|&index| {
            zip.by_index(index)
                .ok()
                .and_then(|entry| {
                    entry
                        .enclosed_name()
                        .and_then(|path| path.file_name().map(|n| n == name))
                })
                .unwrap_or(false)
        })
        .ok_or_else(|| anyhow!("the release archive holds no {name}"))?;
    let mut entry = zip.by_index(index)?;
    let mut out = std::fs::File::create(dest)
        .with_context(|| format!("writing the new binary to {}", dest.display()))?;
    std::io::copy(&mut entry, &mut out).context("extracting the new binary")?;
    Ok(())
}

/// Replace `exe` with the release's binary for `target`, in this process. The running binary is
/// parked beside itself (`<exe>.old`, removed on the next start); any failure after that puts it
/// back, so the worker keeps the version it runs.
pub fn self_install(
    release: &ProvenRelease,
    target: &str,
    exe: &Path,
    download: impl FnOnce(&str, &Path) -> Result<()>,
) -> Result<()> {
    let asset = archive_asset_name(target);
    let archived = release
        .asset(&asset)
        .ok_or_else(|| anyhow!("release {} has no {asset}", release.tag()))?;
    let work = tempfile::tempdir().context("creating a working folder for the update")?;
    let archive = work.path().join(&asset);
    info!(target: TRACE_TARGET, op = "self_install", step = "download", url = archived.url, "downloading the release archive");
    archived.fetch(&archive, download)?;
    info!(target: TRACE_TARGET, op = "self_install", step = "verify", asset = %asset, "the release archive is the signed one");
    let new_binary: PathBuf = work.path().join(binary_name());
    extract_named_file(&archive, binary_name(), &new_binary)?;
    info!(target: TRACE_TARGET, op = "self_install", step = "extract", "new binary taken out of the archive");
    let guard = ExeReplaceGuard::park(exe)?;
    let placed = std::fs::copy(&new_binary, exe)
        .with_context(|| format!("placing the new binary at {}", exe.display()))
        .and_then(|_| guard.confirm_replaced());
    if let Err(error) = placed {
        if let Err(rollback) = guard.rollback() {
            tracing::warn!(target: TRACE_TARGET, op = "self_install", step = "rollback", error = %rollback, "could not put the old binary back");
        }
        return Err(error);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(exe, std::fs::Permissions::from_mode(0o755))
            .with_context(|| format!("making {} executable", exe.display()))?;
    }
    info!(target: TRACE_TARGET, op = "self_install", step = "swap", exe = %exe.display(), "new binary in place; restart pending");
    Ok(())
}

/// Windows errors that mean the operating system, not the update, stopped the swap.
const OS_BLOCKS: [(i32, &str); 5] = [
    (5, "access denied"),
    (32, "the file is in use by another process"),
    (225, "the antivirus flagged the file"),
    (1260, "blocked by group policy"),
    (4551, "blocked by an application control policy"),
];

/// How an update failure reads in the worker's log: "update blocked by the OS: <reason>" when the
/// operating system refused a file operation, else "update failed: <error>".
pub fn describe_failure(error: &anyhow::Error) -> String {
    for cause in error.chain() {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            // Windows' own codes; elsewhere a raw code means something else (5 is EIO on Linux).
            let known = io
                .raw_os_error()
                .filter(|_| cfg!(windows))
                .and_then(|code| OS_BLOCKS.iter().find(|(known, _)| *known == code))
                .map(|(_, reason)| (*reason).to_string());
            if let Some(reason) = known {
                return format!("update blocked by the OS: {reason} ({error:#})");
            }
            if io.kind() == std::io::ErrorKind::PermissionDenied {
                return format!("update blocked by the OS: permission denied ({error:#})");
            }
        }
    }
    format!("update failed: {error:#}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const ARCHIVE: &str = "studio-worker-t.zip";

    fn zip_with(name: &str, content: &[u8]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(content).unwrap();
        writer.finish().unwrap().into_inner()
    }

    /// Update a binary holding "old" to a release whose signed archive is `signed` while GitHub
    /// serves `served`; how it ended and what the binary holds then.
    fn update(name: &str, signed: &[u8], served: &[u8]) -> (Result<()>, Vec<u8>) {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join(binary_name());
        std::fs::write(&exe, b"old").unwrap();
        let release = ProvenRelease::of("studio-worker-v0.4.22", &[(name, signed)]);
        let ended = self_install(&release, "t", &exe, |url, dest| {
            assert!(url.ends_with(ARCHIVE), "{url}");
            Ok(std::fs::write(dest, served)?)
        });
        if ended.is_ok() {
            let parked = crate::update::parked_artifact_path(&exe);
            assert_eq!(std::fs::read(parked).unwrap(), b"old");
        }
        (ended, std::fs::read(&exe).unwrap())
    }

    #[test]
    fn swaps_in_the_signed_binary() {
        let archive = zip_with(&format!("studio-worker-t/{}", binary_name()), b"new");
        let (ended, exe) = update(ARCHIVE, &archive, &archive);
        ended.unwrap();
        assert_eq!(exe, b"new");
    }

    #[test]
    fn keeps_the_old_binary_when_the_archive_will_not_do() {
        let good = zip_with(binary_name(), b"new");
        let other = zip_with(binary_name(), b"other");
        let empty = zip_with("README.md", b"hi");
        for (name, signed, served, why) in [
            (ARCHIVE, &good, &other, "is not the file that was signed"),
            (ARCHIVE, &empty, &empty, "holds no studio-worker"),
            (
                "studio-worker-u.zip",
                &good,
                &good,
                "has no studio-worker-t.zip",
            ),
        ] {
            let (ended, exe) = update(name, signed, served);
            let error = format!("{:#}", ended.unwrap_err());
            assert!(error.contains(why), "no {why:?} in {error}");
            assert_eq!(exe, b"old");
        }
    }

    #[test]
    fn names_an_os_refusal_as_blocked() {
        #[cfg(windows)]
        {
            let denied = anyhow::Error::new(std::io::Error::from_raw_os_error(5))
                .context("placing the new binary");
            assert!(
                describe_failure(&denied).starts_with("update blocked by the OS: access denied")
            );
        }
        let permission =
            anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert!(describe_failure(&permission)
            .starts_with("update blocked by the OS: permission denied"));
        let other = anyhow!("release 1.2.3 not present in feed");
        assert_eq!(
            describe_failure(&other),
            "update failed: release 1.2.3 not present in feed"
        );
    }
}
