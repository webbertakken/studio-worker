//! Who built a release (docs/runtime/release-origin.md).
//!
//! Whoever may publish a release may put anything in it, so a release counts for nothing until
//! [`Prover`] has shown that this repository's release workflow built it, for that very version,
//! from a commit on `main`.  The proof is the Sigstore signature the workflow puts beside the files
//! it built, and GitHub's answer whether the signed commit lies on `main`.
//!
//! The installers take a [`ProvenRelease`], which only this module makes, so nothing reaches a
//! disk or a shell without it.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;
use sigstore_verify::trust_root::{SigstoreInstance, TrustedRoot, TufBootstrap, TufConfig};
use sigstore_verify::types::{ArtifactDigest, Bundle, SignatureContent, Statement};
use sigstore_verify::{Error as SigstoreError, VerificationPolicy};
use tracing::{info, warn};

use crate::types::{GithubRelease, GithubReleaseAsset};

const TRACE_TARGET: &str = "studio_worker::release_origin";

/// The signature's file name in a release.
pub const SIGNATURE_ASSET: &str = "studio-worker.sigstore.json";

/// GitHub's API.
pub const GITHUB_API: &str = "https://api.github.com";

/// Who vouches for the identity of a GitHub workflow run.
const ISSUER: &str = "https://token.actions.githubusercontent.com";
/// What a signed build record is called.
const BUILD_RECORD: &str = "https://slsa.dev/provenance/v1";

const TIMEOUT: Duration = Duration::from_secs(20);
/// A signature over a release's files takes about 15 kB, a comparison of two commits about 12 kB.
const MAX_ANSWER_BYTES: u64 = 4 * 1024 * 1024;

/// Why a release does not count as this repository's own build.  Each reads as the end of
/// "0.5.0 was not installed: …".
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unproven {
    #[error("it is not signed")]
    Unsigned,
    #[error("its signature does not hold ({0})")]
    BadSignature(String),
    #[error("it was built by {found}, not by {expected}")]
    OtherBuild { expected: String, found: String },
    #[error("it was built from commit {commit}, which is not on main")]
    NotOnMain { commit: String },
    #[error("{file} is not the file that was signed")]
    Replaced { file: String },
    /// Neither proven nor disproven.
    #[error("nobody could tell who built it ({0})")]
    NoAnswer(String),
}

/// The build a release must come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// `owner/name`.
    pub repository: String,
    /// GitHub's number for the repository, which a namesake does not get.
    pub repository_id: String,
    /// The release workflow, from the repository's root.
    pub workflow: String,
}

impl Origin {
    pub fn studio_worker() -> Self {
        Self {
            repository: "webbertakken/studio-worker".into(),
            repository_id: "1240900913".into(),
            workflow: ".github/workflows/release.yml".into(),
        }
    }

    /// The workflow run that builds `tag`, as its signature names it.
    fn signer(&self, tag: &str) -> String {
        format!(
            "https://github.com/{}/{}@refs/tags/{tag}",
            self.repository, self.workflow
        )
    }
}

/// The keys a signature is judged by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keys {
    /// Sigstore's newest, renewed over TUF from the root this binary carries.
    Newest { url: String },
    /// Those this binary carries.
    Carried,
}

impl Keys {
    pub fn sigstore() -> Self {
        Self::Newest {
            url: SigstoreInstance::PublicGood.tuf_url().into(),
        }
    }

    /// The keys, and why they are not the newest when they could not be renewed.  The keys this
    /// binary carries still hold for what they signed, so a worker that cannot reach Sigstore keeps
    /// updating until a key it does not know signs.
    fn load(&self) -> Result<(TrustedRoot, Option<String>), Unproven> {
        let carried = || {
            TrustedRoot::from_embedded(SigstoreInstance::PublicGood)
                .map_err(|e| Unproven::NoAnswer(format!("the keys of this worker: {e}")))
        };
        let Self::Newest { url } = self else {
            return Ok((carried()?, None));
        };
        match renewed_keys(url) {
            Ok(root) => Ok((root, None)),
            Err(e) => {
                let error = format!("{e:#}");
                info!(target: TRACE_TARGET, op = "keys", url = %url, error = %error,
                    "Sigstore's newest keys could not be fetched; using those this worker carries");
                Ok((carried()?, Some(error)))
            }
        }
    }
}

fn renewed_keys(url: &str) -> Result<TrustedRoot> {
    let client = crate::net::async_http_client()
        .timeout(TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
        .context("building the client for Sigstore's keys")?;
    let config = TufConfig::custom(
        url,
        TufBootstrap::trusted(SigstoreInstance::PublicGood.tuf_root()),
    )
    .with_http_client(client)
    .without_cache();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting a runtime for Sigstore's keys")?
        .block_on(TrustedRoot::from_tuf(config))
        .context("fetching Sigstore's keys")
}

const USER_AGENT: &str = concat!("studio-worker/", env!("CARGO_PKG_VERSION"));

/// What a signature that holds says.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Signed {
    /// The commit the files were built from.
    commit: String,
    /// sha256 by file name.
    files: BTreeMap<String, String>,
}

/// Read the signature `text` and hold it against the build of `tag` by `origin`.
fn read_signature(
    text: &str,
    origin: &Origin,
    tag: &str,
    keys: &TrustedRoot,
) -> Result<Signed, SignatureFault> {
    let bad = |reason: &str| SignatureFault::Content(Unproven::BadSignature(reason.into()));
    let bundle = Bundle::from_json(text.trim()).map_err(|e| bad(&e.to_string()))?;
    let SignatureContent::DsseEnvelope(envelope) = &bundle.content else {
        return Err(bad("it signs no build record"));
    };
    let record: Statement = serde_json::from_slice(envelope.payload.as_bytes())
        .map_err(|e| bad(&format!("unreadable build record: {e}")))?;
    if record.predicate_type != BUILD_RECORD {
        return Err(bad(&format!("it signs a {}", record.predicate_type)));
    }
    let mut files = BTreeMap::new();
    let mut any = None;
    for subject in &record.subject {
        let digest = subject
            .digest
            .sha256
            .ok_or_else(|| bad(&format!("no sha256 for {}", subject.name)))?;
        any = Some(digest);
        if files
            .insert(subject.name.clone(), digest.to_hex())
            .is_some()
        {
            return Err(bad(&format!("it names {} twice", subject.name)));
        }
    }
    let any = any.ok_or_else(|| bad("it names no file"))?;

    // The signature covers the whole record, so one of its files stands for all of them.
    let expected = origin.signer(tag);
    let policy = VerificationPolicy::new(expected.clone(), ISSUER);
    let verified = sigstore_verify::verify(ArtifactDigest::sha256(any), &bundle, &policy, keys)
        .map_err(|e| SignatureFault::from_sigstore(e, &expected))?;
    let claims = verified
        .certificate()
        .map(|certificate| certificate.ci_claims.clone())
        .ok_or_else(|| bad("no certificate"))?;

    // The identity above is a name; these say what stood behind it.
    let commit = claims.source_repository_digest.clone().unwrap_or_default();
    let wanted = [
        (
            "the repository",
            &claims.source_repository_uri,
            format!("https://github.com/{}", origin.repository),
        ),
        (
            "the repository number",
            &claims.source_repository_identifier,
            origin.repository_id.clone(),
        ),
        (
            "the tag",
            &claims.source_repository_ref,
            format!("refs/tags/{tag}"),
        ),
        (
            "the workflow's commit",
            &claims.build_signer_digest,
            commit.clone(),
        ),
        (
            "the machine",
            &claims.runner_environment,
            "github-hosted".into(),
        ),
    ];
    for (what, found, expected) in wanted {
        let found = found.as_deref().unwrap_or("nobody knows what");
        if found != expected {
            return Err(SignatureFault::Content(Unproven::OtherBuild {
                expected: format!("{what} {expected}"),
                found: format!("{what} {found}"),
            }));
        }
    }
    if !is_commit(&commit) {
        return Err(bad("it names no commit"));
    }
    Ok(Signed { commit, files })
}

fn is_commit(text: &str) -> bool {
    text.len() == 40 && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// Why [`read_signature`] refused.
#[derive(Debug)]
enum SignatureFault {
    /// What it says is not what was asked for: newer keys change nothing.
    Content(Unproven),
    /// The keys at hand do not confirm it.
    Keys(String),
}

impl SignatureFault {
    fn from_sigstore(error: SigstoreError, expected: &str) -> Self {
        let other = |found: String| {
            Self::Content(Unproven::OtherBuild {
                expected: expected.into(),
                found,
            })
        };
        match error {
            SigstoreError::IdentityMismatch { actual, .. } => {
                other(actual.map_or("nobody knows who".into(), |name| name.to_string()))
            }
            SigstoreError::IssuerMismatch { actual, .. } => other(format!(
                "a namesake known to {}",
                actual.unwrap_or_else(|| "nobody".into())
            )),
            error => Self::Keys(error.to_string()),
        }
    }

    /// `not_renewed`: why the keys at hand are not the newest, if they are not.  A key they do not
    /// know may then be a new one, so nobody can tell yet.
    fn judge(self, not_renewed: Option<String>) -> Unproven {
        match (self, not_renewed) {
            (Self::Content(reason), _) => reason,
            (Self::Keys(reason), None) => Unproven::BadSignature(reason),
            (Self::Keys(_), Some(error)) => {
                Unproven::NoAnswer(format!("Sigstore's newest keys are out of reach: {error}"))
            }
        }
    }
}

/// Shows where a release was built, or says why that cannot be shown.
#[derive(Debug, Clone)]
pub struct Prover {
    pub origin: Origin,
    /// GitHub's API: [`GITHUB_API`], a stand-in in tests.
    pub api: String,
    pub keys: Keys,
    /// Asked with it, GitHub answers more often than it does a stranger.  A worker has none.
    pub token: Option<String>,
}

impl Default for Prover {
    fn default() -> Self {
        Self {
            origin: Origin::studio_worker(),
            api: GITHUB_API.into(),
            keys: Keys::sigstore(),
            token: None,
        }
    }
}

impl Prover {
    /// Blocks on the network: call it off the async runtime.
    pub fn prove(&self, release: &GithubRelease) -> Result<ProvenRelease, Unproven> {
        let proven = self.try_prove(release);
        match &proven {
            Ok(proven) => info!(target: TRACE_TARGET, op = "prove", tag = %release.tag_name,
                commit = %proven.commit, files = proven.files.len(), "release proven"),
            Err(reason) => info!(target: TRACE_TARGET, op = "prove", tag = %release.tag_name,
                reason = %reason, "release not proven"),
        }
        proven
    }

    fn try_prove(&self, release: &GithubRelease) -> Result<ProvenRelease, Unproven> {
        let signature = release
            .assets
            .iter()
            .find(|asset| asset.name == SIGNATURE_ASSET)
            .ok_or(Unproven::Unsigned)?;
        crate::update::validate_installer_download_url(&signature.browser_download_url)
            .map_err(|e| Unproven::BadSignature(format!("{e:#}")))?;
        let text = self
            .get(&signature.browser_download_url, None)?
            .ok_or(Unproven::Unsigned)?;
        let signed = self.examine(&release.tag_name, &text)?;
        // GitHub tells what it holds under each name, so a file put in the place of a signed one
        // shows before anything is downloaded or any job has to wait.
        for asset in &release.assets {
            let held = asset
                .digest
                .as_deref()
                .and_then(|d| d.strip_prefix("sha256:"));
            if let (Some(held), Some(built)) = (held, signed.files.get(&asset.name)) {
                if !held.eq_ignore_ascii_case(built) {
                    return Err(Unproven::Replaced {
                        file: asset.name.clone(),
                    });
                }
            }
        }
        Ok(ProvenRelease {
            tag: release.tag_name.clone(),
            commit: signed.commit,
            assets: release.assets.clone(),
            files: signed.files,
        })
    }

    /// Hold every file in `folder` against the signature that lies there: what the release workflow
    /// is about to publish as `tag`, asked the way a worker asks.  Answers how many files it covers.
    pub fn prove_folder(&self, tag: &str, folder: &Path) -> Result<usize> {
        let path = folder.join(SIGNATURE_ASSET);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let signed = self.examine(tag, &text)?;
        let mut covered = 0;
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == SIGNATURE_ASSET {
                continue;
            }
            let Some(sha256) = signed.files.get(&name) else {
                anyhow::bail!("{name} is not signed");
            };
            ProvenAsset {
                name: &name,
                url: "",
                sha256,
            }
            .check(&entry.path())?;
            covered += 1;
        }
        anyhow::ensure!(covered > 0, "{} holds no file", folder.display());
        Ok(covered)
    }

    fn examine(&self, tag: &str, signature: &str) -> Result<Signed, Unproven> {
        let (keys, not_renewed) = self.keys.load()?;
        let signed = read_signature(signature, &self.origin, tag, &keys)
            .map_err(|fault| fault.judge(not_renewed))?;
        self.on_main(&signed.commit)?;
        Ok(signed)
    }

    /// A tag can point at any commit, and the workflow then runs as that commit has it, so a build
    /// is worth what the commit is worth: only `main` takes nothing but reviewed changes.
    fn on_main(&self, commit: &str) -> Result<(), Unproven> {
        #[derive(Deserialize)]
        struct Ref {
            #[serde(rename = "ref")]
            name: String,
            object: Commit,
        }
        #[derive(Deserialize)]
        struct Commit {
            sha: String,
        }
        #[derive(Deserialize)]
        struct Comparison {
            merge_base_commit: Commit,
        }
        let not_on_main = || Unproven::NotOnMain {
            commit: commit.into(),
        };
        // By its full name and then by commit: a tag called `main` changes nothing.
        let main: Ref = self
            .ask("git/ref/heads/main")?
            .ok_or_else(|| Unproven::NoAnswer("GitHub knows no main branch".into()))?;
        if main.name != "refs/heads/main" || !is_commit(&main.object.sha) {
            return Err(Unproven::NoAnswer(format!(
                "GitHub answered {} for main",
                main.name
            )));
        }
        let comparison: Comparison = self
            .ask(&format!("compare/{}...{commit}", main.object.sha))?
            .ok_or_else(not_on_main)?;
        // Where the two histories meet is the commit itself only when `main` holds it.
        if comparison
            .merge_base_commit
            .sha
            .eq_ignore_ascii_case(commit)
        {
            Ok(())
        } else {
            Err(not_on_main())
        }
    }

    /// `None`: GitHub knows no such thing.
    fn ask<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<Option<T>, Unproven> {
        let url = format!("{}/repos/{}/{path}", self.api, self.origin.repository);
        let Some(text) = self.get(&url, self.token.as_deref())? else {
            return Ok(None);
        };
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| Unproven::NoAnswer(format!("GitHub's answer makes no sense: {e}")))
    }

    fn get(&self, url: &str, token: Option<&str>) -> Result<Option<String>, Unproven> {
        let silent = |e: &dyn std::fmt::Display| {
            warn_quietly(url, e);
            Unproven::NoAnswer("GitHub did not answer".into())
        };
        let client = crate::net::http_client()
            .timeout(TIMEOUT)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|e| silent(&e))?;
        let mut request = client.get(url);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().map_err(|e| silent(&e))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(silent(&status));
        }
        let mut text = String::new();
        response
            .take(MAX_ANSWER_BYTES)
            .read_to_string(&mut text)
            .map_err(|e| silent(&e))?;
        Ok(Some(text))
    }
}

/// `studio-worker verify-release`: print what `folder` is as a release of `tag`, or fail.
pub async fn verify_release(tag: String, folder: std::path::PathBuf) -> Result<()> {
    let prover = Prover {
        token: std::env::var("GITHUB_TOKEN").ok().filter(|t| !t.is_empty()),
        ..Prover::default()
    };
    let shown = tag.clone();
    let files = tokio::task::spawn_blocking(move || prover.prove_folder(&tag, &folder)).await??;
    println!("a worker installs {shown}: {files} files, signed by its release workflow");
    Ok(())
}

/// The cause, for whoever reads the process log; the worker's own log gets one plain sentence.
fn warn_quietly(url: &str, error: &dyn std::fmt::Display) {
    info!(target: TRACE_TARGET, op = "get", url, error = %error, "no usable answer");
}

/// A release this repository's own workflow built from a commit on `main`, for the version its tag
/// names.  Only [`Prover::prove`] makes one.
#[derive(Debug, Clone)]
pub struct ProvenRelease {
    tag: String,
    commit: String,
    assets: Vec<GithubReleaseAsset>,
    files: BTreeMap<String, String>,
}

impl ProvenRelease {
    pub fn tag(&self) -> &str {
        &self.tag
    }

    /// The commit it was built from.
    pub fn commit(&self) -> &str {
        &self.commit
    }

    /// The file `name`, when the release has it and the signature covers it.
    pub fn asset(&self, name: &str) -> Option<ProvenAsset<'_>> {
        let asset = self.assets.iter().find(|asset| asset.name == name)?;
        let (name, sha256) = self.files.get_key_value(name)?;
        Some(ProvenAsset {
            name,
            url: &asset.browser_download_url,
            sha256,
        })
    }

    /// A release as if proven, holding `files` (name, content) at `https://github.com/r/<name>`.
    #[cfg(test)]
    pub(crate) fn of(tag: &str, files: &[(&str, &[u8])]) -> Self {
        use sha2::Digest;
        Self {
            tag: tag.into(),
            commit: "0".repeat(40),
            assets: files
                .iter()
                .map(|(name, _)| GithubReleaseAsset {
                    name: (*name).into(),
                    browser_download_url: format!("https://github.com/r/{name}"),
                    digest: None,
                })
                .collect(),
            files: files
                .iter()
                .map(|(name, content)| ((*name).into(), hex::encode(sha2::Sha256::digest(content))))
                .collect(),
        }
    }
}

/// One file of a [`ProvenRelease`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProvenAsset<'a> {
    pub name: &'a str,
    pub url: &'a str,
    sha256: &'a str,
}

impl ProvenAsset<'_> {
    /// Have `download` put this file at `dest`; an error, and no file, unless its bytes are the ones
    /// that were signed.
    pub fn fetch(
        &self,
        dest: &Path,
        download: impl FnOnce(&str, &Path) -> Result<()>,
    ) -> Result<()> {
        download(self.url, dest)?;
        self.check(dest).inspect_err(|_| {
            if let Err(e) = std::fs::remove_file(dest) {
                warn!(target: TRACE_TARGET, op = "fetch", path = %dest.display(), error = %e,
                    "could not remove a file that is not the signed one");
            }
        })
    }

    fn check(&self, path: &Path) -> Result<()> {
        let found = crate::engine::download::sha256_hex_of_file(path)?;
        if found.eq_ignore_ascii_case(self.sha256) {
            info!(target: TRACE_TARGET, op = "check", file = self.name, sha256 = self.sha256,
                "the file is the signed one");
            return Ok(());
        }
        Err(Unproven::Replaced {
            file: self.name.into(),
        }
        .into())
    }
}
