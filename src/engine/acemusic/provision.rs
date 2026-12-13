//! The `acemusic` program on this machine: the operator's own, or ACE Music's published release
//! for this platform, downloaded on the first song, checked against its pinned sha256 and
//! unpacked into `<models_root>/bin/acemusic/` (`docs/engines/acemusic.md#provisioning`).

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use tracing::{info, warn};

use super::TRACE_TARGET;
use crate::engine::download;

/// The release provisioned.  Bump with the pins below (each archive's `.sha256` asset).
pub const RELEASE_TAG: &str = "v0.1.1";
const UPSTREAM: &str = "https://github.com/ACE-Music/ACE-Music-V1-Flash/releases/download";
/// The operator's own `acemusic`; provisioning is skipped.
pub const TOOL_ENV: &str = "STUDIO_WORKER_ACEMUSIC";
/// A mirror serving the release's archives under their own names.
pub const BASE_URL_ENV: &str = "STUDIO_WORKER_ACEMUSIC_BASE_URL";
/// Names the archive an install was made from; another means provision again.
pub const MARKER: &str = ".acemusic-release";

const LINUX_X64: (&str, &str) = (
    "acemusic-linux-x86_64.tar.gz",
    "9527e3f9fb7be101be0388cdec2b683f138517a66b14c2bb3eb0b5647df1cad0",
);
const MACOS_ARM64: (&str, &str) = (
    "acemusic-darwin-arm64.tar.gz",
    "4487381a2b38846e313546bfa2281cca8334569335a73bd4c3c4e43eb9e0cd54",
);
const WINDOWS_X64: (&str, &str) = (
    "acemusic-windows-amd64.zip",
    "1e0a8d0fa4d1ea898d297ab88a7daf48e61bb10fc186f991f806470c2fba3eaa",
);

/// How an archive is packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packing {
    TarGz,
    Zip,
}

/// The archive one platform installs, and the sha256 it must have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub url: String,
    pub sha256: String,
    pub packing: Packing,
}

impl Release {
    /// This platform's release, from `base` (upstream when `None`).  ACE Music runs on Linux
    /// x86_64 and Windows x64 with an NVIDIA GPU, and on Apple silicon.
    pub fn for_platform(os: &str, arch: &str, base: Option<&str>) -> Result<Self> {
        let ((name, sha256), packing) = match (os, arch) {
            ("linux", "x86_64") => (LINUX_X64, Packing::TarGz),
            ("macos", "aarch64") => (MACOS_ARM64, Packing::TarGz),
            ("windows", "x86_64") => (WINDOWS_X64, Packing::Zip),
            _ => bail!(
                "ACE Music publishes no acemusic for {os} {arch}; it runs on Linux x86_64 and \
                 Windows x64 with an NVIDIA GPU, and on Apple silicon"
            ),
        };
        let base = match base {
            Some(b) => b.trim_end_matches('/').to_string(),
            None => format!("{UPSTREAM}/{RELEASE_TAG}"),
        };
        Ok(Self {
            url: format!("{base}/{name}"),
            sha256: sha256.to_string(),
            packing,
        })
    }

    /// What the marker of an install from this release says.
    fn marker(&self) -> String {
        format!("{} {}\n{RELEASE_TAG}", self.sha256, self.url)
    }
}

/// The program's file name on this platform.
pub fn tool_name() -> &'static str {
    if cfg!(windows) {
        "acemusic.exe"
    } else {
        "acemusic"
    }
}

/// Where a provisioned install lives.
pub fn install_dir(models_root: &Path) -> PathBuf {
    models_root.join("bin").join("acemusic")
}

/// `acemusic` from `release`, provisioned into [`install_dir`] unless an install of that release
/// is already there.
pub fn ensure(models_root: &Path, release: &Release) -> Result<PathBuf> {
    let dir = install_dir(models_root);
    let tool = dir.join(tool_name());
    let marker = std::fs::read_to_string(dir.join(MARKER)).ok();
    if tool.is_file() && marker.as_deref() == Some(release.marker().as_str()) {
        return Ok(tool);
    }
    info!(
        target: TRACE_TARGET,
        op = "provision",
        dest = %dir.display(),
        release = RELEASE_TAG,
        previous = if marker.is_some() { "another release" } else { "none" },
        "provisioning acemusic"
    );
    let bin = models_root.join("bin");
    std::fs::create_dir_all(&bin).with_context(|| format!("creating {}", bin.display()))?;
    let staging = tempfile::Builder::new()
        .prefix(".acemusic-staging-")
        .tempdir_in(&bin)
        .with_context(|| format!("creating a staging folder in {}", bin.display()))?;
    let result = (|| -> Result<PathBuf> {
        let archive = staging.path().join(".archive");
        download::download_file_verified(&release.url, &archive, Some(&release.sha256))
            .with_context(|| format!("downloading {}", release.url))?;
        let tree = staging.path().join("tree");
        let count = match release.packing {
            Packing::TarGz => unpack_tar_gz(&archive, &tree),
            Packing::Zip => unpack_zip(&archive, &tree),
        }
        .with_context(|| format!("unpacking {}", release.url))?;
        info!(target: TRACE_TARGET, op = "provision", url = %release.url, files = count, "unpacked");
        if !tree.join(tool_name()).is_file() {
            bail!(
                "the acemusic {RELEASE_TAG} archive holds no {} at its root",
                tool_name()
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(
                tree.join(tool_name()),
                std::fs::Permissions::from_mode(0o755),
            )?;
        }
        std::fs::write(tree.join(MARKER), release.marker())?;
        if dir.exists() {
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("removing the old install {}", dir.display()))?;
        }
        std::fs::rename(&tree, &dir)
            .with_context(|| format!("moving the install into {}", dir.display()))?;
        Ok(tool.clone())
    })();
    match &result {
        Ok(path) => {
            info!(target: TRACE_TARGET, op = "provision", path = %path.display(), "acemusic provisioned")
        }
        Err(e) => {
            warn!(target: TRACE_TARGET, op = "provision", error = %format!("{e:#}"), "acemusic provisioning failed")
        }
    }
    result
}

/// Unpack a gzipped tar under `dest`; an entry whose path would leave `dest` is refused.
fn unpack_tar_gz(archive: &Path, dest: &Path) -> Result<usize> {
    let file =
        std::fs::File::open(archive).with_context(|| format!("opening {}", archive.display()))?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    std::fs::create_dir_all(dest)?;
    let mut written = 0;
    for entry in tar.entries().context("not a gzipped tar")? {
        let mut entry = entry?;
        if !entry
            .unpack_in(dest)
            .context("unpacking an archive entry")?
        {
            bail!("archive entry {} would leave its folder", written);
        }
        if entry.header().entry_type().is_file() {
            written += 1;
        }
    }
    Ok(written)
}

/// Unpack a zip under `dest`, keeping its folders; an entry whose path would leave `dest` is
/// refused.
fn unpack_zip(archive: &Path, dest: &Path) -> Result<usize> {
    let file =
        std::fs::File::open(archive).with_context(|| format!("opening {}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file).context("not a zip archive")?;
    let mut written = 0;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let Some(relative) = entry.enclosed_name() else {
            bail!("archive entry {i} would leave its folder");
        };
        let target = dest.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        std::fs::write(&target, bytes).with_context(|| format!("writing {}", target.display()))?;
        written += 1;
    }
    Ok(written)
}

/// `acemusic` for this worker: [`TOOL_ENV`] when it names a file, else the release for this
/// platform.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn resolve(models_root: &Path) -> Result<PathBuf> {
    if let Some(path) = std::env::var_os(TOOL_ENV).map(PathBuf::from) {
        if path.is_file() {
            info!(target: TRACE_TARGET, op = "provision", path = %path.display(), "using {TOOL_ENV}");
            return Ok(path);
        }
        warn!(target: TRACE_TARGET, op = "provision", path = %path.display(), "{TOOL_ENV} names no file; provisioning instead");
    }
    let base = std::env::var(BASE_URL_ENV)
        .ok()
        .filter(|b| !b.trim().is_empty());
    let release = Release::for_platform(
        std::env::consts::OS,
        std::env::consts::ARCH,
        base.as_deref(),
    )?;
    ensure(models_root, &release)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_published_platform_has_its_archive_pinned() {
        for (os, arch, packing) in [
            ("linux", "x86_64", Packing::TarGz),
            ("macos", "aarch64", Packing::TarGz),
            ("windows", "x86_64", Packing::Zip),
        ] {
            let release = Release::for_platform(os, arch, None).unwrap();
            assert!(release.url.starts_with(
                "https://github.com/ACE-Music/ACE-Music-V1-Flash/releases/download/v0.1.1/acemusic-"
            ));
            assert_eq!(release.packing, packing);
            assert_eq!(release.sha256.len(), 64);
            assert!(release.sha256.chars().all(|c| c.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn a_platform_without_a_build_says_where_it_runs() {
        for (os, arch) in [
            ("linux", "aarch64"),
            ("macos", "x86_64"),
            ("windows", "aarch64"),
        ] {
            let err = Release::for_platform(os, arch, None).unwrap_err();
            assert!(err.to_string().contains("Apple silicon"), "{err}");
        }
    }

    #[test]
    fn a_mirror_serves_the_same_archive_under_the_same_pin() {
        let upstream = Release::for_platform("linux", "x86_64", None).unwrap();
        let mirror =
            Release::for_platform("linux", "x86_64", Some("https://m.invalid/ace/")).unwrap();
        assert_eq!(
            mirror.url,
            "https://m.invalid/ace/acemusic-linux-x86_64.tar.gz"
        );
        assert_eq!(mirror.sha256, upstream.sha256);
        assert_ne!(mirror.marker(), upstream.marker());
    }

    #[test]
    fn the_install_lives_in_its_own_folder_under_bin() {
        assert_eq!(
            install_dir(Path::new("/m")),
            PathBuf::from("/m").join("bin").join("acemusic")
        );
        assert!(tool_name().starts_with("acemusic"));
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

    #[test]
    fn a_tar_gz_unpacks_its_files_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("a.tgz");
        std::fs::write(
            &archive,
            tar_gz(&[("acemusic", b"#!"), ("doc/x.txt", b"x")]),
        )
        .unwrap();
        let tree = dir.path().join("tree");
        assert_eq!(unpack_tar_gz(&archive, &tree).unwrap(), 2);
        assert_eq!(std::fs::read(tree.join("acemusic")).unwrap(), b"#!");
        assert_eq!(std::fs::read(tree.join("doc/x.txt")).unwrap(), b"x");
    }

    #[test]
    fn a_zip_unpacks_its_files_and_refuses_one_that_leaves() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("a.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.add_directory("lib/", options).unwrap();
        zip.start_file("acemusic.exe", options).unwrap();
        zip.write_all(b"MZ").unwrap();
        zip.finish().unwrap();
        let tree = dir.path().join("tree");
        assert_eq!(unpack_zip(&archive, &tree).unwrap(), 1);
        assert_eq!(std::fs::read(tree.join("acemusic.exe")).unwrap(), b"MZ");
        assert!(tree.join("lib").is_dir());

        let evil = dir.path().join("evil.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&evil).unwrap());
        zip.start_file("../escape", options).unwrap();
        zip.write_all(b"x").unwrap();
        zip.finish().unwrap();
        let err = unpack_zip(&evil, &dir.path().join("t2")).unwrap_err();
        assert!(err.to_string().contains("leave"), "{err}");
    }
}
