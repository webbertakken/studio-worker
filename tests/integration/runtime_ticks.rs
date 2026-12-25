//! The updater against a wiremock release feed (`updater.rs`): what it reports, how it waits for
//! jobs, when it restarts; plus a smoke test that `runtime::run` returns cleanly when aborted.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use semver::Version;
use studio_worker::job_gate::JobGate;
use studio_worker::runtime::WorkerObservers;
use studio_worker::updater::{UpdateDesk, UpdateRequest, UpdateSchedule, UpdateStatus, Updater};

use crate::signed::{self, Release};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The version the fixture's project built and signed.
const NEWER: &str = "0.54.13";

/// A feed answering `response`.
async fn feed(response: ResponseTemplate) -> MockServer {
    let feed = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/releases"))
        .respond_with(response)
        .mount(&feed)
        .await;
    feed
}

/// A feed with nothing newer.
async fn quiet_feed() -> MockServer {
    feed(ResponseTemplate::new(200).set_body_json(serde_json::json!([]))).await
}

/// A feed whose newest release is [`NEWER`], signed.
async fn newer_feed() -> MockServer {
    signed::github(&[Release::signed(NEWER)]).await
}

/// An updater on `feed` that waits `limit` for jobs and counts its installs instead of installing.
/// Keep the feed for as long as the updater asks it: wiremock hands a dropped one to the next test.
fn updater_on(feed: MockServer, limit: Duration) -> (Updater, Arc<AtomicU32>, MockServer) {
    let installs = Arc::new(AtomicU32::new(0));
    let mut updater = Updater::new(
        UpdateDesk::default(),
        JobGate::new(),
        Arc::default(),
        Arc::new(Mutex::new(Vec::new())),
        WorkerObservers::default(),
    );
    updater.feed = format!("{}/releases", feed.uri());
    updater.current = Version::new(0, 4, 0);
    updater.prover = signed::prover(&feed);
    updater.drain = updater.drain.with_timing(Duration::from_millis(5), limit);
    let counted = installs.clone();
    updater.install = Arc::new(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    (updater, installs, feed)
}

fn logged(updater: &Updater, level: &str, text: &str) -> bool {
    updater
        .logs
        .lock()
        .iter()
        .any(|e| e.level == level && e.category == "auto-update" && e.message.contains(text))
}

fn newer() -> String {
    NEWER.to_string()
}

const PATIENT: Duration = Duration::from_secs(5);

#[tokio::test]
async fn the_newest_version_is_up_to_date() {
    let (updater, installs, _feed) = updater_on(quiet_feed().await, PATIENT);
    let ended = updater.carry_out(UpdateRequest::Install).await;
    assert!(matches!(ended, UpdateStatus::UpToDate { .. }), "{ended:?}");
    assert_eq!(updater.desk.status(), ended);
    assert_eq!(installs.load(Ordering::SeqCst), 0);
    assert!(logged(&updater, "info", "up to date at"));
    assert!(
        updater
            .observers
            .recent_logs
            .lock()
            .iter()
            .any(|e| e.message.contains("up to date at")),
        "the Logs page shows it too"
    );
}

#[tokio::test]
async fn a_feed_that_fails_is_a_failed_check() {
    let (updater, _, _feed) = updater_on(feed(ResponseTemplate::new(500)).await, PATIENT);
    let ended = updater.carry_out(UpdateRequest::Check).await;
    assert!(
        matches!(ended, UpdateStatus::CheckFailed { .. }),
        "{ended:?}"
    );
    assert!(logged(&updater, "warn", "check failed"));
}

/// "GET <address>" alone tells nobody what to mend.
#[tokio::test]
async fn a_feed_nobody_answers_says_what_went_wrong() {
    let (mut updater, _, _feed) = updater_on(quiet_feed().await, PATIENT);
    updater.feed = "http://127.0.0.1:9/releases".into();
    match updater.carry_out(UpdateRequest::Check).await {
        UpdateStatus::CheckFailed { reason } => {
            assert!(reason.contains("127.0.0.1:9/releases: "), "{reason}")
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_check_shows_the_newer_version_and_leaves_it() {
    let (updater, installs, _feed) = updater_on(newer_feed().await, PATIENT);
    let ended = updater.carry_out(UpdateRequest::Check).await;
    assert_eq!(ended, UpdateStatus::Available { version: newer() });
    assert_eq!(installs.load(Ordering::SeqCst), 0);
    assert!(!updater.drain.pending.load(Ordering::SeqCst));
}

#[tokio::test]
async fn an_install_that_works_ends_in_a_restart_and_takes_no_more_jobs() {
    let (updater, installs, _feed) = updater_on(newer_feed().await, PATIENT);
    let ended = updater.carry_out(UpdateRequest::Install).await;
    assert_eq!(ended, UpdateStatus::Restarting { version: newer() });
    assert_eq!(installs.load(Ordering::SeqCst), 1);
    assert!(updater.drain.pending.load(Ordering::SeqCst));
}

#[tokio::test]
async fn an_install_that_fails_says_why_and_jobs_flow_again() {
    let (mut updater, _, _feed) = updater_on(newer_feed().await, PATIENT);
    updater.install = Arc::new(|_| Err(anyhow::anyhow!("disk full")));
    match updater.carry_out(UpdateRequest::Install).await {
        UpdateStatus::InstallFailed { version, reason } => {
            assert_eq!(version, NEWER);
            assert!(reason.contains("disk full"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
    assert!(!updater.drain.pending.load(Ordering::SeqCst));
    assert!(updater.gate.try_reserve().is_some(), "the slot is free");
    assert!(logged(&updater, "error", "update failed"));
}

/// PCWebber stayed on 0.4.21 all day: every check found a job running and was skipped.  A busy
/// worker still checks; it only waits to install.
#[tokio::test]
async fn a_running_job_never_skips_the_check() {
    let (updater, _, _feed) = updater_on(quiet_feed().await, PATIENT);
    let _job = updater.gate.try_reserve().expect("the slot");
    let ended = updater.carry_out(UpdateRequest::Install).await;
    assert!(matches!(ended, UpdateStatus::UpToDate { .. }), "{ended:?}");
}

/// An install waits for the studio's job and for lent ones, turning new work away meanwhile.
#[tokio::test]
async fn an_install_waits_for_every_running_job() {
    for lent in [false, true] {
        let (updater, installs, _feed) = updater_on(newer_feed().await, PATIENT);
        let job = (!lent).then(|| updater.gate.try_reserve().expect("the slot"));
        updater.drain.lent_jobs.store(lent, Ordering::SeqCst);
        let (desk, drain, counted) = (
            updater.desk.clone(),
            updater.drain.clone(),
            installs.clone(),
        );
        let running = std::thread::spawn(move || {
            let waiting = UpdateStatus::WaitingForJob { version: newer() };
            let started = std::time::Instant::now();
            while desk.status() != waiting {
                assert!(started.elapsed() < PATIENT, "the install never waited");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(
                drain.pending.load(Ordering::SeqCst),
                "new work is turned away"
            );
            assert_eq!(counted.load(Ordering::SeqCst), 0);
            drain.lent_jobs.store(false, Ordering::SeqCst);
            drop(job);
        });
        let ended = updater.carry_out(UpdateRequest::Install).await;
        running.join().unwrap();
        assert_eq!(ended, UpdateStatus::Restarting { version: newer() });
        assert!(logged(&updater, "info", "waits for the running job to end"));
    }
}

#[tokio::test]
async fn a_job_that_outlasts_the_wait_leaves_the_update_for_the_next_check() {
    let (updater, installs, _feed) = updater_on(newer_feed().await, Duration::from_millis(20));
    let _job = updater.gate.try_reserve().expect("the slot");
    let ended = updater.carry_out(UpdateRequest::Install).await;
    assert_eq!(ended, UpdateStatus::Available { version: newer() });
    assert_eq!(installs.load(Ordering::SeqCst), 0);
    assert!(!updater.drain.pending.load(Ordering::SeqCst));
    assert!(logged(&updater, "warn", "gave up waiting"));
}

#[tokio::test]
async fn a_stop_ends_the_wait_for_a_job() {
    let (updater, installs, _feed) = updater_on(newer_feed().await, Duration::from_secs(3600));
    let _job = updater.gate.try_reserve().expect("the slot");
    updater.stop.store(true, Ordering::SeqCst);
    updater.carry_out(UpdateRequest::Install).await;
    assert_eq!(installs.load(Ordering::SeqCst), 0);
}

/// Runs `updater` on `every`; answers how often it restarted, once `done` holds.
async fn run_until(updater: &Updater, every: Option<Duration>, done: impl Fn() -> bool) -> u32 {
    let restarts = Arc::new(AtomicU32::new(0));
    let counted = restarts.clone();
    let schedule = UpdateSchedule {
        every,
        tick: Duration::from_millis(1),
    };
    let running = updater.clone().spawn(schedule, move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    let started = std::time::Instant::now();
    while !done() {
        assert!(started.elapsed() < PATIENT, "nothing happened");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    if !updater.stop.load(Ordering::SeqCst) {
        updater.stop.store(true, Ordering::SeqCst);
    }
    tokio::time::timeout(PATIENT, running)
        .await
        .expect("the updater did not see the stop")
        .unwrap();
    restarts.load(Ordering::SeqCst)
}

#[tokio::test]
async fn the_schedule_installs_a_newer_version_and_restarts_once() {
    let (updater, installs, _feed) = updater_on(newer_feed().await, PATIENT);
    let stop = updater.stop.clone();
    let restarts = run_until(&updater, Some(Duration::from_millis(5)), || {
        stop.load(Ordering::SeqCst)
    })
    .await;
    assert_eq!((installs.load(Ordering::SeqCst), restarts), (1, 1));
}

#[tokio::test]
async fn a_request_is_carried_out_without_waiting_for_the_schedule() {
    let (updater, installs, _feed) = updater_on(newer_feed().await, PATIENT);
    updater.desk.ask(UpdateRequest::Check);
    let desk = updater.desk.clone();
    let restarts = run_until(&updater, None, || {
        desk.status() == UpdateStatus::Available { version: newer() }
    })
    .await;
    assert_eq!((installs.load(Ordering::SeqCst), restarts), (0, 0));

    updater.stop.store(false, Ordering::SeqCst);
    updater.desk.ask(UpdateRequest::Install);
    let stop = updater.stop.clone();
    let restarts = run_until(&updater, None, || stop.load(Ordering::SeqCst)).await;
    assert_eq!((installs.load(Ordering::SeqCst), restarts), (1, 1));
}

#[tokio::test]
async fn an_updater_nobody_asks_and_nothing_schedules_checks_nothing() {
    let (updater, _, feed) = updater_on(quiet_feed().await, PATIENT);
    let stop = Arc::new(AtomicBool::new(false));
    let later = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        later.store(true, Ordering::SeqCst);
    });
    run_until(&updater, None, || stop.load(Ordering::SeqCst)).await;
    assert!(feed.received_requests().await.unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// run() — drive it with a synthetic-only config + immediate shutdown.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn run_returns_when_aborted() {
    // run() spawns the WS session + the updater + a ctrl_c watcher.
    // We point at a wiremock studio API that always 401s the upgrade
    // (no real WS server in test), then abort the top-level future so
    // the test exits.
    let api = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/graphics/api/workers/w-test/connect"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&api)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"api_base_url = "{}"
worker_id = "w-test"
auth_token = "tok-test"
vram_threshold_gb = 16.0
auto_start = true
ws_reconnect_attempts = 1
models_root = "/tmp/studio-worker-test-models"
"#,
            api.uri()
        ),
    )
    .unwrap();

    let path_str = cfg_path.to_string_lossy().to_string();
    let run_handle = tokio::spawn(async move {
        let _ = studio_worker::runtime::run(Some(&path_str)).await;
    });

    // Let the loops spin up briefly then abort the future so the test exits.
    tokio::time::sleep(Duration::from_millis(150)).await;
    run_handle.abort();
    let _ = run_handle.await;
}

/// How often `text` was logged.
fn times_logged(updater: &Updater, text: &str) -> usize {
    let logs = updater.logs.lock();
    logs.iter().filter(|e| e.message.contains(text)).count()
}

/// What may publish a release is not what may build one: a release that carries no signature of this
/// repository's own build changes nothing.
#[tokio::test]
async fn a_release_nobody_signed_is_not_installed() {
    let feed = signed::github(&[Release::unsigned("9999.0.0")]).await;
    let (updater, installs, _feed) = updater_on(feed, PATIENT);
    let _job = updater.gate.try_reserve().expect("the slot");
    let unproven = UpdateStatus::Unproven {
        version: "9999.0.0".into(),
        reason: "it is not signed".into(),
    };
    for request in [
        UpdateRequest::Install,
        UpdateRequest::Check,
        UpdateRequest::Install,
    ] {
        assert_eq!(updater.carry_out(request).await, unproven);
        assert!(
            !updater.drain.pending.load(Ordering::SeqCst),
            "jobs flow on"
        );
    }
    assert_eq!(installs.load(Ordering::SeqCst), 0);
    assert_eq!(
        times_logged(&updater, "9999.0.0 was not installed: it is not signed"),
        1,
        "told once, not every half hour"
    );
    assert!(logged(&updater, "warn", "was not installed"));
}

/// Somebody else's release beside ours never holds a worker back.
#[tokio::test]
async fn the_newest_release_that_is_ours_is_installed() {
    let feed = signed::github(&[Release::unsigned("9999.0.0"), Release::signed(NEWER)]).await;
    let (updater, installs, _feed) = updater_on(feed, PATIENT);
    let ended = updater.carry_out(UpdateRequest::Install).await;
    assert_eq!(ended, UpdateStatus::Restarting { version: newer() });
    assert_eq!(installs.load(Ordering::SeqCst), 1);
    assert!(logged(&updater, "warn", "9999.0.0 was not installed"));
}

/// Nobody can tell yet: the next check asks again, and then it goes on.
#[tokio::test]
async fn a_release_nobody_can_judge_yet_is_tried_again() {
    let feed = signed::github(&[Release::signed(NEWER)]).await;
    let (mut updater, installs, _feed) = updater_on(feed, PATIENT);
    let api = std::mem::replace(&mut updater.prover.api, "http://127.0.0.1:9".into());
    for _ in 0..2 {
        match updater.carry_out(UpdateRequest::Install).await {
            UpdateStatus::Unproven { reason, .. } => {
                assert!(reason.contains("GitHub did not answer"), "{reason}")
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(installs.load(Ordering::SeqCst), 0);
    assert_eq!(times_logged(&updater, "GitHub did not answer"), 1);

    updater.prover.api = api;
    let ended = updater.carry_out(UpdateRequest::Install).await;
    assert_eq!(ended, UpdateStatus::Restarting { version: newer() });
}

#[tokio::test]
async fn a_feed_that_stays_away_is_told_once() {
    let (updater, _, _feed) = updater_on(feed(ResponseTemplate::new(500)).await, PATIENT);
    for _ in 0..3 {
        updater.carry_out(UpdateRequest::Install).await;
    }
    assert_eq!(times_logged(&updater, "check failed"), 1);
}
