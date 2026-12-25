//! Which releases count as built by whom (`release_origin.rs`), against a made-up GitHub and a real
//! project's real signature.

use base64::Engine as _;
use studio_worker::release_origin::{
    Keys, Origin, ProvenRelease, Prover, Unproven, SIGNATURE_ASSET,
};
use studio_worker::types::GithubRelease;
use wiremock::MockServer;

use crate::signed::{self, Release, COMMIT, FILE, FILE_NAME, SIGNATURE};

/// Judge `release` as `github` tells it.
async fn prove_with(
    prover: Prover,
    github: &MockServer,
    release: &Release,
) -> Result<ProvenRelease, Unproven> {
    let release: GithubRelease = serde_json::from_value(release.json(github)).unwrap();
    tokio::task::spawn_blocking(move || prover.prove(&release))
        .await
        .unwrap()
}

async fn prove(release: Release) -> Result<ProvenRelease, Unproven> {
    let github = signed::github(std::slice::from_ref(&release)).await;
    prove_with(signed::prover(&github), &github, &release).await
}

fn ours() -> Release {
    Release::signed("0.54.13")
}

#[tokio::test]
async fn a_release_of_the_named_workflow_from_main_is_proven() {
    let proven = prove(ours()).await.unwrap();
    assert_eq!(proven.tag(), "v0.54.13");
    assert_eq!(proven.commit(), COMMIT);
    assert_eq!(proven.asset(FILE_NAME).unwrap().name, FILE_NAME);
    assert!(
        proven.asset(SIGNATURE_ASSET).is_none(),
        "what the signature does not cover is not in it"
    );
}

#[tokio::test]
async fn a_release_nobody_signed_is_refused() {
    let refused = prove(Release::unsigned("0.54.13")).await.unwrap_err();
    assert_eq!(refused, Unproven::Unsigned);
}

/// Another workflow, another repository, and one that took over the name.
#[tokio::test]
async fn a_release_somebody_else_signed_is_refused() {
    let others = [
        Origin::studio_worker(),
        Origin {
            workflow: ".github/workflows/other.yml".into(),
            ..signed::origin()
        },
        Origin {
            repository_id: "1".into(),
            ..signed::origin()
        },
    ];
    for origin in others {
        let github = signed::github(&[ours()]).await;
        let prover = Prover {
            origin,
            ..signed::prover(&github)
        };
        let refused = prove_with(prover, &github, &ours()).await.unwrap_err();
        assert!(
            matches!(refused, Unproven::OtherBuild { .. }),
            "{refused:?}"
        );
    }
}

#[tokio::test]
async fn an_old_build_under_a_new_number_is_refused() {
    match prove(Release::signed("0.54.14")).await.unwrap_err() {
        Unproven::OtherBuild { expected, found } => {
            assert!(expected.ends_with("@refs/tags/v0.54.14"), "{expected}");
            assert!(found.ends_with("@refs/tags/v0.54.13"), "{found}");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_build_from_a_commit_that_is_not_on_main_is_refused() {
    let elsewhere = "00000000000000000000000000000000000000bb";
    let github = signed::github_where_histories_meet_at(elsewhere, &[ours()]).await;
    let refused = prove_with(signed::prover(&github), &github, &ours())
        .await
        .unwrap_err();
    assert_eq!(
        refused,
        Unproven::NotOnMain {
            commit: COMMIT.into()
        }
    );
}

#[tokio::test]
async fn a_file_replaced_in_the_release_is_refused() {
    let replaced = Release {
        digest: Some(format!("sha256:{}", "0".repeat(64))),
        ..ours()
    };
    let refused = prove(replaced).await.unwrap_err();
    assert_eq!(
        refused,
        Unproven::Replaced {
            file: FILE_NAME.into()
        }
    );
}

/// Whatever GitHub says it holds, the bytes that arrive are what counts.
#[tokio::test]
async fn bytes_that_were_not_signed_do_not_stay() {
    let proven = prove(ours()).await.unwrap();
    let asset = proven.asset(FILE_NAME).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("file");
    let serve = |bytes: &'static [u8]| {
        move |_: &str, dest: &std::path::Path| Ok(std::fs::write(dest, bytes)?)
    };

    asset.fetch(&dest, serve(FILE)).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), FILE);

    let error = asset.fetch(&dest, serve(b"something else")).unwrap_err();
    assert!(error
        .to_string()
        .contains("is not the file that was signed"));
    assert!(!dest.exists());
}

/// The signature with its build record changed by `change`.
fn altered(change: impl Fn(String) -> String) -> String {
    let base64 = base64::engine::general_purpose::STANDARD;
    let mut bundle: serde_json::Value = serde_json::from_str(SIGNATURE).unwrap();
    let payload = &mut bundle["dsseEnvelope"]["payload"];
    let record = base64.decode(payload.as_str().unwrap()).unwrap();
    *payload = base64
        .encode(change(String::from_utf8(record).unwrap()))
        .into();
    bundle.to_string()
}

#[tokio::test]
async fn a_signature_that_does_not_hold_is_refused() {
    let zeros = "0".repeat(64);
    let not_signatures = [
        altered(|record| record.replace(signed::FILE_SHA256, &zeros)),
        altered(|record| record.replace("slsa.dev/provenance", "example.com/anything")),
        altered(|_| "{}".into()),
        "not a signature".into(),
        String::new(),
    ];
    for signature in not_signatures {
        let release = Release {
            signature: Some(signature),
            ..ours()
        };
        let refused = prove(release).await.unwrap_err();
        assert!(matches!(refused, Unproven::BadSignature(_)), "{refused:?}");
    }
}

/// Neither proven nor refused, so it is tried again.
#[tokio::test]
async fn when_github_does_not_answer_nobody_can_tell() {
    let github = signed::github(&[ours()]).await;
    let prover = Prover {
        api: "http://127.0.0.1:9".into(),
        ..signed::prover(&github)
    };
    let refused = prove_with(prover, &github, &ours()).await.unwrap_err();
    assert_eq!(
        refused,
        Unproven::NoAnswer("GitHub did not answer".into()),
        "one plain sentence, whatever the network said"
    );
}

/// Sigstore renews its keys.  One that cannot be reached leaves those the worker carries, which
/// still hold for what they signed; a signature they do not know may be by a newer key.
#[tokio::test]
async fn when_sigstore_does_not_answer_the_keys_at_hand_decide() {
    let github = signed::github(&[ours()]).await;
    let out_of_reach = |github: &MockServer| Prover {
        keys: Keys::Newest {
            url: "http://127.0.0.1:9".into(),
        },
        ..signed::prover(github)
    };
    prove_with(out_of_reach(&github), &github, &ours())
        .await
        .unwrap();

    let unknown = Release {
        signature: Some(altered(|record| {
            record.replace(signed::FILE_SHA256, &"0".repeat(64))
        })),
        ..ours()
    };
    let github = signed::github(std::slice::from_ref(&unknown)).await;
    match prove_with(out_of_reach(&github), &github, &unknown).await {
        Err(Unproven::NoAnswer(why)) => assert!(why.contains("Sigstore"), "{why}"),
        other => panic!("{other:?}"),
    }
}

/// What the release workflow asks before it publishes: every file is signed, as a worker judges it.
#[tokio::test]
async fn a_folder_is_proven_only_when_every_file_in_it_is_signed() {
    let github = signed::github(&[]).await;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_path_buf();
    let check = |tag: &'static str| {
        let (prover, folder) = (signed::prover(&github), folder.clone());
        tokio::task::spawn_blocking(move || prover.prove_folder(tag, &folder))
    };
    let failure = |ended: anyhow::Result<usize>| format!("{:#}", ended.unwrap_err());

    let ended = check("v0.54.13").await.unwrap();
    assert!(failure(ended).contains(SIGNATURE_ASSET), "no signature");

    std::fs::write(folder.join(SIGNATURE_ASSET), SIGNATURE).unwrap();
    let ended = check("v0.54.13").await.unwrap();
    assert!(failure(ended).contains("holds no file"));

    std::fs::write(folder.join(FILE_NAME), FILE).unwrap();
    assert_eq!(check("v0.54.13").await.unwrap().unwrap(), 1);
    let ended = check("v0.54.14").await.unwrap();
    assert!(failure(ended).contains("refs/tags/v0.54.14"));

    std::fs::write(folder.join("extra.txt"), "extra").unwrap();
    let ended = check("v0.54.13").await.unwrap();
    assert!(failure(ended).contains("extra.txt is not signed"));

    std::fs::remove_file(folder.join("extra.txt")).unwrap();
    std::fs::write(folder.join(FILE_NAME), "other").unwrap();
    let ended = check("v0.54.13").await.unwrap();
    assert!(failure(ended).contains("is not the file that was signed"));
}
