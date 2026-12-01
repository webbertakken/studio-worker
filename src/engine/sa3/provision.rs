//! `sa3-generate` on this machine: the operator's own build, or sa3.cpp's published release for
//! this platform, downloaded on the first sound, checked against pinned sha256 and unpacked into
//! `<models_root>/bin/sa3/` (`docs/engines/sa3.md#provisioning`).

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use tracing::{info, warn};

use crate::engine::download;

const TRACE_TARGET: &str = "studio_worker::engine::sa3";

/// The sa3.cpp release provisioned.  Bump with the pins below (its `SHA256SUMS*` files).
pub const RELEASE_TAG: &str = "v0.2.7";
const UPSTREAM: &str = "https://github.com/betweentwomidnights/sa3.cpp/releases/download";
/// The operator's own `sa3-generate` (a CUDA build, say); provisioning is skipped.
pub const TOOL_ENV: &str = "STUDIO_WORKER_SA3_GENERATE";
/// A mirror serving the release's archives under their own names.
pub const BASE_URL_ENV: &str = "STUDIO_WORKER_SA3_BASE_URL";
/// Names the archives an install was made from; another set means provision again.
pub const MARKER: &str = ".sa3-release";

/// One archive of the release: its name and pinned sha256.
type Pin = (&'static str, &'static str);

const LINUX_X64: &[Pin] = &[
    (
        "sa3-v0.2.7-linux-x64-core.zip",
        "58d19b87e7da6e1863f464b8d3fa344326204295dc3fa6717da0619529e8f21b",
    ),
    (
        "sa3-v0.2.7-linux-x64-vulkan.zip",
        "dd5dff1a7775d67d42b4f1264544f9e314655f773dc430ca7e5fad04fcc60f56",
    ),
];
const LINUX_ARM64: &[Pin] = &[
    (
        "sa3-v0.2.7-linux-arm64-core.zip",
        "64bb6d40133eeb249d8b5795a46eb8565b4c34ee0c221740b906a35a2cb763b5",
    ),
    (
        "sa3-v0.2.7-linux-arm64-vulkan.zip",
        "34d0abd0887e0a84d0a214ea0eee5cfd09764c2aff233d1de4eafe522e26a286",
    ),
];
const MACOS: &[Pin] = &[(
    "sa3-v0.2.7-macos-universal.zip",
    "78d326d2712588407703cd56250258ad2238e58dc4120998a5b4f185e8c6bbb8",
)];
const WINDOWS_X64: &[Pin] = &[
    (
        "sa3-v0.2.7-windows-x64-core.zip",
        "7a3836038cbc8715ce02800e48f1321741a19426b7d4dd424e771df74cd2575f",
    ),
    (
        "sa3-v0.2.7-windows-x64-vulkan.zip",
        "ddce24d132e0c1093b260ce31d0dc59827aa7ec860d4471507beddb648e856fc",
    ),
];

/// An archive to download and the sha256 it must have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archive {
    pub url: String,
    pub sha256: String,
}

/// What one platform installs: its archives, unpacked side by side, and whether its backend is
/// Vulkan (whose loader must be present).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub archives: Vec<Archive>,
    pub vulkan: bool,
}

impl Release {
    /// This platform's release, from `base` (upstream when `None`).
    pub fn for_platform(os: &str, arch: &str, base: Option<&str>) -> Result<Self> {
        let (pins, vulkan) = match (os, arch) {
            ("linux", "x86_64") => (LINUX_X64, true),
            ("linux", "aarch64") => (LINUX_ARM64, true),
            ("macos", "aarch64" | "x86_64") => (MACOS, false),
            ("windows", "x86_64") => (WINDOWS_X64, true),
            _ => bail!(
                "sa3.cpp publishes no build for {os} {arch}; build sa3-generate yourself \
                 (github.com/betweentwomidnights/sa3.cpp) and point {TOOL_ENV} at it"
            ),
        };
        let base = match base {
            Some(b) => b.trim_end_matches('/').to_string(),
            None => format!("{UPSTREAM}/{RELEASE_TAG}"),
        };
        Ok(Self {
            archives: pins
                .iter()
                .map(|(name, sha)| Archive {
                    url: format!("{base}/{name}"),
                    sha256: (*sha).to_string(),
                })
                .collect(),
            vulkan,
        })
    }

    /// What the marker of an install from this release says.
    fn marker(&self) -> String {
        let mut text: String = self
            .archives
            .iter()
            .map(|a| format!("{} {}\n", a.sha256, a.url))
            .collect();
        text.push_str(RELEASE_TAG);
        text
    }
}

/// The tool's file name on this platform.
pub fn tool_name() -> &'static str {
    if cfg!(windows) {
        "sa3-generate.exe"
    } else {
        "sa3-generate"
    }
}

/// Where a provisioned install lives.
pub fn install_dir(models_root: &Path) -> PathBuf {
    models_root.join("bin").join("sa3")
}

/// `sa3-generate` from `release`, provisioned into [`install_dir`] unless an install of that
/// release is already there.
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
        archives = release.archives.len(),
        previous = if marker.is_some() { "another release" } else { "none" },
        "provisioning sa3-generate"
    );
    let bin = models_root.join("bin");
    std::fs::create_dir_all(&bin).with_context(|| format!("creating {}", bin.display()))?;
    let staging = tempfile::Builder::new()
        .prefix(".sa3-staging-")
        .tempdir_in(&bin)
        .with_context(|| format!("creating a staging folder in {}", bin.display()))?;
    let result = (|| -> Result<PathBuf> {
        for (i, archive) in release.archives.iter().enumerate() {
            let zip = staging.path().join(format!(".archive-{i}.zip"));
            download::download_file_verified(&archive.url, &zip, Some(&archive.sha256))
                .with_context(|| format!("downloading {}", archive.url))?;
            let count = unpack(&zip, &staging.path().join("tree"))
                .with_context(|| format!("unpacking {}", archive.url))?;
            std::fs::remove_file(&zip).ok();
            info!(target: TRACE_TARGET, op = "provision", url = %archive.url, files = count, "unpacked");
        }
        let tree = staging.path().join("tree");
        if !tree.join(tool_name()).is_file() {
            bail!(
                "the sa3.cpp {RELEASE_TAG} archives hold no {} at their root",
                tool_name()
            );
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
            info!(target: TRACE_TARGET, op = "provision", path = %path.display(), "sa3-generate provisioned")
        }
        Err(e) => {
            warn!(target: TRACE_TARGET, op = "provision", error = %format!("{e:#}"), "sa3-generate provisioning failed")
        }
    }
    result
}

/// Unpack every entry of the zip at `zip` under `dest`, keeping its folders; an entry whose path
/// would leave `dest` is refused.  Unix modes are kept.  Returns the files written.
fn unpack(zip: &Path, dest: &Path) -> Result<usize> {
    let file = std::fs::File::open(zip).with_context(|| format!("opening {}", zip.display()))?;
    let mut archive = zip::ZipArchive::new(file).context("not a zip archive")?;
    let mut written = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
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
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode & 0o777))?;
        }
        written += 1;
    }
    Ok(written)
}

/// `sa3-generate` for this worker: [`TOOL_ENV`] when it names a file, else the release for this
/// platform, after checking the Vulkan loader where the backend needs it.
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
    if release.vulkan {
        crate::engine::sd_provision::vulkan_runtime_status()?;
    }
    ensure(models_root, &release)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_published_platform_has_its_archives_pinned() {
        for (os, arch, count, vulkan) in [
            ("linux", "x86_64", 2, true),
            ("linux", "aarch64", 2, true),
            ("macos", "aarch64", 1, false),
            ("macos", "x86_64", 1, false),
            ("windows", "x86_64", 2, true),
        ] {
            let release = Release::for_platform(os, arch, None).unwrap();
            assert_eq!(release.archives.len(), count, "{os} {arch}");
            assert_eq!(release.vulkan, vulkan, "{os} {arch}");
            for archive in &release.archives {
                assert!(archive.url.starts_with(
                    "https://github.com/betweentwomidnights/sa3.cpp/releases/download/v0.2.7/sa3-v0.2.7-"
                ));
                assert_eq!(archive.sha256.len(), 64);
                assert!(archive.sha256.chars().all(|c| c.is_ascii_hexdigit()));
            }
        }
    }

    #[test]
    fn a_platform_without_a_build_points_at_the_override() {
        let err = Release::for_platform("windows", "aarch64", None).unwrap_err();
        assert!(err.to_string().contains(TOOL_ENV), "{err}");
    }

    #[test]
    fn a_mirror_serves_the_same_archives_under_the_same_pins() {
        let upstream = Release::for_platform("linux", "x86_64", None).unwrap();
        let mirror =
            Release::for_platform("linux", "x86_64", Some("https://m.invalid/sa3/")).unwrap();
        assert_eq!(
            mirror.archives[0].url,
            "https://m.invalid/sa3/sa3-v0.2.7-linux-x64-core.zip"
        );
        assert_eq!(mirror.archives[0].sha256, upstream.archives[0].sha256);
        assert_ne!(mirror.marker(), upstream.marker());
    }

    #[test]
    fn the_install_lives_in_its_own_folder_under_bin() {
        assert_eq!(
            install_dir(Path::new("/m")),
            PathBuf::from("/m").join("bin").join("sa3")
        );
        assert!(tool_name().starts_with("sa3-generate"));
    }
}
