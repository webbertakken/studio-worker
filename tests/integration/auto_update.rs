//! Auto-update test against a wiremock GitHub Releases feed.
//!
//! We don't actually execute the installer here — that would replace the
//! test binary itself.  We verify the *decision* logic: parsing the feed,
//! comparing semver, and selecting the right asset URL.

use semver::Version;
use studio_worker::test_support::capture as captured_logs_for;
use studio_worker::update;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn release(tag: &str, prerelease: bool, draft: bool) -> serde_json::Value {
    let installer = if cfg!(target_os = "windows") {
        "studio-worker-installer.ps1"
    } else {
        "studio-worker-installer.sh"
    };
    serde_json::json!({
        "tag_name": tag,
        "prerelease": prerelease,
        "draft": draft,
        "assets": [{
            "name": installer,
            "browser_download_url": format!("https://example.com/{}/{}", tag, installer),
        }],
    })
}

#[tokio::test]
async fn check_reports_up_to_date_when_no_newer_release() {
    let server = MockServer::start().await;
    let body = serde_json::json!([
        release("v0.1.0", false, false),
        release("v0.0.9", false, false)
    ]);
    Mock::given(method("GET"))
        .and(path("/releases"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;

    let feed = format!("{}/releases", server.uri());
    let current = Version::new(0, 1, 0);
    let outcome = std::thread::spawn(move || update::check(&feed, &current))
        .join()
        .unwrap()
        .unwrap();
    match outcome {
        update::CheckOutcome::UpToDate { current } => assert_eq!(current, Version::new(0, 1, 0)),
        other => panic!("unexpected: {:?}", other),
    }
}

#[tokio::test]
async fn check_reports_newer_available() {
    let server = MockServer::start().await;
    let body = serde_json::json!([
        release("v0.1.0", false, false),
        release("v0.2.0", false, false),
        release("v0.1.5", false, false),
    ]);
    Mock::given(method("GET"))
        .and(path("/releases"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;

    let feed = format!("{}/releases", server.uri());
    let current = Version::new(0, 1, 0);
    let outcome = std::thread::spawn(move || update::check(&feed, &current))
        .join()
        .unwrap()
        .unwrap();
    match outcome {
        update::CheckOutcome::NewerAvailable { current, latest } => {
            assert_eq!(current, Version::new(0, 1, 0));
            assert_eq!(latest, Version::new(0, 2, 0));
        }
        other => panic!("unexpected: {:?}", other),
    }
}

#[tokio::test]
async fn check_reports_newer_with_live_component_prefixed_tags() {
    // Regression: the live GitHub feed tags releases `studio-worker-v*`
    // (release-please / cargo-dist), not bare `v*`.  The updater must
    // read the version out of that shape or `check for updates` always
    // reports "up to date" even when a newer build is published.
    let server = MockServer::start().await;
    let body = serde_json::json!([
        release("studio-worker-v0.4.1", false, false),
        release("studio-worker-v0.4.2", false, false),
    ]);
    Mock::given(method("GET"))
        .and(path("/releases"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;

    let feed = format!("{}/releases", server.uri());
    let current = Version::new(0, 4, 1);
    let outcome = std::thread::spawn(move || update::check(&feed, &current))
        .join()
        .unwrap()
        .unwrap();
    match outcome {
        update::CheckOutcome::NewerAvailable { current, latest } => {
            assert_eq!(current, Version::new(0, 4, 1));
            assert_eq!(latest, Version::new(0, 4, 2));
        }
        other => panic!("unexpected: {:?}", other),
    }
}

#[tokio::test]
async fn check_skips_prereleases() {
    let server = MockServer::start().await;
    let body = serde_json::json!([
        release("v0.1.0", false, false),
        release("v0.3.0-rc.1", true, false),
    ]);
    Mock::given(method("GET"))
        .and(path("/releases"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;

    let feed = format!("{}/releases", server.uri());
    let current = Version::new(0, 1, 0);
    let outcome = std::thread::spawn(move || update::check(&feed, &current))
        .join()
        .unwrap()
        .unwrap();
    assert!(matches!(outcome, update::CheckOutcome::UpToDate { .. }));
}

#[tokio::test]
async fn check_skips_drafts() {
    let server = MockServer::start().await;
    let body = serde_json::json!([
        release("v0.1.0", false, false),
        release("v0.9.0", false, true), // draft
    ]);
    Mock::given(method("GET"))
        .and(path("/releases"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;

    let feed = format!("{}/releases", server.uri());
    let current = Version::new(0, 1, 0);
    let outcome = std::thread::spawn(move || update::check(&feed, &current))
        .join()
        .unwrap()
        .unwrap();
    assert!(matches!(outcome, update::CheckOutcome::UpToDate { .. }));
}

#[tokio::test]
async fn check_accepts_latest_endpoint_object_shape() {
    let server = MockServer::start().await;
    let body = release("v9.9.9", false, false);
    Mock::given(method("GET"))
        .and(path("/releases/latest"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;

    let feed = format!("{}/releases/latest", server.uri());
    let current = Version::new(0, 1, 0);
    let outcome = std::thread::spawn(move || update::check(&feed, &current))
        .join()
        .unwrap()
        .unwrap();
    match outcome {
        update::CheckOutcome::NewerAvailable { latest, .. } => {
            assert_eq!(latest, Version::new(9, 9, 9));
        }
        other => panic!("unexpected: {:?}", other),
    }
}

#[tokio::test]
async fn parse_tag_strips_v_prefix() {
    assert_eq!(update::parse_tag("v1.2.3"), Some(Version::new(1, 2, 3)));
    assert_eq!(update::parse_tag("1.2.3"), Some(Version::new(1, 2, 3)));
    assert_eq!(update::parse_tag("garbage"), None);
    // The component-prefixed shape the repo actually ships.
    assert_eq!(
        update::parse_tag("studio-worker-v0.4.2"),
        Some(Version::new(0, 4, 2))
    );
}

#[tokio::test]
async fn check_surfaces_5xx_from_feed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/releases"))
        .respond_with(ResponseTemplate::new(503).set_body_string("down"))
        .mount(&server)
        .await;
    let feed = format!("{}/releases", server.uri());
    let current = Version::new(0, 1, 0);
    let err = std::thread::spawn(move || update::check(&feed, &current))
        .join()
        .unwrap()
        .unwrap_err();
    assert!(err.to_string().contains("503"));
}

#[tokio::test]
async fn real_runner_can_be_constructed() {
    let _ = update::RealRunner;
}

// ---------------------------------------------------------------------------
// RealRunner::download — the live-network installer fetch.  These drive
// the real reqwest::blocking path against a wiremock server so the
// happy path and the truncated-download guard are both proven
// end-to-end (not just the pure `verify_download_len` unit tests).
//
// reqwest::blocking panics if called from inside a tokio runtime, so
// each download runs on a plain OS thread — the same pattern the
// `check_*` tests above use for `update::check`.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn real_runner_download_writes_body_when_length_matches() {
    use studio_worker::update::{RealRunner, UpdateRunner};
    let server = MockServer::start().await;
    let body = b"#!/bin/sh\necho real installer\n".to_vec();
    Mock::given(method("GET"))
        .and(path("/installer.sh"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
        .mount(&server)
        .await;
    let url = format!("{}/installer.sh", server.uri());
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("installer.sh");
    let dest_for_thread = dest.clone();
    std::thread::spawn(move || RealRunner.download(&url, &dest_for_thread))
        .join()
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), body);
}

#[tokio::test]
async fn real_runner_download_rejects_truncated_body() {
    use studio_worker::update::{RealRunner, UpdateRunner};
    let server = MockServer::start().await;
    // Declare a Content-Length far larger than the body actually sent.
    // reqwest sees the framed message end early and the download must
    // not silently succeed — a half-written installer would then be
    // executed.
    Mock::given(method("GET"))
        .and(path("/installer.sh"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-length", "9999")
                .set_body_bytes(b"too short".to_vec()),
        )
        .mount(&server)
        .await;
    let url = format!("{}/installer.sh", server.uri());
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("installer.sh");
    let dest_for_thread = dest.clone();
    let result = std::thread::spawn(move || RealRunner.download(&url, &dest_for_thread))
        .join()
        .unwrap();
    assert!(
        result.is_err(),
        "a truncated installer download must be rejected, not silently accepted"
    );
}

#[tokio::test]
async fn restart_argv_returns_current_exe() {
    let (bin, _args) = update::restart_argv();
    assert!(!bin.as_os_str().is_empty());
}

// ---------------------------------------------------------------------------
// Tracing emission — proves the auto-update path leaves operator-visible
// breadcrumbs for every state transition (feed fetch, download, installer
// run).  Without this an update that stalls or misbehaves is invisible
// outside of the runtime's coarse-grained log-shipper entries.
//
// The shared `test_support::capture` helper (re-exported above as
// `captured_logs_for`) installs one process-global subscriber +
// thread-local sink.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fetch_releases_emits_debug_event_on_success() {
    let server = MockServer::start().await;
    let body = serde_json::json!([release("v0.1.0", false, false)]);
    Mock::given(method("GET"))
        .and(path("/releases"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    let feed = format!("{}/releases", server.uri());
    let logs = captured_logs_for(move || {
        update::fetch_releases(&feed).unwrap();
    });

    assert!(logs.contains("DEBUG"), "expected DEBUG event, got: {logs}");
    assert!(logs.contains("/releases"), "expected feed url: {logs}");
    assert!(logs.contains("status=200"), "expected status field: {logs}");
    assert!(
        logs.contains("releases=1"),
        "expected releases count: {logs}"
    );
    assert!(logs.contains("elapsed_ms"), "expected elapsed_ms: {logs}");
}

#[tokio::test]
async fn fetch_releases_emits_warn_event_on_non_2xx() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/releases"))
        .respond_with(ResponseTemplate::new(503).set_body_string("down"))
        .mount(&server)
        .await;
    let feed = format!("{}/releases", server.uri());
    let logs = captured_logs_for(move || {
        let _ = update::fetch_releases(&feed);
    });

    assert!(logs.contains("WARN"), "expected WARN event, got: {logs}");
    assert!(logs.contains("status=503"), "expected status field: {logs}");
    assert!(logs.contains("/releases"), "expected feed url: {logs}");
}
