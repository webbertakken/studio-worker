//! The warm judge: a runner that keeps its model loaded between hearings
//! (`docs/engines/judges.md`, "The warm judge").
//!
//! Loading a judge takes longer than hearing a few takes, so a model that sets `keepWarmSeconds`
//! runs in `runner.py --serve`: it reads the path of a request from each line of its stdin and
//! answers with the events every run has.  At most one runs; admission, pause and shutdown see it
//! through [`crate::engine::warm`].

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::error::TorchError;
use super::provision::{Environment, Provisioner};
use super::runner::{self, FailureClass, Report, RunRequest, Story};
use crate::process::stream::{self, Ended, Pipe, Tail};

const TRACE_TARGET: &str = "studio_worker::engine::torch::warm";
/// How often a closing worker looks again for the runner of a hearing it waits for.
const CLOSE_CHECK: Duration = Duration::from_millis(50);
/// How often an idle runner is held against its time.
const IDLE_CHECK: Duration = Duration::from_secs(5);

/// What a warm runner is kept for: a job with another key replaces it.
#[derive(Debug, Clone, PartialEq)]
struct WarmKey {
    model: String,
    pipeline: String,
    budget_gib: f32,
    python: PathBuf,
}

/// What a runner is started from.
pub struct Launch<'a> {
    pub model: &'a str,
    pub provisioner: &'a Provisioner,
    pub environment: &'a Environment,
}

/// A runner that serves.
struct Serving {
    /// Shared with [`WarmRunner::close`], which ends it while a hearing holds the rest.
    child: Arc<Mutex<Child>>,
    requests: ChildStdin,
    lines: Receiver<(Pipe, String)>,
    tail: Tail,
}

impl Serving {
    fn start(mut command: Command) -> std::io::Result<Self> {
        command.arg("--serve").stdin(Stdio::piped());
        let (mut child, lines) = stream::spawn(command)?;
        let requests = child.stdin.take().expect("its stdin is piped");
        Ok(Self {
            child: Arc::new(Mutex::new(child)),
            requests,
            lines,
            tail: Tail::default(),
        })
    }

    /// Run one request: until the runner says how it went, ends, or `timeout` passes.
    fn run(&mut self, request: &RunRequest, timeout: Duration) -> Result<Report, TorchError> {
        let path = runner::write_request(request)?;
        if let Err(error) = writeln!(self.requests, "{}", path.display()) {
            // The runner is gone: what it said last and how it ended, read below, say why.
            tracing::warn!(target: TRACE_TARGET, op = "ask", error = %error, "the runner takes no request");
        }
        let started = Instant::now();
        let mut story = Story::default();
        loop {
            match self.lines.recv_timeout(stream::POLL) {
                Ok((pipe, line)) => self.hear(&mut story, request, pipe, &line),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            match (story.done.take(), &story.failure) {
                (Some(report), _) => return Ok(report),
                (None, Some((FailureClass::BadInput, why))) => {
                    return Err(TorchError::BadInput(why.clone()))
                }
                _ => {}
            }
            if started.elapsed() > timeout {
                self.stop();
                return Err(TorchError::Timeout(timeout));
            }
        }
        // Its pipes closed: it has ended, or is about to.
        let left = timeout.saturating_sub(started.elapsed());
        let status = crate::process::ended_within(&mut self.child.lock(), left);
        let Some(status) = status else {
            self.stop();
            return Err(TorchError::Timeout(timeout));
        };
        let ended = Ended::Exited {
            status,
            tail: self.tail.text(),
        };
        runner::outcome(ended, None, story.failure, request.budget_gib, timeout)
    }

    fn hear(&mut self, story: &mut Story, request: &RunRequest, pipe: Pipe, line: &str) {
        self.tail.push(line);
        story.hear(&request.pipeline, pipe, line);
    }

    fn stop(&mut self) {
        crate::process::kill(&mut self.child.lock());
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Running {
    key: WarmKey,
    serving: Serving,
    started: Instant,
    last_used: Instant,
    keep: Duration,
}

/// The worker's warm runner, at most one.
#[derive(Default)]
pub struct WarmRunner {
    running: Mutex<Option<Running>>,
    /// The model of `running`, which a hearing locks until it ends: admission asks this instead.
    model: Mutex<Option<String>>,
    /// The process of `running`, for the same reason.
    child: Mutex<Option<Arc<Mutex<Child>>>>,
    /// The worker is closing: no runner is started any more.
    is_closing: Arc<AtomicBool>,
}

impl WarmRunner {
    /// Run `request` on the warm runner, started first when none is warm for it, and keep it for
    /// `keep`.  A runner that was warm and turns out broken is replaced once.
    pub fn run(
        &self,
        launch: Launch<'_>,
        request: &RunRequest,
        timeout: Duration,
        keep: Duration,
    ) -> Result<Report, TorchError> {
        let key = WarmKey {
            model: launch.model.to_string(),
            pipeline: request.pipeline.clone(),
            budget_gib: request.budget_gib,
            python: launch.environment.python.clone(),
        };
        let mut running = self.running.lock();
        if running.as_ref().is_some_and(|warm| warm.key != key) {
            self.stop(&mut running, "replaced");
        }
        let was_warm = running.is_some();
        let first = self.ask(&mut running, &key, &launch, request, timeout, keep);
        match first {
            Err(error @ TorchError::Runner { .. }) if was_warm => {
                tracing::warn!(
                    target: TRACE_TARGET,
                    op = "restart",
                    model = %key.model,
                    error = %error,
                    "the warm runner broke; starting another"
                );
                self.ask(&mut running, &key, &launch, request, timeout, keep)
            }
            ended => ended,
        }
    }

    fn ask(
        &self,
        running: &mut Option<Running>,
        key: &WarmKey,
        launch: &Launch<'_>,
        request: &RunRequest,
        timeout: Duration,
        keep: Duration,
    ) -> Result<Report, TorchError> {
        if self.is_closing.load(Ordering::SeqCst) {
            return Err(runner::not_started(std::io::Error::other(
                "the worker is closing",
            )));
        }
        if running.is_none() {
            let command = runner::command(launch.provisioner, launch.environment)?;
            let serving = Serving::start(command).map_err(runner::not_started)?;
            tracing::info!(
                target: TRACE_TARGET,
                op = "start",
                model = %key.model,
                pipeline = %key.pipeline,
                pid = serving.child.lock().id(),
                "warm runner started"
            );
            *self.model.lock() = Some(key.model.clone());
            *self.child.lock() = Some(Arc::clone(&serving.child));
            *running = Some(Running {
                key: key.clone(),
                serving,
                started: Instant::now(),
                last_used: Instant::now(),
                keep,
            });
        }
        let warm = running.as_mut().expect("one was just started");
        let ended = warm.serving.run(request, timeout);
        warm.last_used = Instant::now();
        warm.keep = keep;
        // Bad input is the job's fault; after anything else the process cannot be trusted.
        if !matches!(ended, Ok(_) | Err(TorchError::BadInput(_))) {
            self.stop(running, "failed");
        }
        ended
    }

    fn stop(&self, running: &mut Option<Running>, reason: &str) -> bool {
        let Some(warm) = running.take() else {
            return false;
        };
        *self.model.lock() = None;
        *self.child.lock() = None;
        tracing::info!(
            target: TRACE_TARGET,
            op = "evict",
            model = %warm.key.model,
            reason,
            held_s = warm.started.elapsed().as_secs(),
            "warm runner stopped"
        );
        true
    }

    /// Whether `model` is the warm one now; never waits.
    pub fn holds(&self, model: &str) -> bool {
        self.model.lock().as_deref() == Some(model)
    }

    /// Stop it, after the hearing it holds.  Whether one was stopped.
    pub fn evict(&self, reason: &str) -> bool {
        self.stop(&mut self.running.lock(), reason)
    }

    /// Stop it at once, a hearing it holds included, for a worker that closes: a first hearing may
    /// still be downloading for a long time, and what it has is kept for the next.
    pub fn close(&self) -> bool {
        self.is_closing.store(true, Ordering::SeqCst);
        loop {
            if let Some(child) = self.child.lock().as_ref() {
                // Already gone is fine: the hearing then ends by itself.
                let _ = child.lock().kill();
            }
            // A hearing may start its runner just now: it is met the next time round.
            if let Some(mut running) = self.running.try_lock_for(CLOSE_CHECK) {
                return self.stop(&mut running, "shutdown");
            }
        }
    }

    /// Set once the worker closes, for what a hearing does before it has a runner.
    pub fn closing(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.is_closing)
    }

    /// Stop it if it holds no hearing now; never waits.  Whether one was stopped.
    pub fn evict_idle(&self, reason: &str) -> bool {
        self.running
            .try_lock()
            .is_some_and(|mut running| self.stop(&mut running, reason))
    }

    /// Stop it when its time since the last hearing is up.  Whether one was stopped.
    pub fn expire_idle(&self, now: Instant) -> bool {
        self.running.try_lock().is_some_and(|mut running| {
            let is_over = running
                .as_ref()
                .is_some_and(|warm| now.saturating_duration_since(warm.last_used) >= warm.keep);
            is_over && self.stop(&mut running, "expired")
        })
    }
}

static WARM: OnceLock<Arc<WarmRunner>> = OnceLock::new();

/// The worker's warm runner, made on first use with the thread that ends its time.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn warm_runner() -> &'static Arc<WarmRunner> {
    WARM.get_or_init(|| {
        let runner = Arc::new(WarmRunner::default());
        let watched = Arc::downgrade(&runner);
        std::thread::Builder::new()
            .name("warm-judge-expiry".into())
            .spawn(move || loop {
                std::thread::sleep(IDLE_CHECK);
                match watched.upgrade() {
                    Some(runner) => {
                        runner.expire_idle(Instant::now());
                    }
                    None => break,
                }
            })
            .expect("spawning the warm judge expiry thread");
        runner
    })
}

/// The warm runner, only if one was ever asked for: what admission, pause and shutdown consult.
pub fn started() -> Option<&'static Arc<WarmRunner>> {
    WARM.get()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::engine::torch::layout::Layout;
    use crate::engine::torch::platform::ComputeCapability;
    use crate::engine::torch::provision::{CudaSource, UvSource};
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt as _;

    /// A runner in `sh` that answers a request by what its path's directory holds: `say` is what it
    /// prints, `end` the code it exits with; the next runner asked the same finds the job done.
    const FAKE: &str = r#"#!/bin/sh
echo "$$" >> "$(dirname "$0")/starts"
while read -r request; do
  dir=$(dirname "$request")
  cat "$dir/say"
  [ -f "$dir/end" ] && { code=$(cat "$dir/end"); rm "$dir/end"; mv "$dir/then" "$dir/say"; exit "$code"; }
done
exit 0
"#;
    const DONE: &str = r#"{"event":"done","takes":3,"bytes":9,"vramPeakGib":8.5,"seconds":2.0}"#;
    const LONG: Duration = Duration::from_secs(20);

    struct Bench {
        dir: tempfile::TempDir,
        provisioner: Provisioner,
        environment: Environment,
        warm: WarmRunner,
    }

    impl Bench {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let python = dir.path().join("python");
            std::fs::write(&python, FAKE).unwrap();
            std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self {
                provisioner: Provisioner {
                    layout: Layout::new(dir.path().join("models")),
                    capability: Some(ComputeCapability { major: 8, minor: 9 }),
                    uv: UvSource::from_env(),
                    cuda: CudaSource::default(),
                    stop: Arc::default(),
                },
                environment: Environment {
                    python,
                    dir: dir.path().to_path_buf(),
                    cuda_home: dir.path().join("cuda"),
                    sources: Vec::new(),
                },
                dir,
                warm: WarmRunner::default(),
            }
        }

        fn run(&self, model: &str, say: &str, end: Option<i32>) -> Result<Report, TorchError> {
            self.run_for(model, say, end, LONG)
        }

        fn run_for(
            &self,
            model: &str,
            say: &str,
            end: Option<i32>,
            timeout: Duration,
        ) -> Result<Report, TorchError> {
            let work = tempfile::tempdir_in(self.dir.path()).unwrap();
            std::fs::write(work.path().join("say"), format!("{say}\n")).unwrap();
            if let Some(code) = end {
                std::fs::write(work.path().join("end"), code.to_string()).unwrap();
                std::fs::write(work.path().join("then"), format!("{DONE}\n")).unwrap();
            }
            let request = RunRequest {
                work_dir: work.path().to_path_buf(),
                ..request()
            };
            let launch = Launch {
                model,
                provisioner: &self.provisioner,
                environment: &self.environment,
            };
            self.warm.run(launch, &request, timeout, LONG)
        }

        fn starts(&self) -> usize {
            std::fs::read_to_string(self.dir.path().join("starts"))
                .unwrap_or_default()
                .lines()
                .count()
        }
    }

    fn request() -> RunRequest {
        RunRequest {
            pipeline: "counting_judge".into(),
            image: None,
            mesh: None,
            cutout: None,
            shape_only: false,
            prompt: None,
            hearing: None,
            width: None,
            height: None,
            output: PathBuf::new(),
            work_dir: PathBuf::new(),
            seed: 0,
            steps: 0,
            guidance: 0.0,
            resolution: None,
            latents: None,
            low_vram: false,
            decimation_target: 0,
            texture_size: 0,
            temperature: None,
            budget_gib: 13.0,
            sources: BTreeMap::new(),
            pipelines_dir: PathBuf::new(),
        }
    }

    #[test]
    fn one_runner_serves_hearing_after_hearing() {
        let bench = Bench::new();
        assert_eq!(bench.run("judge", DONE, None).unwrap().takes, Some(3));
        assert!(bench.warm.holds("judge"));
        bench.run("judge", DONE, None).unwrap();
        assert_eq!(bench.starts(), 1);
    }

    #[test]
    fn another_model_replaces_it() {
        let bench = Bench::new();
        bench.run("judge", DONE, None).unwrap();
        bench.run("another", DONE, None).unwrap();
        assert_eq!(bench.starts(), 2);
        assert!(bench.warm.holds("another") && !bench.warm.holds("judge"));
    }

    #[test]
    fn bad_input_fails_the_job_and_keeps_the_runner() {
        let bench = Bench::new();
        let say = r#"{"event":"failed","class":"bad_input","message":"no take"}"#;
        let error = bench.run("judge", say, None).unwrap_err();
        assert!(matches!(&error, TorchError::BadInput(why) if why == "no take"));
        bench.run("judge", DONE, None).unwrap();
        assert_eq!(bench.starts(), 1);
    }

    #[test]
    fn a_runner_that_fails_is_let_go() {
        let bench = Bench::new();
        let say = r#"{"event":"failed","class":"device_busy","message":"others hold it"}"#;
        let error = bench.run("judge", say, Some(4)).unwrap_err();
        assert!(matches!(error, TorchError::DeviceBusy { .. }), "{error}");
        assert!(!bench.warm.holds("judge"));
        assert_eq!(bench.starts(), 1, "a fresh one is not tried again");
    }

    #[test]
    fn a_warm_runner_that_broke_is_replaced_once() {
        let bench = Bench::new();
        bench.run("judge", DONE, None).unwrap();
        assert_eq!(
            bench.run("judge", "a crash", Some(1)).unwrap().takes,
            Some(3)
        );
        assert_eq!(bench.starts(), 2);
    }

    #[test]
    fn a_hearing_past_its_time_is_stopped() {
        let bench = Bench::new();
        let error = bench
            .run_for("judge", "still busy", None, Duration::from_millis(300))
            .unwrap_err();
        assert!(matches!(error, TorchError::Timeout(_)), "{error}");
        assert!(!bench.warm.holds("judge"));
    }

    #[test]
    fn its_time_ends_after_the_last_hearing() {
        let bench = Bench::new();
        bench.run("judge", DONE, None).unwrap();
        assert!(!bench.warm.expire_idle(Instant::now()));
        assert!(bench.warm.expire_idle(Instant::now() + LONG));
        assert!(!bench.warm.holds("judge"));
    }

    #[test]
    fn a_worker_that_closes_ends_a_hearing_at_once_and_starts_no_other() {
        let bench = Bench::new();
        bench.run("judge", DONE, None).unwrap();
        let started = Instant::now();
        std::thread::scope(|scope| {
            let hearing = scope.spawn(|| bench.run("judge", "downloading", None));
            while bench.warm.running.try_lock().is_some() {
                std::thread::yield_now();
            }
            assert!(!bench.warm.evict_idle("admission"), "a hearing holds it");
            bench.warm.close();
            let error = hearing.join().unwrap().unwrap_err();
            assert!(matches!(error, TorchError::Runner { .. }), "{error}");
        });
        assert!(started.elapsed() < LONG / 4);
        assert_eq!(bench.starts(), 1);
        assert!(!bench.warm.holds("judge"));
        assert!(bench.run("judge", DONE, None).is_err());
        assert_eq!(bench.starts(), 1, "nothing starts once it closes");
    }

    #[test]
    fn it_can_be_evicted() {
        let bench = Bench::new();
        assert!(!bench.warm.evict("paused") && !bench.warm.evict_idle("admission"));
        bench.run("judge", DONE, None).unwrap();
        assert!(bench.warm.evict_idle("admission"));
        bench.run("judge", DONE, None).unwrap();
        assert!(bench.warm.evict("paused"));
        assert_eq!(bench.starts(), 2);
    }
}
