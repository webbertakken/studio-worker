//! The programs this worker downloads and runs, each held to the sha256 of the file it was tried
//! with: whoever may put another file under a release's name does not get it run here.
//!
//! `pinned-programs.sha256` lists them, one `<sha256>  <url>` a line; the *Pinned assets drift*
//! workflow downloads them all and compares.  An address the operator names (a mirror, a build of
//! their own) is theirs to vouch for.

use std::path::Path;

use anyhow::{Context, Result};
use tracing::info;

use super::download;

const TRACE_TARGET: &str = "studio_worker::engine::pinned";

const PINS: &str = include_str!("pinned-programs.sha256");

/// Every pinned file: its sha256 and its address.
fn pins() -> impl Iterator<Item = (&'static str, &'static str)> {
    PINS.lines().filter_map(|line| line.split_once("  "))
}

/// The archive a program comes in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramArchive {
    url: String,
    /// `None` only for an address the operator named.
    sha256: Option<&'static str>,
}

impl ProgramArchive {
    /// The archive at `url`, which must be pinned.
    pub fn pinned(url: String) -> Result<Self> {
        let archive = Self::named_by_operator(url);
        anyhow::ensure!(
            archive.sha256.is_some(),
            "{} has no pinned sha256; nothing is downloaded",
            archive.url
        );
        Ok(archive)
    }

    /// The archive at `url`, which the operator chose: held to a sha256 when it is a pinned one.
    pub fn named_by_operator(url: String) -> Self {
        let sha256 = pins()
            .find(|(_, pinned)| *pinned == url)
            .map(|(sha, _)| sha);
        Self { url, sha256 }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// What lies beside an install to tell which archive it came from.
    pub fn marker(&self) -> String {
        match self.sha256 {
            Some(sha256) => format!("{sha256}  {}", self.url),
            None => self.url.clone(),
        }
    }

    /// Whether the marker file at `path` names this archive.
    pub fn is_marked_at(&self, path: &Path) -> bool {
        std::fs::read_to_string(path).is_ok_and(|marker| marker.trim() == self.marker())
    }

    /// Download it to `dest`; an error, and no file, when it is not the pinned one.
    pub fn download(&self, dest: &Path) -> Result<()> {
        if self.sha256.is_none() {
            info!(target: TRACE_TARGET, op = "download", url = %self.url,
                "the operator named this address; it is not held to a sha256");
        }
        download::download_file_verified(&self.url, dest, self.sha256)
            .with_context(|| format!("downloading {}", self.url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_pins_one_file_of_a_release() {
        let mut urls = std::collections::HashSet::new();
        assert_eq!(pins().count(), PINS.lines().count());
        for (sha256, url) in pins() {
            assert_eq!(sha256.len(), 64, "{url}");
            assert!(sha256.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
            assert!(url.starts_with("https://github.com/"), "{url}");
            assert!(url.contains("/releases/download/"), "{url}");
            assert!(urls.insert(url), "{url} is pinned twice");
        }
    }

    #[test]
    fn an_address_nobody_pinned_is_refused_unless_the_operator_named_it() {
        let url = "https://github.com/o/r/releases/download/v1/tool.zip".to_string();
        let error = ProgramArchive::pinned(url.clone()).unwrap_err();
        assert!(error.to_string().contains("no pinned sha256"), "{error}");
        let named = ProgramArchive::named_by_operator(url.clone());
        assert_eq!(named.sha256, None);
        assert_eq!(named.marker(), url);
    }

    #[test]
    fn a_pinned_address_is_held_to_its_sha256_whoever_names_it() {
        let (sha256, url) = pins().next().unwrap();
        let archive = ProgramArchive::named_by_operator(url.into());
        assert_eq!(archive.sha256, Some(sha256));
        assert_eq!(archive, ProgramArchive::pinned(url.into()).unwrap());
    }

    #[test]
    fn an_install_is_known_by_its_sha256_too() {
        let (sha256, url) = pins().next().unwrap();
        let archive = ProgramArchive::pinned(url.into()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("marker");
        assert!(!archive.is_marked_at(&marker), "no marker");
        std::fs::write(&marker, url).unwrap();
        assert!(!archive.is_marked_at(&marker), "from before it was pinned");
        std::fs::write(&marker, format!("{sha256}  {url}\n")).unwrap();
        assert!(archive.is_marked_at(&marker));
    }
}
