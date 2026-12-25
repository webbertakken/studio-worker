//! Shared transport-level guards for everything the worker downloads.
//!
//! Model files, `sd-cli` archives, ONNX runtimes, and auto-update
//! installers all arrive over HTTP and are then either loaded into an
//! engine or executed — so a plaintext-`http` fetch is a
//! man-in-the-middle away from model poisoning or remote code
//! execution.  Every downloader routes its URL through
//! [`validate_download_url`] before the first byte is requested, and
//! [`http_client`] holds every redirect to the same rule.
//!
//! These are the operator's downloads.  An address a job names has a
//! rule of its own: [`crate::job_input`].

use std::sync::OnceLock;

use anyhow::{bail, Context, Result};
use reqwest::redirect;
use url::Url;

/// A blocking HTTP client builder that trusts only the Mozilla roots
/// baked into the binary, never the host trust store, so a bare box
/// without a CA bundle still reaches the studio, GitHub and the model
/// hosts, and follows a redirect only where [`may_redirect`] allows.
/// Every outbound client starts here.
pub fn http_client() -> reqwest::blocking::ClientBuilder {
    reqwest::blocking::Client::builder()
        .tls_certs_only(baked_roots().iter().cloned())
        .redirect(redirect_policy())
}

/// [`http_client`] for the libraries that ask for an asynchronous one.
pub fn async_http_client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .tls_certs_only(baked_roots().iter().cloned())
        .redirect(redirect_policy())
}

/// Most redirects one request follows.
const MAX_REDIRECTS: usize = 10;

/// Why a redirect was not followed.
#[derive(Debug, thiserror::Error)]
enum RedirectRefusal {
    #[error("redirect refused: {0} is not https")]
    Plaintext(Url),
    #[error("redirect refused: more than {MAX_REDIRECTS}")]
    TooMany,
}

/// The redirect rule of every client the worker builds: see [`may_redirect`].
pub fn redirect_policy() -> redirect::Policy {
    redirect::Policy::custom(|attempt| {
        let refusal = if attempt.previous().len() > MAX_REDIRECTS {
            RedirectRefusal::TooMany
        } else if !may_redirect(attempt.previous(), attempt.url()) {
            RedirectRefusal::Plaintext(attempt.url().clone())
        } else {
            return attempt.follow();
        };
        tracing::warn!(target: "studio_worker::net", op = "redirect", error = %refusal, "redirect not followed");
        attempt.error(refusal)
    })
}

/// Whether a request that went through `previous` may go on to `next`: always to `https`.  Plain
/// `http` only when no hop was `https` yet, and then only within the origin the request started at,
/// or from loopback to loopback (tests and mirrors).
fn may_redirect(previous: &[Url], next: &Url) -> bool {
    if next.scheme() == "https" {
        return true;
    }
    let plain = |url: &Url| url.scheme() == "http";
    let same_origin = previous
        .first()
        .is_some_and(|u| u.origin() == next.origin());
    let on_loopback = is_loopback(next) && previous.iter().all(is_loopback);
    plain(next) && previous.iter().all(plain) && (same_origin || on_loopback)
}

/// Whether `url` names this machine.  Typed hosts, so bracketed IPv6 (`[::1]`) is recognised too:
/// `host_str()` keeps the brackets and defeats `IpAddr::parse`.
fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// The *ring* crypto provider, the one place the worker names it.  rustls 0.23.48
/// deprecated it for lacking post-quantum key exchange; the worker stays on ring so a
/// source build needs no aws-lc (cmake, NASM) toolchain.
#[allow(deprecated)]
pub fn ring_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn baked_roots() -> &'static [reqwest::Certificate] {
    static ROOTS: OnceLock<Vec<reqwest::Certificate>> = OnceLock::new();
    ROOTS.get_or_init(|| {
        webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .filter_map(|der| reqwest::Certificate::from_der(der).ok())
            .collect()
    })
}

/// Refuse any download URL that is not `https`.  Loopback `http` is
/// allowed so test suites (wiremock) and air-gapped local mirrors keep
/// working; everything else — remote `http`, `file`, `ftp`, garbage —
/// is rejected before any request is made.  `what` names the artefact
/// class (e.g. `"model file"`, `"installer"`) so the error tells the
/// operator which config/registry entry to fix.
pub fn validate_download_url(raw: &str, what: &str) -> Result<()> {
    let url = Url::parse(raw).with_context(|| format!("invalid {what} URL {raw:?}"))?;
    if url.scheme() == "https" || (url.scheme() == "http" && is_loopback(&url)) {
        return Ok(());
    }
    bail!("{what} URL must use https (loopback http is allowed for tests/mirrors): {raw}");
}

/// The studio this worker belongs to and its worker token: a download from that studio's origin
/// carries the token, so the studio can serve its files to its own workers only.  Never sent to
/// any other origin (model hosts, GitHub, an app's files).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StudioCredential {
    origin: url::Origin,
    token: String,
}

impl StudioCredential {
    /// The credential for the studio at `base_url`, or `None` for an unparsable URL or no token.
    pub fn new(base_url: &str, token: &str) -> Option<Self> {
        let origin = Url::parse(base_url).ok()?.origin();
        (origin.is_tuple() && !token.is_empty()).then(|| Self {
            origin,
            token: token.to_owned(),
        })
    }

    /// The token to send to `url`: only when it is on the studio's own origin.
    pub fn bearer_for(&self, url: &str) -> Option<&str> {
        self.serves(&Url::parse(url).ok()?)
            .then_some(self.token.as_str())
    }

    /// Whether `url` is on the studio's own origin.
    pub fn serves(&self, url: &Url) -> bool {
        url.origin() == self.origin
    }
}

fn studio_credential() -> &'static parking_lot::RwLock<Option<StudioCredential>> {
    static CREDENTIAL: OnceLock<parking_lot::RwLock<Option<StudioCredential>>> = OnceLock::new();
    CREDENTIAL.get_or_init(|| parking_lot::RwLock::new(None))
}

/// Remember the studio this worker connects to, as each session starts (a relocation moves it).
pub fn set_studio_credential(credential: Option<StudioCredential>) {
    *studio_credential().write() = credential;
}

/// The request, with the worker token when `url` is on the worker's own studio.
pub fn with_studio_token(
    request: reqwest::blocking::RequestBuilder,
    url: &str,
) -> reqwest::blocking::RequestBuilder {
    match studio_credential()
        .read()
        .as_ref()
        .and_then(|c| c.bearer_for(url))
    {
        Some(token) => request.bearer_auth(token),
        None => request,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_studio_token_goes_to_the_studio_origin_only() {
        let credential =
            StudioCredential::new("https://studio.takken.io/graphics/api", "tok").unwrap();
        assert_eq!(
            credential.bearer_for(
                "https://studio.takken.io/api/v1/generation/assets/a/image/b/latest.png"
            ),
            Some("tok")
        );
        assert_eq!(
            credential.bearer_for("https://studio.minis.gg/graphics/api/x"),
            None
        );
        assert_eq!(credential.bearer_for("https://huggingface.co/m.gguf"), None);
        assert_eq!(credential.bearer_for("http://studio.takken.io/x"), None);
        assert_eq!(
            credential.bearer_for("https://studio.takken.io:8443/x"),
            None
        );
        assert_eq!(credential.bearer_for("not a url"), None);
    }

    #[test]
    fn a_credential_needs_a_url_and_a_token() {
        assert!(StudioCredential::new("https://studio.takken.io", "").is_none());
        assert!(StudioCredential::new("not a url", "tok").is_none());
        assert!(StudioCredential::new("data:text/plain,x", "tok").is_none());
    }

    #[test]
    fn every_baked_root_is_trusted() {
        assert_eq!(
            baked_roots().len(),
            webpki_root_certs::TLS_SERVER_ROOT_CERTS.len()
        );
        assert!(!baked_roots().is_empty());
    }

    #[test]
    fn the_http_client_builds_on_the_baked_roots() {
        http_client().build().expect("client builds");
    }

    #[test]
    fn https_urls_pass() {
        validate_download_url(
            "https://huggingface.co/x/y/resolve/main/m.gguf",
            "model file",
        )
        .unwrap();
        validate_download_url(
            "https://github.com/o/r/releases/download/v1/i.sh",
            "installer",
        )
        .unwrap();
    }

    #[test]
    fn loopback_http_passes_for_tests_and_mirrors() {
        validate_download_url("http://127.0.0.1:1234/m.gguf", "model file").unwrap();
        validate_download_url("http://localhost:1234/m.gguf", "model file").unwrap();
        validate_download_url("http://[::1]:1234/m.gguf", "model file").unwrap();
    }

    fn hops(urls: &[&str]) -> Vec<Url> {
        urls.iter().map(|u| Url::parse(u).unwrap()).collect()
    }

    #[test]
    fn a_redirect_stays_on_https() {
        for (previous, next, allowed) in [
            (vec!["https://a.test/"], "https://b.test/", true),
            (vec!["https://a.test/"], "http://a.test/", false),
            (vec!["https://a.test/"], "http://192.168.1.1/", false),
            (vec!["https://a.test/"], "http://127.0.0.1/", false),
            (vec!["https://a.test/"], "file:///etc/hostname", false),
            (vec!["http://127.0.0.1:1/"], "https://b.test/", true),
            (vec!["http://127.0.0.1:1/"], "http://localhost:2/", true),
            (vec!["http://127.0.0.1:1/"], "http://192.168.1.1/", false),
            (vec!["http://studio.lan:1/"], "http://studio.lan:1/b", true),
            (vec!["http://studio.lan:1/"], "http://127.0.0.1/", false),
            (
                vec!["http://127.0.0.1:1/", "https://b.test/"],
                "http://127.0.0.1:1/",
                false,
            ),
        ] {
            assert_eq!(
                may_redirect(&hops(&previous), &Url::parse(next).unwrap()),
                allowed,
                "{previous:?} -> {next}"
            );
        }
    }

    #[test]
    fn remote_http_is_rejected() {
        let err = validate_download_url("http://example.com/m.gguf", "model file")
            .unwrap_err()
            .to_string();
        assert!(err.contains("https"), "got: {err}");
        assert!(
            err.contains("model file"),
            "must name the artefact class: {err}"
        );
    }

    #[test]
    fn non_http_schemes_are_rejected() {
        for raw in [
            "file:///etc/passwd",
            "ftp://example.com/m.gguf",
            "javascript:alert(1)",
        ] {
            let err = validate_download_url(raw, "model file")
                .unwrap_err()
                .to_string();
            assert!(err.contains("https"), "{raw} must be rejected: {err}");
        }
    }

    #[test]
    fn malformed_urls_error_with_parse_context() {
        let err = validate_download_url("not a url", "model file")
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid model file URL"), "got: {err}");
    }
}
