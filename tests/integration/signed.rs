//! A stand-in for GitHub that serves releases, with what a real project signed as the proof.
//!
//! `tests/fixtures/release-origin` holds the public signature of beadhive v0.54.13 and one small
//! file it covers.  Its release workflow is built as ours is: run by a tag, signed by GitHub.

use studio_worker::release_origin::{Keys, Origin, Prover, SIGNATURE_ASSET};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

pub const SIGNATURE: &str =
    include_str!("../fixtures/release-origin/beadhive-v0.54.13.sigstore.json");
/// The signed file, and its name.
pub const FILE: &[u8] = include_bytes!("../fixtures/release-origin/sha256.sum");
pub const FILE_NAME: &str = "sha256.sum";
pub const FILE_SHA256: &str = "ac41807551684b832f48c5af2ab63865a7fd6a9b6d12cf19787fa7e58d3faf8c";
/// The commit it was built from.
pub const COMMIT: &str = "1365c339d26741d7de0def0e6e5b35434fa428e1";
/// Where `main` stands.
pub const MAIN: &str = "00000000000000000000000000000000000000aa";

pub fn origin() -> Origin {
    Origin {
        repository: "beadhive/beadhive".into(),
        repository_id: REPOSITORY_ID.into(),
        workflow: ".github/workflows/release.yml".into(),
    }
}

pub const REPOSITORY_ID: &str = "1297186619";

/// Asks `github` and judges by the keys the binary carries, so no test reaches a network.
pub fn prover(github: &MockServer) -> Prover {
    Prover {
        origin: origin(),
        api: github.uri(),
        keys: Keys::Carried,
        token: None,
    }
}

/// One release in the feed.
#[derive(Clone)]
pub struct Release {
    pub tag: String,
    pub signature: Option<String>,
    /// What GitHub says it holds as [`FILE_NAME`].
    pub digest: Option<String>,
}

impl Release {
    pub fn signed(version: &str) -> Self {
        Self {
            tag: format!("v{version}"),
            signature: Some(SIGNATURE.into()),
            digest: Some(format!("sha256:{FILE_SHA256}")),
        }
    }

    pub fn unsigned(version: &str) -> Self {
        Self {
            signature: None,
            ..Self::signed(version)
        }
    }

    pub fn json(&self, github: &MockServer) -> serde_json::Value {
        let url = |name: &str| format!("{}/download/{}/{name}", github.uri(), self.tag);
        let mut assets = vec![serde_json::json!({
            "name": FILE_NAME, "browser_download_url": url(FILE_NAME), "digest": self.digest,
        })];
        if self.signature.is_some() {
            assets.push(serde_json::json!({
                "name": SIGNATURE_ASSET, "browser_download_url": url(SIGNATURE_ASSET),
            }));
        }
        serde_json::json!({
            "tag_name": self.tag, "prerelease": false, "draft": false, "assets": assets,
        })
    }
}

/// GitHub with `releases`, and [`COMMIT`] on `main`.
pub async fn github(releases: &[Release]) -> MockServer {
    github_where_histories_meet_at(COMMIT, releases).await
}

/// GitHub with `releases`, where `main` and [`COMMIT`] last had `shared` in common.
pub async fn github_where_histories_meet_at(shared: &str, releases: &[Release]) -> MockServer {
    let github = MockServer::start().await;
    let feed: Vec<_> = releases.iter().map(|r| r.json(&github)).collect();
    answer(
        &github,
        "/releases",
        ResponseTemplate::new(200).set_body_json(feed),
    )
    .await;
    for release in releases {
        if let Some(signature) = &release.signature {
            let at = format!("/download/{}/{SIGNATURE_ASSET}", release.tag);
            let body = ResponseTemplate::new(200).set_body_string(signature.clone());
            answer(&github, &at, body).await;
        }
    }
    let repository = format!("/repos/{}", origin().repository);
    let main = serde_json::json!({ "ref": "refs/heads/main", "object": { "sha": MAIN } });
    answer(
        &github,
        &format!("{repository}/git/ref/heads/main"),
        ResponseTemplate::new(200).set_body_json(main),
    )
    .await;
    answer(
        &github,
        &format!("{repository}/compare/{MAIN}...{COMMIT}"),
        ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({ "merge_base_commit": { "sha": shared } })),
    )
    .await;
    github
}

async fn answer(github: &MockServer, at: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(response)
        .mount(github)
        .await;
}
