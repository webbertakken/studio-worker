//! Lend to Spinner, the whole way: a keeper between a main on loopback and stand-ins for Windows'
//! programs.  Spec: docs/runtime/lend-to-spinner.md.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::json;
use studio_worker::config::{peek, save, shared, Config};
use studio_worker::lending::awake::Awake;
use studio_worker::lending::keeper::{Keeper, Running, TellStudio, Timing};
use studio_worker::lending::main_link::{fetch_image, reach, Computer, Environment};
use studio_worker::lending::mishaps::WindowsLog;
use studio_worker::lending::readings::Readings;
use studio_worker::lending::road::RoadAccess;
use studio_worker::lending::wire::{LendingChange, LendingPhase, LendingStatus, Main};
use studio_worker::lending::Lending;
use studio_worker::presence::{PresenceSlot, UserPresence};
use studio_worker::runtime::{JobOutcome, JobSource, WorkerObservers};
use studio_worker::test_support::fake_main::{Answer, FakeMain, MAIN_NAME};
use studio_worker::test_support::fake_studio::FakeStudio;
use studio_worker::test_support::fake_wsl::FakeWsl;

const TIMING: Timing = Timing {
    tick: Duration::from_millis(5),
    first_wait: Duration::from_millis(10),
    longest_wait: Duration::from_millis(40),
    settled: Duration::from_secs(60),
    stop_grace: Duration::from_secs(20),
    awake_without_main: Duration::from_millis(150),
};

/// A computer with a worker on it, and a main to lend to.
struct Scene {
    windows: FakeWsl,
    spinner: FakeMain,
    dir: tempfile::TempDir,
    daemon: Daemon,
}

/// One life of the daemon, as far as lending goes.
struct Daemon {
    lending: Lending,
    paused: Arc<AtomicBool>,
    update_pending: Arc<AtomicBool>,
    lent_jobs: Arc<AtomicBool>,
    presence: PresenceSlot,
    observers: WorkerObservers,
    /// Whether Windows was asked to stay awake last.
    awake: Arc<AtomicBool>,
    /// What the studio was told, each line with its level.
    told: Arc<Mutex<Vec<(String, String)>>>,
    /// What it was told of the computer itself and of how it does.
    read: Arc<Mutex<Vec<(String, String)>>>,
    stop: Arc<AtomicBool>,
    running: Option<Running>,
}

impl Daemon {
    fn start(config_path: PathBuf, windows: &FakeWsl) -> Self {
        let lending = Lending::new(
            shared(peek(&config_path)),
            config_path.clone(),
            windows.wsl(),
        );
        let (paused, update_pending, lent_jobs, presence, stop) = Default::default();
        let observers = WorkerObservers::default();
        let awake = Arc::new(AtomicBool::default());
        let asked = Arc::clone(&awake);
        let told = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&told);
        let read = Arc::new(Mutex::new(Vec::new()));
        let hears = Arc::clone(&read);
        let tell_reading: TellStudio = Arc::new(move |level, line| {
            hears.lock().push((level.into(), line.into()));
        });
        let keeper = Keeper {
            lending: lending.clone(),
            computer: Computer {
                name: "Guest".into(),
                cores: 16,
                memory_bytes: 64 << 30,
            },
            paused: Arc::clone(&paused),
            update_pending: Arc::clone(&update_pending),
            lent_jobs: Arc::clone(&lent_jobs),
            presence: PresenceSlot::clone(&presence),
            observers: observers.clone(),
            awake: Mutex::new(Awake::asking(move |stay| {
                asked.store(stay, Ordering::SeqCst);
                Ok(())
            })),
            windows_log: WindowsLog::new(windows.tools().wevtutil),
            tell_studio: Arc::new(move |level, line| {
                heard.lock().push((level.into(), line.into()));
            }),
            readings: Readings::new(windows.tools().powershell, tell_reading),
            stop: Arc::clone(&stop),
            log: config_path.with_file_name("lender.log"),
            timing: TIMING,
        };
        Self {
            lending,
            paused,
            update_pending,
            lent_jobs,
            presence,
            observers,
            awake,
            told,
            read,
            stop,
            running: Some(keeper.spawn().unwrap()),
        }
    }

    fn end(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(running) = self.running.take() {
            running.settle();
        }
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        self.daemon.end();
    }
}

impl Scene {
    fn on(windows: FakeWsl) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let daemon = Daemon::start(dir.path().join("config.toml"), &windows);
        Self {
            windows,
            spinner: FakeMain::start(),
            dir,
            daemon,
        }
    }

    fn config(&self) -> Config {
        peek(&self.dir.path().join("config.toml"))
    }

    fn restart_the_daemon(&mut self) {
        self.daemon.end();
        self.daemon = Daemon::start(self.dir.path().join("config.toml"), &self.windows);
    }

    fn change(&self, change: LendingChange) {
        self.daemon.lending.change(&change).unwrap();
    }

    fn turn(&self, on: bool) {
        self.change(LendingChange {
            on: Some(on),
            ..LendingChange::default()
        });
    }

    fn join(&self) {
        self.change(LendingChange {
            on: Some(true),
            code: Some(self.spinner.pasted_code()),
            ..LendingChange::default()
        });
    }

    /// Wait until `holds`, and answer the status in which it did.
    #[track_caller]
    fn until(&self, what: &str, holds: impl Fn(&LendingStatus) -> bool) -> LendingStatus {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let status = self.daemon.lending.status();
            if holds(&status) {
                return status;
            }
            assert!(Instant::now() < deadline, "never {what}; now {status:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[track_caller]
    fn until_phase(&self, phase: LendingPhase) -> LendingStatus {
        self.until(&format!("{phase:?}"), |status| status.phase == phase)
    }

    /// What the lender program was told, once it has been told `lines` lines.
    #[track_caller]
    fn heard(&self, lines: usize) -> Vec<serde_json::Value> {
        self.until(&format!("told {lines} lines"), |_| {
            self.windows.heard().len() >= lines
        });
        self.windows.heard()
    }

    /// What the studio was told in this life of the daemon, once it was told anything.
    #[track_caller]
    fn told(&self) -> Vec<(String, String)> {
        self.until("told the studio", |_| !self.daemon.told.lock().is_empty());
        // The mark is kept after the last line.
        self.until("done telling", |_| {
            let told = self.daemon.told.lock();
            told.iter().all(|(level, _)| level == "info") || self.config().lending.mishaps_look > 0
        });
        self.daemon.told.lock().clone()
    }

    /// The studio was told by a worker that looked for less, up to `at`.
    fn told_by_an_older_worker(&self, at: &str) {
        let mut config = self.config();
        config.lending.mishaps_told = Some(at.parse().unwrap());
        config.lending.mishaps_look = 0;
        save(&config, &self.dir.path().join("config.toml")).unwrap();
    }

    fn times_called(&self, start: &str) -> usize {
        let calls = self.windows.calls();
        calls.iter().filter(|call| call.starts_with(start)).count()
    }

    fn times_started(&self) -> usize {
        self.times_called("wsl -d Spinner-Lender --cd / --exec")
    }

    fn times_imported(&self) -> usize {
        self.times_called("wsl --import Spinner-Lender")
    }
}

#[test]
fn a_computer_without_wsl_goes_all_the_way_with_one_code_one_yes_and_one_restart() {
    let mut scene = Scene::on(FakeWsl::without_wsl());
    scene.turn(true);
    scene.until_phase(LendingPhase::NeedsCode);
    assert!(scene.windows.calls().is_empty(), "nothing before a code");

    scene.join();
    let status = scene.until_phase(LendingPhase::NeedsWsl);
    assert_eq!(status.main.as_deref(), Some(MAIN_NAME));
    assert!(!scene.windows.calls().iter().any(|c| c.contains("install")));

    scene.daemon.lending.install_wsl().unwrap();
    scene.until_phase(LendingPhase::NeedsRestart);
    scene.daemon.end();
    scene.windows.restart();
    scene.restart_the_daemon();

    let status = scene.until_phase(LendingPhase::Ready);
    assert!(status.on && status.environment);
    assert!(scene.windows.has_ours());
    assert_eq!(
        scene.spinner.routes(),
        ["POST /api/swarm/lenders", "GET /api/swarm/lending/image"]
    );
    let main = scene.spinner.credential();
    assert_eq!(
        scene.heard(2),
        [
            json!({ "main": { "address": main.address, "ca": main.ca, "token": main.token } }),
            json!({ "take": true }),
        ]
    );
    assert_eq!(scene.config().lending.main, Some(main));
    assert!(!scene.windows.wsl().image_file().exists());
    // The thread that empties the program's pipe writes its log, a moment behind.
    let log = scene.dir.path().join("lender.log");
    scene.until("kept what the program says", |_| {
        std::fs::read_to_string(&log).unwrap() == "the program says hello\n"
    });
}

/// "Through the studio": the same steps, by a road that the studio cannot read.
#[test]
fn a_computer_in_another_house_joins_fetches_and_leaves_through_the_studio() {
    let windows = FakeWsl::ready();
    let mut scene = Scene::on(windows);
    let studio = FakeStudio::before(&scene.spinner.address());
    let code = |scene: &Scene| LendingChange {
        on: Some(true),
        code: Some(scene.spinner.pasted_code_through(&studio.address)),
        ..LendingChange::default()
    };

    // The studio does not know this computer yet, and then may not let it lend.
    scene.change(code(&scene));
    let detail = |what: &'static str| {
        move |status: &LendingStatus| status.detail.as_deref().is_some_and(|d| d.contains(what))
    };
    scene.until(
        "not in yet",
        detail("the studio has not let this computer in"),
    );
    studio.refuses(Some((403, "not-allowed")));
    scene.daemon.end();
    let mut config = scene.config();
    config.api_base_url = format!("{}/", studio.address);
    config.worker_id = Some("w-1".into());
    config.auth_token = Some("the worker's token".into());
    save(&config, &scene.dir.path().join("config.toml")).unwrap();
    scene.restart_the_daemon();
    scene.change(code(&scene));
    scene.until("not allowed", detail("has not let this computer lend yet"));

    studio.refuses(None);
    let status = scene.until_phase(LendingPhase::Ready);
    assert_eq!(status.main.as_deref(), Some(MAIN_NAME));
    assert!(status.through_studio);
    assert_eq!(
        scene.spinner.routes(),
        ["POST /api/swarm/lenders", "GET /api/swarm/lending/image"]
    );
    let main = scene.spinner.credential();
    let told = &scene.heard(2)[0]["main"];
    let pass = told["road"]["pass"].as_str().unwrap().to_string();
    assert_eq!(told["token"], json!(main.token));
    assert_eq!(
        told["road"],
        json!({ "studio": studio.address, "worker": "w-1", "pass": pass })
    );
    let asked = studio.asked();
    let bearer = format!("Bearer {pass}");
    assert!(asked
        .iter()
        .all(|(path, by)| path == "/graphics/api/workers/w-1/lending/lend" && *by == bearer));

    // It goes on by that way after a new start of the daemon, and leaves by it.
    scene.restart_the_daemon();
    scene.until_phase(LendingPhase::Ready);
    scene.turn(false);
    scene.until("left", |status| status.main.is_none());
    assert_eq!(
        scene.spinner.routes().last().map(String::as_str),
        Some("POST /api/swarm/lending/leave")
    );
    for secret in [main.token.as_str(), "the worker's token", "/api/swarm"] {
        assert!(!studio.has_seen(secret), "{secret}");
    }
}

/// An image is far more than what may be on its way at once.
#[test]
fn many_megabytes_come_through_the_studio_whole() {
    let spinner = FakeMain::start();
    let image: Vec<u8> = (0..9_000_000_u32).map(|n| (n % 253) as u8).collect();
    spinner.serves_the_image(&image);
    let studio = FakeStudio::before(&spinner.address());
    let main = Main {
        through_studio: true,
        ..spinner.credential()
    };
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join("image.tar");
    let road = RoadAccess {
        studio: studio.address.clone(),
        worker: "w".into(),
        pass: "p".into(),
    };
    reach(&main, Some(road), |main| {
        fetch_image(main, &Environment::None, &to, &mut |_| {}, &|| false)
    })
    .unwrap();
    assert!(std::fs::read(&to).unwrap() == image);
}

#[test]
fn a_daemon_that_starts_again_goes_on_without_fetching_anything() {
    let mut scene = Scene::on(FakeWsl::ready());
    scene.join();
    scene.until_phase(LendingPhase::Ready);
    scene.heard(2);

    scene.restart_the_daemon();
    scene.until_phase(LendingPhase::Ready);
    assert_eq!(scene.times_started(), 2);
    assert_eq!(scene.times_imported(), 1);
    assert_eq!(scene.heard(3)[2], json!({ "stop": true }));
}

/// The tools jobs find there come with the image, and nobody else renews it.
#[test]
fn an_environment_of_an_older_image_is_made_anew_between_two_programs() {
    let mut scene = Scene::on(FakeWsl::ready());
    scene.join();
    scene.until_phase(LendingPhase::Ready);
    assert_eq!(scene.config().lending.image.as_deref(), Some("image-1"));

    // A main that is away, or names nothing, changes nothing.
    let away = Answer::text(502, "nobody home");
    scene.spinner.answer("GET /api/swarm/lending/image", away);
    scene.restart_the_daemon();
    scene.until_phase(LendingPhase::Ready);
    scene.spinner.names_its_image(None);
    scene.restart_the_daemon();
    scene.until_phase(LendingPhase::Ready);
    assert_eq!((scene.times_started(), scene.times_imported()), (3, 1));

    scene.spinner.names_its_image(Some("image-2"));
    scene.restart_the_daemon();
    scene.until_phase(LendingPhase::Ready);
    assert_eq!((scene.times_started(), scene.times_imported()), (4, 2));
    assert_eq!(scene.config().lending.image.as_deref(), Some("image-2"));
    assert_eq!(
        scene.windows.distributions(),
        ["Ubuntu", "Spinner-Lender"],
        "the old one went, and nobody else's"
    );
    assert!(!scene.windows.wsl().image_file().exists());
}

/// One made before images had names is not known to be the newest.
#[test]
fn an_environment_nobody_knows_the_image_of_is_made_anew() {
    let mut scene = Scene::on(FakeWsl::ready());
    scene.spinner.names_its_image(None);
    scene.join();
    scene.until_phase(LendingPhase::Ready);
    assert_eq!(scene.config().lending.image, None);
    scene.spinner.names_its_image(Some("image-1"));
    scene.restart_the_daemon();
    scene.until_phase(LendingPhase::Ready);
    assert_eq!(scene.times_imported(), 2);
}

#[test]
fn it_takes_no_jobs_while_paused_or_while_somebody_is_there() {
    let scene = Scene::on(FakeWsl::ready());
    *scene.daemon.presence.lock() = Some(UserPresence::Active);
    scene.join();
    scene.until_phase(LendingPhase::Ready);

    scene.change(LendingChange {
        only_when_idle: Some(true),
        ..LendingChange::default()
    });
    let status = scene.until_phase(LendingPhase::HeldBack);
    assert_eq!(status.detail.as_deref(), Some("this computer is in use"));

    *scene.daemon.presence.lock() = None;
    let unknown = "it cannot be told whether this computer is in use";
    scene.until("told so", |status| {
        status.detail.as_deref() == Some(unknown)
    });

    *scene.daemon.presence.lock() = Some(UserPresence::Idle);
    scene.until_phase(LendingPhase::Ready);

    scene.daemon.paused.store(true, Ordering::SeqCst);
    let status = scene.until_phase(LendingPhase::HeldBack);
    assert_eq!(status.detail.as_deref(), Some("this worker is paused"));
    let takes: Vec<_> = scene
        .heard(5)
        .into_iter()
        .filter_map(|line| line["take"].as_bool())
        .collect();
    assert_eq!(takes, [true, false, true, false]);
}

#[test]
fn it_stays_awake_while_it_lends_and_not_while_paused_or_off() {
    let scene = Scene::on(FakeWsl::ready());
    let awake = || scene.daemon.awake.load(Ordering::SeqCst);
    scene.turn(true);
    scene.until_phase(LendingPhase::NeedsCode);
    assert!(!awake(), "it waits for somebody");
    scene.join();
    scene.until_phase(LendingPhase::Ready);
    scene.until("awake", |_| awake());

    scene.daemon.paused.store(true, Ordering::SeqCst);
    scene.until("free to sleep", |_| !awake());
    scene.daemon.paused.store(false, Ordering::SeqCst);
    scene.until("awake again", |_| awake());

    scene.turn(false);
    scene.until_phase(LendingPhase::Off);
    scene.until("free to sleep", |_| !awake());
}

fn hours_ago(hours: i64) -> String {
    let at = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(hours);
    format!("{at:.0}")
}

fn hang_at(at: &str) -> [(String, String); 2] {
    let line = format!("Microsoft-Windows-Kernel-Power 41 at {at}: BugcheckCode 0");
    let words = format!(
        "Before it started at {at}, Windows wrote last: Microsoft-Windows-Kernel-Power 42 at {at}"
    );
    [("warn".into(), line), ("info".into(), words)]
}

#[test]
fn the_studio_is_told_of_a_driver_that_hung_and_of_the_screens_before_a_hang() {
    let scene = Scene::on(FakeWsl::ready());
    let (screens_off, hung) = (hours_ago(3), hours_ago(1));
    scene.windows.a_driver_hung(&screens_off);
    scene.windows.hung_before(&hung);
    scene.join();
    let [hang, (level, words)] = hang_at(&hung);
    let report = format!("Windows Error Reporting 1001 at {screens_off}: code 0x141");
    let words = format!("{words}. Its screens changed last: at {screens_off} (Reason 12)");
    assert_eq!(
        scene.told(),
        [("warn".into(), report), hang, (level, words)]
    );
}

#[test]
fn the_studio_is_told_once_of_each_time_this_computer_hung() {
    let mut scene = Scene::on(FakeWsl::ready());
    let (long_ago, first, second) = (hours_ago(24 * 31), hours_ago(3), hours_ago(1));
    scene.windows.hung_before(&long_ago);
    scene.windows.hung_before(&first);
    scene.join();
    assert_eq!(scene.told(), hang_at(&first));

    scene.restart_the_daemon();
    let nothing = format!("Windows wrote down no hang and no hardware error since {first}");
    scene.until("told the studio", |_| {
        *scene.daemon.told.lock() == [("info".to_string(), nothing.clone())]
    });

    scene.windows.hung_before(&second);
    scene.restart_the_daemon();
    scene.until("told the studio", |_| {
        *scene.daemon.told.lock() == hang_at(&second)
    });
}

#[test]
fn the_studio_is_told_once_of_a_hardware_error_that_windows_reports_again_and_again() {
    let mut scene = Scene::on(FakeWsl::ready());
    let (first, again, new) = (hours_ago(5), hours_ago(3), hours_ago(2));
    let line = |at: &str, dumped: &str| {
        let codes = format!("code 0x124, dumped at {dumped} by its own clock");
        let line = format!("Windows Error Reporting 1001 at {at}: {codes}");
        [("warn".to_string(), line)]
    };
    let windows = &scene.windows;
    windows.a_hardware_error_is_reported(&first, "20251110-0018");
    scene.join();
    assert_eq!(scene.told(), line(&first, "2025-11-10 00:18"));

    let windows = &scene.windows;
    windows.a_hardware_error_is_reported(&again, "20251110-0018");
    scene.restart_the_daemon();
    let nothing = format!("Windows wrote down no hang and no hardware error since {first}");
    assert_eq!(scene.told(), [("info".to_string(), nothing)]);

    let windows = &scene.windows;
    windows.a_hardware_error_is_reported(&new, "20270102-0410");
    scene.restart_the_daemon();
    assert_eq!(scene.told(), line(&new, "2027-01-02 04:10"));
}

#[test]
fn the_studio_is_told_at_each_start_how_the_processor_may_rest() {
    let mut scene = Scene::on(FakeWsl::ready());
    let start = hours_ago(3);
    scene.windows.processor_may_rest(&start, 3);
    scene.join();
    let processor = (
        "info".to_string(),
        format!("Microsoft-Windows-Kernel-Processor-Power 55 at {start}: IdleStateCount 3"),
    );
    scene.until("told the studio", |_| {
        scene.daemon.told.lock().first() == Some(&processor)
    });

    scene.restart_the_daemon();
    scene.until("told the studio again", |_| {
        scene.daemon.told.lock().first() == Some(&processor)
    });
}

#[test]
fn a_worker_that_looks_for_more_tells_of_the_hangs_before_it_again() {
    let mut scene = Scene::on(FakeWsl::ready());
    let hang = hours_ago(3);
    scene.windows.hung_before(&hang);
    scene.join();
    assert_eq!(scene.told(), hang_at(&hang));

    scene.daemon.end();
    scene.told_by_an_older_worker(&hang);
    scene.restart_the_daemon();
    assert_eq!(scene.told(), hang_at(&hang));
}

#[test]
fn a_log_that_begins_after_the_hang_tells_of_the_hang_alone() {
    let scene = Scene::on(FakeWsl::ready());
    let hang = hours_ago(3);
    scene.windows.hung_before(&hang);
    scene.windows.touch("last-words");
    scene.join();
    let nothing = format!("Nothing is known of before {hang}: the log begins there");
    assert_eq!(
        scene.told(),
        [hang_at(&hang)[0].clone(), ("warn".into(), nothing)]
    );
}

#[test]
fn windows_log_is_nobodys_business_unless_this_computer_lends() {
    let scene = Scene::on(FakeWsl::ready());
    scene.windows.hung_before(&hours_ago(1));
    scene.turn(true);
    scene.until_phase(LendingPhase::NeedsCode);
    assert_eq!(scene.times_called("wevtutil"), 0);
    assert!(scene.daemon.told.lock().is_empty());
}

#[test]
fn a_log_nobody_may_read_is_told_too_and_keeps_nothing_from_lending() {
    let scene = Scene::on(FakeWsl::ready());
    scene.windows.refuse_the_log();
    scene.join();
    scene.until_phase(LendingPhase::Ready);
    let line = "Windows' log could not be read: Access is denied.".to_string();
    scene.until("told the studio", |_| {
        *scene.daemon.told.lock() == [("warn".to_string(), line.clone())]
    });
    assert_eq!(scene.config().lending.mishaps_told, None);
}

#[test]
fn it_may_sleep_once_the_main_has_been_away_for_long() {
    let scene = Scene::on(FakeWsl::ready());
    let awake = || scene.daemon.awake.load(Ordering::SeqCst);
    scene.windows.lender_program(
        r#"#!/bin/sh
echo '{"state":"connecting","jobs":0}'
while read -r line; do
  case "$line" in *'"stop"'*) exit 0 ;; esac
done
"#,
    );
    let began = Instant::now();
    scene.join();
    scene.until("awake", |_| awake());
    scene.until("free to sleep", |_| !awake());
    assert!(began.elapsed() >= TIMING.awake_without_main);
    assert_eq!(
        scene.daemon.lending.status().phase,
        LendingPhase::Connecting
    );
}

/// An update ends the daemon and the program with it, so it waits until nothing is lost by that.
#[test]
fn a_job_that_runs_is_finished_before_an_update_and_none_starts() {
    let scene = Scene::on(FakeWsl::ready());
    scene.windows.lender_program(
        r#"#!/bin/sh
echo '{"state":"running","jobs":1}'
while read -r line; do
  printf '%s\n' "$line" >> "$1/heard"
  case "$line" in
    *'"stop"'*) exit 0 ;;
    *'"take":false'*) while [ ! -e "$1/job-done" ]; do sleep 0.01; done
      echo '{"state":"ready","jobs":0}' ;;
  esac
done
"#,
    );
    let lent = || scene.daemon.lent_jobs.load(Ordering::SeqCst);
    assert!(!lent());
    scene.join();
    scene.until_phase(LendingPhase::Running);
    assert!(lent());

    scene.daemon.update_pending.store(true, Ordering::SeqCst);
    let status = scene.until("held back", |status| status.detail.is_some());
    assert_eq!(status.phase, LendingPhase::Running);
    assert_eq!(status.detail.as_deref(), Some("an update waits"));
    assert!(lent());

    scene.windows.touch("job-done");
    scene.until_phase(LendingPhase::HeldBack);
    scene.until("at rest", |_| !lent());

    // It came to nothing: jobs may come again.
    scene.daemon.update_pending.store(false, Ordering::SeqCst);
    scene.until("lending again", |_| lent());
    scene.turn(false);
    scene.until_phase(LendingPhase::Off);
    assert!(!lent());
}

/// Whoever sits at this computer sees what it runs, as with every other job.
#[test]
fn a_lent_job_is_listed_from_its_start_to_its_end() {
    let scene = Scene::on(FakeWsl::ready());
    scene.windows.lender_program(
        r#"#!/bin/sh
job() { printf '{"job":"%s","name":"vitest","repository":"repo"}' "$1"; }
echo "{\"state\":\"running\",\"jobs\":1,\"started\":$(job one)}"
while [ ! -e "$1/job-done" ]; do sleep 0.01; done
echo '{"state":"ready","jobs":0,"ended":{"job":"one","exitCode":0}}'
echo "{\"state\":\"running\",\"jobs\":1,\"started\":$(job two)}"
while read -r line; do
  case "$line" in *'"stop"'*) exit 0 ;; esac
done
"#,
    );
    let running = || -> Vec<String> {
        let active = scene.daemon.observers.active_jobs.lock();
        active.iter().map(|job| job.job_id.clone()).collect()
    };
    scene.join();
    scene.until("listed", |_| running() == ["one"]);
    scene.windows.touch("job-done");
    scene.until("the next one", |_| running() == ["two"]);
    scene.turn(false);
    scene.until_phase(LendingPhase::Off);

    assert!(running().is_empty());
    let finished = Vec::from(scene.daemon.observers.local_jobs.lock().clone());
    assert!(finished.iter().all(|job| job.source == JobSource::Spinner));
    let [two, one] = &finished[..] else {
        panic!("two jobs: {finished:?}")
    };
    assert_eq!(one.outcome, JobOutcome::Completed);
    let JobOutcome::Failed { reason } = &two.outcome else {
        panic!("its program was stopped: {two:?}")
    };
    assert!(reason.contains("before the job had ended"), "{reason}");
    for (_, line) in scene.daemon.told.lock().iter() {
        assert!(
            !line.contains("vitest"),
            "the studio was told of it: {line}"
        );
    }
}

#[test]
fn the_studio_hears_what_the_computer_is_and_how_it_does_under_a_job() {
    let mut scene = Scene::on(FakeWsl::ready());
    let build = ("info".to_string(), "board Of Shell Scripts".to_string());
    let reading = ("info".to_string(), "processor 97% at 4700 MHz".to_string());
    scene.join();
    scene.until_phase(LendingPhase::Ready);
    scene.until("told what it is", |_| !scene.daemon.read.lock().is_empty());
    assert_eq!(*scene.daemon.read.lock(), [build], "no job runs");

    scene.daemon.end();
    scene.windows.lender_program(
        "#!/bin/sh\necho '{\"state\":\"running\",\"jobs\":1}'\nwhile read -r line; do \
         case \"$line\" in *'\"stop\"'*) exit 0 ;; esac; done\n",
    );
    scene.restart_the_daemon();
    // One series after another, for as long as the job runs.
    scene.until("read twice", |_| {
        let read = scene.daemon.read.lock();
        read.iter().filter(|line| **line == reading).count() > 1
    });
}

#[test]
fn turned_off_it_stops_leaves_and_offers_the_room_back() {
    let scene = Scene::on(FakeWsl::ready());
    scene.join();
    scene.until_phase(LendingPhase::Ready);

    scene.turn(false);
    let status = scene.until_phase(LendingPhase::Off);
    assert_eq!((status.main, status.detail), (None, None));
    assert!(status.environment, "its room is the person's to free");
    assert_eq!(scene.windows.heard().last(), Some(&json!({ "stop": true })));
    let calls = scene.spinner.calls();
    let left = calls.last().unwrap();
    assert_eq!(left.route, "POST /api/swarm/lending/leave");
    assert_eq!(left.token, Some(scene.spinner.credential().token));
    assert_eq!(scene.config().lending.main, None);

    scene.daemon.lending.remove_environment().unwrap();
    scene.until("removed", |status| !status.environment);
    assert_eq!(scene.windows.distributions(), ["Ubuntu"]);
}

#[test]
fn a_main_that_cannot_be_told_is_named() {
    let scene = Scene::on(FakeWsl::ready());
    scene.join();
    scene.until_phase(LendingPhase::Ready);
    scene.spinner.answer(
        "POST /api/swarm/lending/leave",
        Answer::text(502, "nobody home"),
    );
    scene.turn(false);
    let status = scene.until_phase(LendingPhase::Off);
    let detail = status.detail.unwrap();
    assert!(detail.contains("forget this computer there"), "{detail}");
    assert_eq!(status.main, None);
}

#[test]
fn a_code_the_main_does_not_take_is_answered_in_its_words() {
    let scene = Scene::on(FakeWsl::ready());
    scene.spinner.answer(
        "POST /api/swarm/lenders",
        Answer::json(401, r#"{"error":"The join code has expired"}"#),
    );
    scene.join();
    let status = scene.until("told", |status| {
        status.phase == LendingPhase::NeedsCode && status.detail.is_some()
    });
    assert_eq!(status.detail.as_deref(), Some("The join code has expired"));
}

#[test]
fn a_main_that_is_away_is_tried_again_with_the_same_code() {
    let scene = Scene::on(FakeWsl::ready());
    let good = scene.spinner.credential();
    scene
        .spinner
        .answer("POST /api/swarm/lenders", Answer::text(502, "nobody home"));
    scene.join();
    let status = scene.until_phase(LendingPhase::TryingAgain);
    assert!(status.detail.unwrap().contains("502"));
    let admitted = json!({
        "token": good.token, "ca": good.ca,
        "main": { "address": good.address, "name": good.name },
    });
    scene.spinner.answer(
        "POST /api/swarm/lenders",
        Answer::json(200, &admitted.to_string()),
    );
    scene.until_phase(LendingPhase::Ready);
}

#[test]
fn a_program_replaced_by_a_newer_one_starts_at_once_but_not_for_ever() {
    let scene = Scene::on(FakeWsl::ready());
    scene.windows.lender_program("#!/bin/sh\nexit 75\n");
    scene.join();
    let status = scene.until_phase(LendingPhase::TryingAgain);
    assert_eq!(
        status.detail.as_deref(),
        Some("the lender program ended with 75.")
    );
    assert!(scene.times_started() >= 2);
}

#[test]
fn a_program_that_breaks_says_why_and_starts_again() {
    let scene = Scene::on(FakeWsl::ready());
    scene
        .windows
        .lender_program("#!/bin/sh\necho 'no room left' >&2\nexit 1\n");
    scene.join();
    let status = scene.until_phase(LendingPhase::TryingAgain);
    assert_eq!(
        status.detail.as_deref(),
        Some("the lender program ended with 1. no room left")
    );
    scene
        .windows
        .lender_program(studio_worker::test_support::fake_wsl::GOOD_PROGRAM);
    scene.until_phase(LendingPhase::Ready);
}

#[test]
fn a_program_that_was_refused_turns_lending_off_and_says_why() {
    let scene = Scene::on(FakeWsl::ready());
    scene.windows.lender_program(
        "#!/bin/sh\necho '{\"state\":\"refused\",\"jobs\":0,\"detail\":\"the main does not know \
         this computer any more\"}'\n",
    );
    scene.join();
    let status = scene.until("off", |status| {
        !status.on && status.phase == LendingPhase::Off
    });
    assert_eq!(
        status.detail.as_deref(),
        Some("the main does not know this computer any more")
    );
    assert_eq!(scene.times_started(), 1);
    assert!(!scene.config().lending.on);
}

#[test]
fn what_windows_refuses_is_told_and_can_be_asked_again() {
    let scene = Scene::on(FakeWsl::without_wsl());
    scene.windows.say_no_to_the_administrator();
    scene.join();
    scene.until_phase(LendingPhase::NeedsWsl);
    scene.daemon.lending.install_wsl().unwrap();
    let status = scene.until("told", |status| {
        status.phase == LendingPhase::NeedsWsl && status.detail.is_some()
    });
    assert_eq!(
        status.detail.as_deref(),
        Some("The operation was canceled by the user.")
    );
}

#[test]
fn an_import_that_fails_leaves_no_image_behind() {
    let scene = Scene::on(FakeWsl::ready());
    scene.windows.fail_the_import();
    scene.join();
    let status = scene.until_phase(LendingPhase::TryingAgain);
    assert!(status
        .detail
        .unwrap()
        .contains("HCS_E_HYPERV_NOT_INSTALLED"));
    scene.turn(false);
    scene.until_phase(LendingPhase::Off);
    assert!(!scene.windows.wsl().image_file().exists());
}

#[test]
fn no_token_and_no_code_reaches_the_log_or_the_status() {
    let logs = studio_worker::test_support::capture(|| {
        let scene = Scene::on(FakeWsl::ready());
        scene.join();
        let status = scene.until_phase(LendingPhase::Ready);
        let shown = serde_json::to_string(&status).unwrap();
        let main = scene.spinner.credential();
        assert!(!shown.contains(&main.token) && !shown.contains("BEGIN"));
    });
    assert!(logs.contains("the person changed lending"), "{logs}");
    assert!(!logs.contains("spinner-lend-"), "{logs}");
}
