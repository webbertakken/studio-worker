//! The warm music service: an `acemusic serve` child that keeps ACE Music's models loaded between
//! songs, so the next song skips the minutes a cold start takes.
//!
//! Rules: docs/engines/acemusic.md#the-warm-service and docs/runtime/model-lifecycle.md#warm-models.
//! [`WarmMusicService`] holds at most one service.  It reaches the process and the HTTP API through
//! two seams, [`ServiceLauncher`] and [`ServiceClient`], so the state machine is tested with fakes;
//! the real client ([`HttpClient`]) is tested against `wiremock`, the real launcher needs the
//! program and is excluded from coverage.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use serde_json::Value;
use tracing::{debug, info, warn};

use super::api::Progress;
use super::model_logs::ModelLogs;
use super::TRACE_TARGET;
use crate::music::Refusal;

/// How long a cold service may take to say `ready`: the first start compiles vLLM's graphs
/// (213 s measured on an RTX 4090), a later one takes under a minute.  Safe range 5..=30 min.
pub const START_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How long one song may take once asked: ten minutes of music took 26 s for one, so this only
/// ends a song that stopped moving.  Safe range 5..=40 min.
pub const SONG_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long a service asked to shut down may take to end before it is killed.  Safe range 5..=60 s.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(45);
/// How long the service's killed processes may take to be gone: the kernel frees their device
/// memory first.  Safe range 2..=30 s.
#[cfg(target_os = "linux")]
const TREE_PATIENCE: Duration = Duration::from_secs(10);
/// How often readiness is asked while the service starts.  Safe range 0.25..=5 s.
const READY_POLL: Duration = Duration::from_secs(1);
/// How often a song's events are read.  Safe range 0.25..=5 s.
const EVENT_POLL: Duration = Duration::from_millis(750);
/// How often an idle service is checked for expiry.  Safe range 1..=30 s.
const IDLE_CHECK: Duration = Duration::from_secs(5);
/// How the service's answer ends when a file is not there, on every platform.
const NO_SUCH_FILE: &str = "(os error 2)";
/// Output lines kept for the error of a service that fails.
const TAIL_LINES: usize = 30;

/// What must be equal to reuse a running service: the model and the weights it loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceKey {
    pub model: String,
    pub weights: PathBuf,
}

/// Environment changes for a child: `None` removes a variable.  Applied in order, so a later
/// entry wins.
pub type EnvChanges = Vec<(OsString, Option<OsString>)>;

/// How a service is started: the program's arguments after `serve --port P`, and its environment
/// (`None` removes a variable).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Launch {
    pub args: Vec<OsString>,
    pub env: EnvChanges,
    /// The folder its model processes write their logs to.
    pub logs: PathBuf,
}

/// A song finished: its file and what the model planned for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Song {
    pub bytes: Vec<u8>,
    pub meta: Value,
    pub progress: Progress,
}

/// A running `acemusic serve` child.
pub trait ServiceProcess: Send {
    /// `None` while it runs; how it ended once it has.
    fn exited(&mut self) -> Option<String>;
    /// Its last output lines, for an error.
    fn output_tail(&self) -> String;
    /// Whether [`kill`](Self::kill) ends its model processes too and waits until they are gone.
    fn kill_takes_all(&self) -> bool;
    /// Stop it now and wait for it.
    fn kill(&mut self);
}

/// Starts `acemusic serve` children.
pub trait ServiceLauncher: Send + Sync {
    /// A loopback port nothing listens on now.
    fn free_port(&self) -> Result<u16>;
    fn spawn(&self, tool: &Path, launch: &Launch) -> Result<Box<dyn ServiceProcess>>;
}

/// Speaks to a service's HTTP API.
pub trait ServiceClient: Send + Sync {
    /// `GET /api/info`'s `readiness` (`warming`, `ready`, `failed`, `cold`); `None` while nothing
    /// answers.
    fn readiness(&self, port: u16) -> Option<String>;
    /// `POST /api/sessions`: the new song's id.  A request the service refuses (`400`) is a
    /// [`Refusal`].
    fn create(&self, port: u16, body: &Value) -> Result<String>;
    /// `GET /api/sessions/{id}/events?since=N`: one page.
    fn events(&self, port: u16, id: &str, since: u64) -> Result<Value>;
    /// `GET /api/sessions/{id}/{ext}`.
    fn audio(&self, port: u16, id: &str, ext: &str) -> Result<Vec<u8>>;
    /// `POST /api/sessions/{id}/stop`.
    fn stop(&self, port: u16, id: &str) -> Result<()>;
    /// Delete the song from the service's library (`POST /api/library`, `delete_song`).
    fn delete(&self, port: u16, id: &str) -> Result<()>;
    /// `POST /api/shutdown`.
    fn shutdown(&self, port: u16) -> Result<()>;
}

/// The time limits a [`WarmMusicService`] works to; tests shrink them.
#[derive(Debug, Clone, Copy)]
pub struct Timings {
    pub start_timeout: Duration,
    pub ready_poll: Duration,
    pub song_timeout: Duration,
    pub event_poll: Duration,
    pub shutdown_grace: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            start_timeout: START_TIMEOUT,
            ready_poll: READY_POLL,
            song_timeout: SONG_TIMEOUT,
            event_poll: EVENT_POLL,
            shutdown_grace: SHUTDOWN_GRACE,
        }
    }
}

struct Running {
    key: ServiceKey,
    port: u16,
    process: Box<dyn ServiceProcess>,
    started: Instant,
    last_used: Instant,
    keep_warm: Duration,
}

/// The worker's warm music service, at most one (docs/engines/acemusic.md#the-warm-service).
pub struct WarmMusicService {
    running: Mutex<Option<Running>>,
    /// The model of `running`, which a song locks until it ends: admission asks this instead.
    model: Mutex<Option<String>>,
    launcher: Box<dyn ServiceLauncher>,
    client: Box<dyn ServiceClient>,
    timings: Timings,
}

impl WarmMusicService {
    pub fn new(
        launcher: Box<dyn ServiceLauncher>,
        client: Box<dyn ServiceClient>,
        timings: Timings,
    ) -> Self {
        Self {
            running: Mutex::new(None),
            model: Mutex::new(None),
            launcher,
            client,
            timings,
        }
    }

    /// Make one song on the service for `key`, starting (or replacing) it first when needed:
    /// `prepare` runs only then, and answers how to launch it.  A failure of the service (not of
    /// the song) stops it, so the next song starts afresh.
    pub fn generate(
        &self,
        tool: &Path,
        key: &ServiceKey,
        keep_warm: Duration,
        prepare: &mut dyn FnMut() -> Result<Launch>,
        body: &Value,
        ext: &str,
    ) -> Result<Song> {
        let mut running = self.running.lock();
        if let Some(current) = running.as_mut() {
            if let Some(how) = current.process.exited() {
                warn!(
                    target: TRACE_TARGET,
                    op = "evict",
                    model = %current.key.model,
                    reason = "exited",
                    exit = %how,
                    held_s = current.started.elapsed().as_secs(),
                    "music service ended on its own"
                );
                *running = None;
                *self.model.lock() = None;
            }
        }
        if running.as_ref().is_some_and(|current| current.key != *key) {
            self.stop(&mut running, "replaced");
        }
        if running.is_none() {
            let launch = prepare()?;
            *running = Some(self.start(tool, key, &launch, keep_warm)?);
            *self.model.lock() = Some(key.model.clone());
        } else {
            info!(target: TRACE_TARGET, op = "reuse", model = %key.model, "music service reused");
        }
        let current = running.as_mut().expect("a music service runs");
        current.keep_warm = keep_warm;
        let port = current.port;
        let made = self.song(port, body, ext);
        match made {
            Ok(song) => {
                if let Some(current) = running.as_mut() {
                    current.last_used = Instant::now();
                }
                Ok(song)
            }
            Err(error) if error.downcast_ref::<SongFailed>().is_some() => {
                if let Some(current) = running.as_mut() {
                    current.last_used = Instant::now();
                }
                Err(error)
            }
            Err(error) if error.downcast_ref::<Refusal>().is_some() => Err(error),
            Err(error) => {
                self.stop(&mut running, "failed");
                Err(error)
            }
        }
    }

    /// One song on a ready service at `port`: asked, followed to its end, fetched, deleted from
    /// the service's library.
    fn song(&self, port: u16, body: &Value, ext: &str) -> Result<Song> {
        let started = Instant::now();
        let id = self.client.create(port, body)?;
        info!(target: TRACE_TARGET, op = "song", song = %id, "song asked");
        let mut progress = Progress::default();
        let mut stage = None;
        loop {
            let page = self
                .client
                .events(port, &id, progress.last_seq)
                .with_context(|| format!("reading song {id}'s events"))?;
            progress.absorb(&page);
            if progress.stage != stage {
                if let Some((name, tokens)) = &progress.stage {
                    debug!(target: TRACE_TARGET, op = "song", song = %id, stage = %name, tokens, "writing");
                }
                stage = progress.stage.clone();
            }
            if progress.finished() {
                break;
            }
            // A page is at most 256 events: ask again at once while the song still has news.
            let full = page
                .get("events")
                .and_then(Value::as_array)
                .is_some_and(|events| events.len() >= 256);
            if !full {
                if started.elapsed() >= self.timings.song_timeout {
                    let _ = self.client.stop(port, &id);
                    self.forget(port, &id);
                    bail!(SongFailed(format!(
                        "the song did not finish within {} s (last stage {:?})",
                        self.timings.song_timeout.as_secs(),
                        progress.stage
                    )));
                }
                std::thread::sleep(self.timings.event_poll);
            }
        }
        if progress.status != "complete" {
            self.forget(port, &id);
            bail!(SongFailed(format!(
                "the song ended {}: {}",
                progress.status,
                progress
                    .error
                    .as_deref()
                    .unwrap_or("the service gave no reason")
            )));
        }
        let bytes = self
            .client
            .audio(port, &id, ext)
            .with_context(|| format!("fetching song {id} as {ext}"))?;
        self.forget(port, &id);
        info!(
            target: TRACE_TARGET,
            op = "song",
            song = %id,
            elapsed_ms = started.elapsed().as_millis() as u64,
            seconds = progress.seconds(),
            seed = progress.seed,
            bytes = bytes.len(),
            "song made"
        );
        Ok(Song {
            bytes,
            meta: progress.meta(),
            progress,
        })
    }

    /// Delete a song from the service's library; a failure is logged, the song is already ours.
    fn forget(&self, port: u16, id: &str) {
        if let Err(error) = self.client.delete(port, id) {
            warn!(target: TRACE_TARGET, op = "song", song = %id, error = %format!("{error:#}"), "could not delete the song from the service's library");
        }
    }

    /// Whether `model` is the warm model now; never waits on a song.
    pub fn holds(&self, model: &str) -> bool {
        self.model.lock().as_deref() == Some(model)
    }

    /// Stop the service, if one runs.  Whether one was stopped.
    pub fn evict(&self, reason: &str) -> bool {
        let mut running = self.running.lock();
        let had = running.is_some();
        self.stop(&mut running, reason);
        had
    }

    /// Stop the service unless a song holds it now; never waits on one.  Whether it was stopped.
    pub fn evict_idle(&self, reason: &str) -> bool {
        let Some(mut running) = self.running.try_lock() else {
            info!(target: TRACE_TARGET, op = "evict", reason, "music service busy with a song: left running");
            return false;
        };
        let had = running.is_some();
        self.stop(&mut running, reason);
        had
    }

    /// Stop the service once its `keepWarmSeconds` have passed since its last song.  Whether it
    /// was stopped.  Never waits on a song: one in progress holds the lock.
    pub fn expire_idle(&self, now: Instant) -> bool {
        let Some(mut running) = self.running.try_lock() else {
            return false;
        };
        let Some(current) = running.as_ref() else {
            return false;
        };
        let idle = now.saturating_duration_since(current.last_used);
        if idle < current.keep_warm {
            return false;
        }
        info!(
            target: TRACE_TARGET,
            op = "expire",
            model = %current.key.model,
            idle_s = idle.as_secs(),
            "music service expired"
        );
        self.stop(&mut running, "idle");
        true
    }

    fn start(
        &self,
        tool: &Path,
        key: &ServiceKey,
        launch: &Launch,
        keep_warm: Duration,
    ) -> Result<Running> {
        let started = Instant::now();
        let port = self.launcher.free_port()?;
        let mut serve = Launch {
            args: vec!["serve".into(), "--port".into(), port.to_string().into()],
            env: launch.env.clone(),
            logs: launch.logs.clone(),
        };
        serve.args.extend(launch.args.iter().cloned());
        info!(
            target: TRACE_TARGET,
            op = "start",
            model = %key.model,
            port,
            args = ?serve.args,
            env = ?launch.env.iter().filter(|(_, v)| v.is_some()).collect::<Vec<_>>(),
            "starting the music service"
        );
        let model_logs = ModelLogs::before_start(&launch.logs);
        let with_causes = |tail: String| {
            let mut said = model_logs.causes();
            said.push(tail);
            said.join(" | ")
        };
        let mut process = self.launcher.spawn(tool, &serve)?;
        loop {
            match self.client.readiness(port).as_deref() {
                Some("ready") => break,
                Some("failed") => {
                    let why = with_causes(process.output_tail());
                    process.kill();
                    bail!("the music service failed to load its models: {why}");
                }
                _ => {}
            }
            if let Some(how) = process.exited() {
                bail!(
                    "the music service exited while starting ({how}): {}",
                    with_causes(process.output_tail())
                );
            }
            if started.elapsed() >= self.timings.start_timeout {
                let why = with_causes(process.output_tail());
                process.kill();
                bail!(
                    "the music service was not ready within {} s: {why}",
                    self.timings.start_timeout.as_secs()
                );
            }
            std::thread::sleep(self.timings.ready_poll);
        }
        info!(
            target: TRACE_TARGET,
            op = "start",
            model = %key.model,
            port,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "music service ready"
        );
        let now = Instant::now();
        Ok(Running {
            key: key.clone(),
            port,
            process,
            started: now,
            last_used: now,
            keep_warm,
        })
    }

    /// End the service and its model processes at once.  It has nothing to keep: a song holds the
    /// lock until it is fetched.  Where a kill may leave model processes: ask it to shut down, wait
    /// for it to end, kill it past the grace.
    fn stop(&self, running: &mut Option<Running>, reason: &str) {
        let Some(mut current) = running.take() else {
            return;
        };
        *self.model.lock() = None;
        info!(
            target: TRACE_TARGET,
            op = "evict",
            model = %current.key.model,
            reason,
            held_s = current.started.elapsed().as_secs(),
            "music service stopping"
        );
        let stopping = Instant::now();
        if current.process.exited().is_none() && !current.process.kill_takes_all() {
            if let Err(error) = self.client.shutdown(current.port) {
                warn!(target: TRACE_TARGET, op = "evict", error = %format!("{error:#}"), "the music service refused to shut down; killing it");
            } else {
                let asked = Instant::now();
                while current.process.exited().is_none()
                    && asked.elapsed() < self.timings.shutdown_grace
                {
                    std::thread::sleep(self.timings.ready_poll.min(Duration::from_millis(250)));
                }
            }
        }
        current.process.kill();
        info!(
            target: TRACE_TARGET,
            op = "evict",
            model = %current.key.model,
            elapsed_ms = stopping.elapsed().as_millis() as u64,
            "music service stopped"
        );
    }
}

impl Drop for WarmMusicService {
    fn drop(&mut self) {
        let mut running = self.running.lock();
        self.stop(&mut running, "dropped");
    }
}

/// A song the service ran and ended without music (failed, stopped, timed out): the service
/// itself is fine and stays warm.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SongFailed(pub String);

impl crate::engine::warm::WarmHold for WarmMusicService {
    fn holds(&self, model: &str) -> bool {
        WarmMusicService::holds(self, model)
    }
    fn evict(&self, reason: &str) -> bool {
        WarmMusicService::evict(self, reason)
    }
    fn evict_idle(&self, reason: &str) -> bool {
        WarmMusicService::evict_idle(self, reason)
    }
}

static WARM: OnceLock<Arc<WarmMusicService>> = OnceLock::new();

/// The process-wide music service, started on first use with its idle-expiry thread.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn warm_service() -> &'static Arc<WarmMusicService> {
    WARM.get_or_init(|| {
        let service = Arc::new(WarmMusicService::new(
            Box::new(ProcessLauncher::new()),
            Box::new(HttpClient::new()),
            Timings::default(),
        ));
        let watched = Arc::downgrade(&service);
        std::thread::Builder::new()
            .name("warm-music-expiry".into())
            .spawn(move || loop {
                std::thread::sleep(IDLE_CHECK);
                match watched.upgrade() {
                    Some(service) => {
                        service.expire_idle(Instant::now());
                    }
                    None => break,
                }
            })
            .expect("spawning the warm music expiry thread");
        service
    })
}

/// The music service, only if one was ever asked for: what admission, pause and shutdown consult.
pub fn started() -> Option<&'static Arc<WarmMusicService>> {
    WARM.get()
}

/// The HTTP client of a service on loopback.
pub struct HttpClient {
    http: reqwest::blocking::Client,
}

impl HttpClient {
    pub fn new() -> Self {
        Self {
            http: reqwest::blocking::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(60))
                .build()
                .expect("building the music service's HTTP client"),
        }
    }

    fn url(port: u16, path: &str) -> String {
        format!("http://127.0.0.1:{port}{path}")
    }

    /// The body of a successful answer, or an error naming the status and the service's `error`.
    fn checked(
        response: reqwest::blocking::Response,
        what: &str,
    ) -> Result<reqwest::blocking::Response> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let text = response.text().unwrap_or_default();
        let reason = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| text.chars().take(300).collect());
        bail!("the music service answered {what} with {status}: {reason}")
    }

    fn post(&self, port: u16, path: &str, body: &Value, what: &str) -> Result<Value> {
        let response = self
            .http
            .post(Self::url(port, path))
            .json(body)
            .send()
            .with_context(|| format!("asking the music service {what}"))?;
        Self::checked(response, what)?
            .json()
            .with_context(|| format!("the music service answered {what} without JSON"))
    }
}

impl Default for HttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ServiceClient for HttpClient {
    fn readiness(&self, port: u16) -> Option<String> {
        let info: Value = self
            .http
            .get(Self::url(port, "/api/info"))
            .timeout(Duration::from_secs(5))
            .send()
            .ok()
            .filter(|r| r.status().is_success())?
            .json()
            .ok()?;
        info.get("readiness")
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    fn create(&self, port: u16, body: &Value) -> Result<String> {
        let what = "for a song";
        let response = self
            .http
            .post(Self::url(port, "/api/sessions"))
            .json(body)
            .send()
            .context("asking the music service for a song")?;
        // Only here does a 400 speak of the request, which no other try changes.  Of a song already
        // taken it says the service lost it, and another try makes it.
        let refused = response.status() == reqwest::StatusCode::BAD_REQUEST;
        let answer: Value = Self::checked(response, what)
            .map_err(|error| match refused {
                true => anyhow!(Refusal(error.to_string())),
                false => error,
            })?
            .json()
            .context("the music service answered for a song without JSON")?;
        answer
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| anyhow!("the music service started a song without an id: {answer}"))
    }

    fn events(&self, port: u16, id: &str, since: u64) -> Result<Value> {
        let response = self
            .http
            .get(Self::url(
                port,
                &format!("/api/sessions/{id}/events?since={since}"),
            ))
            .send()
            .context("reading a song's events")?;
        let refused = response.status() == reqwest::StatusCode::BAD_REQUEST;
        let page = match Self::checked(response, "for a song's events") {
            // The service writes a song's events file with its first event, so until one was read a
            // missing file means a song without news.  After one it means the song is lost.
            Err(error) if refused && since == 0 && error.to_string().ends_with(NO_SUCH_FILE) => {
                debug!(target: TRACE_TARGET, op = "song", song = %id, "no event yet");
                return Ok(serde_json::json!({ "status": "queued", "events": [] }));
            }
            answer => answer?,
        };
        page.json()
            .context("the music service answered a song's events without JSON")
    }

    fn audio(&self, port: u16, id: &str, ext: &str) -> Result<Vec<u8>> {
        let response = self
            .http
            .get(Self::url(port, &format!("/api/sessions/{id}/{ext}")))
            .timeout(Duration::from_secs(300))
            .send()
            .context("fetching a song")?;
        let bytes = Self::checked(response, "for a song's audio")?
            .bytes()
            .context("reading a song's audio")?;
        if bytes.is_empty() {
            bail!("the music service answered an empty song");
        }
        Ok(bytes.to_vec())
    }

    fn stop(&self, port: u16, id: &str) -> Result<()> {
        self.post(
            port,
            &format!("/api/sessions/{id}/stop"),
            &serde_json::json!({}),
            "to stop a song",
        )
        .map(|_| ())
    }

    fn delete(&self, port: u16, id: &str) -> Result<()> {
        self.post(
            port,
            "/api/library",
            &serde_json::json!({ "action": "delete_song", "id": id }),
            "to delete a song",
        )
        .map(|_| ())
    }

    fn shutdown(&self, port: u16) -> Result<()> {
        self.post(
            port,
            "/api/shutdown",
            &serde_json::json!({}),
            "to shut down",
        )
        .map(|_| ())
    }
}

/// Starts `acemusic serve` from one long-lived thread: on Linux the child gets
/// `PR_SET_PDEATHSIG`, which fires when the thread that spawned it ends, so that thread must live
/// as long as the daemon.  The service's own model processes end with it (they watch their parent
/// on Unix and share its Job Object on Windows).
pub struct ProcessLauncher {
    requests: Mutex<mpsc::Sender<SpawnRequest>>,
}

struct SpawnRequest {
    program: PathBuf,
    launch: Launch,
    reply: mpsc::Sender<std::io::Result<std::process::Child>>,
}

impl ProcessLauncher {
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub fn new() -> Self {
        let (requests, received) = mpsc::channel::<SpawnRequest>();
        std::thread::Builder::new()
            .name("warm-music-spawner".into())
            .spawn(move || {
                for request in received {
                    let _ = request
                        .reply
                        .send(spawn_child(&request.program, &request.launch));
                }
            })
            .expect("spawning the warm music spawner thread");
        Self {
            requests: Mutex::new(requests),
        }
    }
}

impl Default for ProcessLauncher {
    fn default() -> Self {
        Self::new()
    }
}

/// `program` with `launch`'s arguments and environment, in the temporary folder: the program
/// takes a folder holding `acemusic/` above its working folder for a source checkout.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn command(program: &Path, launch: &Launch) -> std::process::Command {
    let mut command = crate::process::command(program);
    command.args(&launch.args).current_dir(std::env::temp_dir());
    for (key, value) in &launch.env {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    command
}

#[cfg_attr(coverage_nightly, coverage(off))]
fn spawn_child(program: &Path, launch: &Launch) -> std::io::Result<std::process::Child> {
    use std::process::Stdio;
    let mut command = command(program, launch);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `prctl` is async-signal-safe and touches only the child being started.
        unsafe {
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    command.spawn()
}

impl ServiceLauncher for ProcessLauncher {
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn free_port(&self) -> Result<u16> {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
            .context("finding a free loopback port for the music service")?;
        Ok(listener.local_addr()?.port())
    }

    #[cfg_attr(coverage_nightly, coverage(off))]
    fn spawn(&self, tool: &Path, launch: &Launch) -> Result<Box<dyn ServiceProcess>> {
        let (reply, answer) = mpsc::channel();
        self.requests
            .lock()
            .send(SpawnRequest {
                program: tool.to_path_buf(),
                launch: launch.clone(),
                reply,
            })
            .map_err(|_| anyhow!("the warm music spawner thread is gone"))?;
        let mut child = answer
            .recv()
            .map_err(|_| anyhow!("the warm music spawner thread did not answer"))?
            .with_context(|| format!("starting {}", tool.display()))?;
        let tail = Arc::new(Mutex::new(VecDeque::with_capacity(TAIL_LINES)));
        if let Some(stdout) = child.stdout.take() {
            read_lines("warm-music-stdout", stdout, Arc::clone(&tail))?;
        }
        if let Some(stderr) = child.stderr.take() {
            read_lines("warm-music-stderr", stderr, Arc::clone(&tail))?;
        }
        Ok(Box::new(ChildService { child, tail }))
    }
}

/// The service's output: every line at `debug` (`info` for its launch configuration and errors),
/// the last ones kept for an error.
#[cfg_attr(coverage_nightly, coverage(off))]
fn read_lines(
    name: &str,
    stream: impl std::io::Read + Send + 'static,
    tail: Arc<Mutex<VecDeque<String>>>,
) -> Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            crate::process::stream::each_line(stream, |line| {
                if line.contains("Launch configuration")
                    || line.contains("ERROR")
                    || line.contains("Error")
                {
                    info!(target: TRACE_TARGET, op = "service", line = %line, "acemusic");
                } else {
                    debug!(target: TRACE_TARGET, op = "service", line = %line, "acemusic");
                }
                let mut tail = tail.lock();
                if tail.len() == TAIL_LINES {
                    tail.pop_front();
                }
                tail.push_back(line.to_string());
                true
            });
        })
        .context("spawning a music service output reader")?;
    Ok(())
}

struct ChildService {
    child: std::process::Child,
    tail: Arc<Mutex<VecDeque<String>>>,
}

impl ServiceProcess for ChildService {
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn exited(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(status.to_string()),
            Ok(None) => None,
            Err(error) => Some(format!("unknown ({error})")),
        }
    }

    #[cfg_attr(coverage_nightly, coverage(off))]
    fn output_tail(&self) -> String {
        let tail = self.tail.lock();
        if tail.is_empty() {
            "(no output)".into()
        } else {
            tail.iter().cloned().collect::<Vec<_>>().join(" | ")
        }
    }

    #[cfg_attr(coverage_nightly, coverage(off))]
    fn kill_takes_all(&self) -> bool {
        cfg!(target_os = "linux")
    }

    #[cfg_attr(coverage_nightly, coverage(off))]
    fn kill(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            #[cfg(target_os = "linux")]
            {
                let left = crate::process_tree::end(&mut self.child, TREE_PATIENCE);
                if !left.is_empty() {
                    warn!(target: TRACE_TARGET, op = "evict", processes = ?left, "model processes of the music service do not end; they may still hold device memory");
                }
            }
            #[cfg(not(target_os = "linux"))]
            crate::process::kill(&mut self.child);
        }
    }
}

impl Drop for ChildService {
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Default)]
    struct Script {
        spawned: AtomicUsize,
        killed: AtomicUsize,
        shutdowns: AtomicUsize,
        deleted: Mutex<Vec<String>>,
        stopped: Mutex<Vec<String>>,
        launches: Mutex<Vec<Launch>>,
        exits_while_starting: AtomicBool,
        fails_to_load: AtomicBool,
        never_ready: AtomicBool,
        song_fails: AtomicBool,
        song_never_ends: AtomicBool,
        refuses: AtomicBool,
        broken_events: AtomicBool,
        kill_takes_all: AtomicBool,
        songs: AtomicUsize,
    }

    struct FakeProcess {
        script: Arc<Script>,
        exits: bool,
        ended: bool,
    }

    impl ServiceProcess for FakeProcess {
        fn exited(&mut self) -> Option<String> {
            (self.exits || self.ended).then(|| "exit status: 1".to_string())
        }
        fn output_tail(&self) -> String {
            "Traceback: CUDA out of memory".into()
        }
        fn kill_takes_all(&self) -> bool {
            self.script.kill_takes_all.load(Ordering::SeqCst)
        }
        fn kill(&mut self) {
            self.ended = true;
            self.script.killed.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct FakeLauncher(Arc<Script>);

    impl ServiceLauncher for FakeLauncher {
        fn free_port(&self) -> Result<u16> {
            Ok(40_000)
        }
        fn spawn(&self, _tool: &Path, launch: &Launch) -> Result<Box<dyn ServiceProcess>> {
            self.0.spawned.fetch_add(1, Ordering::SeqCst);
            self.0.launches.lock().push(launch.clone());
            if launch.logs.is_dir() {
                std::fs::write(
                    launch.logs.join("lm.log"),
                    "ValueError: No available memory\n",
                )?;
            }
            Ok(Box::new(FakeProcess {
                script: Arc::clone(&self.0),
                exits: self.0.exits_while_starting.load(Ordering::SeqCst),
                ended: false,
            }))
        }
    }

    struct FakeClient(Arc<Script>);

    impl ServiceClient for FakeClient {
        fn readiness(&self, _port: u16) -> Option<String> {
            if self.0.never_ready.load(Ordering::SeqCst)
                || self.0.exits_while_starting.load(Ordering::SeqCst)
            {
                return Some("warming".into());
            }
            if self.0.fails_to_load.load(Ordering::SeqCst) {
                return Some("failed".into());
            }
            Some("ready".into())
        }
        fn create(&self, _port: u16, body: &Value) -> Result<String> {
            if self.0.refuses.load(Ordering::SeqCst) {
                bail!(Refusal(
                    "the music service refused for a song: bad bpm".into()
                ));
            }
            assert_eq!(body["caption"], "warm jazz");
            let n = self.0.songs.fetch_add(1, Ordering::SeqCst);
            Ok(format!("song{n}"))
        }
        fn events(&self, _port: u16, _id: &str, since: u64) -> Result<Value> {
            if self.0.broken_events.load(Ordering::SeqCst) {
                bail!("connection refused");
            }
            if self.0.song_never_ends.load(Ordering::SeqCst) {
                return Ok(json!({ "status": "running", "events": [] }));
            }
            if self.0.song_fails.load(Ordering::SeqCst) {
                return Ok(json!({ "status": "failed", "events": [
                    { "seq": 2, "event": "error", "message": "decoder ran out of memory" }
                ] }));
            }
            Ok(match since {
                0 => json!({ "status": "running", "events": [
                    { "seq": 1, "event": "status", "status": "running", "seed": 9 },
                    { "seq": 2, "event": "metadata", "metadata": { "bpm": 96 } }
                ] }),
                _ => json!({ "status": "complete", "events": [
                    { "seq": 3, "event": "status", "status": "complete", "samples": 96_000 }
                ] }),
            })
        }
        fn audio(&self, _port: u16, _id: &str, ext: &str) -> Result<Vec<u8>> {
            Ok(format!("{ext} bytes").into_bytes())
        }
        fn stop(&self, _port: u16, id: &str) -> Result<()> {
            self.0.stopped.lock().push(id.into());
            Ok(())
        }
        fn delete(&self, _port: u16, id: &str) -> Result<()> {
            self.0.deleted.lock().push(id.into());
            Ok(())
        }
        fn shutdown(&self, _port: u16) -> Result<()> {
            self.0.shutdowns.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn quick() -> Timings {
        Timings {
            start_timeout: Duration::from_millis(30),
            ready_poll: Duration::from_millis(1),
            song_timeout: Duration::from_millis(30),
            event_poll: Duration::from_millis(1),
            shutdown_grace: Duration::from_millis(5),
        }
    }

    fn service() -> (WarmMusicService, Arc<Script>) {
        let script = Arc::new(Script::default());
        (
            WarmMusicService::new(
                Box::new(FakeLauncher(Arc::clone(&script))),
                Box::new(FakeClient(Arc::clone(&script))),
                quick(),
            ),
            script,
        )
    }

    fn key(model: &str) -> ServiceKey {
        ServiceKey {
            model: model.into(),
            weights: PathBuf::from("/m").join(model),
        }
    }

    fn launch() -> Launch {
        Launch {
            args: vec!["--models".into(), "/m/ace".into()],
            env: vec![("ACEMUSIC_SIMULATE_VRAM_GIB".into(), Some("12".into()))],
            logs: PathBuf::new(),
        }
    }

    fn generate(service: &WarmMusicService, model: &str, prepared: &AtomicUsize) -> Result<Song> {
        service.generate(
            Path::new("/bin/acemusic"),
            &key(model),
            Duration::from_secs(600),
            &mut || {
                prepared.fetch_add(1, Ordering::SeqCst);
                Ok(launch())
            },
            &json!({ "caption": "warm jazz" }),
            "mp3",
        )
    }

    #[test]
    fn a_song_is_asked_followed_fetched_and_deleted_from_the_library() {
        let (service, script) = service();
        let prepared = AtomicUsize::new(0);
        let song = generate(&service, "ace", &prepared).unwrap();
        assert_eq!(song.bytes, b"mp3 bytes");
        assert_eq!(song.meta["seed"], 9);
        assert_eq!(song.meta["seconds"], 2.0);
        assert_eq!(song.meta["plan"]["bpm"], 96);
        assert_eq!(*script.deleted.lock(), vec!["song0".to_string()]);
        let launches = script.launches.lock();
        assert_eq!(
            launches[0].args,
            ["serve", "--port", "40000", "--models", "/m/ace"]
                .map(OsString::from)
                .to_vec()
        );
        assert_eq!(launches[0].env, launch().env);
    }

    #[test]
    fn the_service_starts_once_and_is_reused_without_preparing_again() {
        let (service, script) = service();
        let prepared = AtomicUsize::new(0);
        generate(&service, "ace", &prepared).unwrap();
        generate(&service, "ace", &prepared).unwrap();
        assert_eq!(script.spawned.load(Ordering::SeqCst), 1);
        assert_eq!(prepared.load(Ordering::SeqCst), 1);
        assert!(service.holds("ace"));
        assert!(!service.holds("other"));
    }

    #[test]
    fn another_model_replaces_the_service_after_shutting_it_down() {
        let (service, script) = service();
        let prepared = AtomicUsize::new(0);
        generate(&service, "ace", &prepared).unwrap();
        generate(&service, "ace-turbo", &prepared).unwrap();
        assert_eq!(script.spawned.load(Ordering::SeqCst), 2);
        assert_eq!(script.shutdowns.load(Ordering::SeqCst), 1);
        assert!(service.holds("ace-turbo"));
    }

    #[test]
    fn a_failed_preparation_starts_nothing() {
        let (service, script) = service();
        let err = service
            .generate(
                Path::new("/bin/acemusic"),
                &key("ace"),
                Duration::from_secs(1),
                &mut || bail!("download failed"),
                &json!({ "caption": "warm jazz" }),
                "mp3",
            )
            .unwrap_err();
        assert!(err.to_string().contains("download failed"));
        assert_eq!(script.spawned.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_service_that_fails_to_load_or_exits_or_never_readies_errs_with_its_output() {
        for flag in ["fails", "exits", "never"] {
            let (service, script) = service();
            match flag {
                "fails" => script.fails_to_load.store(true, Ordering::SeqCst),
                "exits" => script.exits_while_starting.store(true, Ordering::SeqCst),
                _ => script.never_ready.store(true, Ordering::SeqCst),
            }
            let err = generate(&service, "ace", &AtomicUsize::new(0)).unwrap_err();
            let text = err.to_string();
            assert!(text.contains("CUDA out of memory"), "{flag}: {text}");
            assert!(!service.holds("ace"), "{flag}");
        }
    }

    #[test]
    fn a_failed_start_says_first_what_its_model_process_logged() {
        let logs = tempfile::tempdir().unwrap();
        for (flag, says) in [
            ("fails", "the music service failed to load its models: "),
            (
                "exits",
                "the music service exited while starting (exit status: 1): ",
            ),
            ("never", "the music service was not ready within 0 s: "),
        ] {
            let (service, script) = service();
            match flag {
                "fails" => script.fails_to_load.store(true, Ordering::SeqCst),
                "exits" => script.exits_while_starting.store(true, Ordering::SeqCst),
                _ => script.never_ready.store(true, Ordering::SeqCst),
            }
            let started = service.start(
                Path::new("/bin/acemusic"),
                &key("ace"),
                &Launch {
                    logs: logs.path().to_path_buf(),
                    ..launch()
                },
                Duration::ZERO,
            );
            let Err(error) = started else {
                panic!("{flag}: the service cannot have started");
            };
            assert_eq!(
                error.to_string(),
                format!(
                    "{says}lm: ValueError: No available memory | Traceback: CUDA out of memory"
                )
            );
            std::fs::remove_file(logs.path().join("lm.log")).unwrap();
        }
    }

    #[test]
    fn a_failed_song_keeps_the_service_warm_and_says_why() {
        let (service, script) = service();
        script.song_fails.store(true, Ordering::SeqCst);
        let err = generate(&service, "ace", &AtomicUsize::new(0)).unwrap_err();
        assert!(err.downcast_ref::<SongFailed>().is_some());
        assert!(
            err.to_string().contains("decoder ran out of memory"),
            "{err}"
        );
        assert!(service.holds("ace"));
        assert_eq!(*script.deleted.lock(), vec!["song0".to_string()]);
    }

    #[test]
    fn a_song_that_never_ends_is_stopped_and_the_service_stays() {
        let (service, script) = service();
        script.song_never_ends.store(true, Ordering::SeqCst);
        let err = generate(&service, "ace", &AtomicUsize::new(0)).unwrap_err();
        assert!(err.to_string().contains("did not finish"), "{err}");
        assert_eq!(*script.stopped.lock(), vec!["song0".to_string()]);
        assert!(service.holds("ace"));
    }

    #[test]
    fn a_refused_request_keeps_the_service_and_stays_a_refusal() {
        let (service, script) = service();
        script.refuses.store(true, Ordering::SeqCst);
        let err = generate(&service, "ace", &AtomicUsize::new(0)).unwrap_err();
        assert!(err.downcast_ref::<Refusal>().is_some(), "{err}");
        assert!(service.holds("ace"));
    }

    #[test]
    fn a_service_that_stops_answering_is_stopped() {
        let (service, script) = service();
        script.broken_events.store(true, Ordering::SeqCst);
        let err = generate(&service, "ace", &AtomicUsize::new(0)).unwrap_err();
        assert!(format!("{err:#}").contains("connection refused"), "{err:#}");
        assert!(!service.holds("ace"));
        assert_eq!(script.killed.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn it_expires_after_keep_warm_and_not_before() {
        let (service, script) = service();
        generate(&service, "ace", &AtomicUsize::new(0)).unwrap();
        assert!(!service.expire_idle(Instant::now()));
        assert!(service.expire_idle(Instant::now() + Duration::from_secs(601)));
        assert!(!service.holds("ace"));
        assert_eq!(script.shutdowns.load(Ordering::SeqCst), 1);
        assert!(!service.expire_idle(Instant::now()));
    }

    #[test]
    fn admission_never_waits_on_a_song() {
        let (service, script) = service();
        generate(&service, "ace", &AtomicUsize::new(0)).unwrap();
        let song = service.running.lock();
        assert!(service.holds("ace"));
        assert!(!service.holds("flux"));
        assert!(!service.evict_idle("admission"));
        drop(song);
        assert!(service.holds("ace"));
        assert!(service.evict_idle("admission"));
        assert!(!service.holds("ace"));
        assert_eq!(script.shutdowns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_service_whose_kill_takes_all_is_never_asked_to_shut_down() {
        let (service, script) = service();
        script.kill_takes_all.store(true, Ordering::SeqCst);
        generate(&service, "ace", &AtomicUsize::new(0)).unwrap();
        assert!(service.evict_idle("admission"));
        assert!(!service.holds("ace"));
        assert_eq!(script.shutdowns.load(Ordering::SeqCst), 0);
        assert_eq!(script.killed.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn evict_says_whether_one_ran_and_a_drop_stops_it() {
        let (service, script) = service();
        assert!(!service.evict("admission"));
        generate(&service, "ace", &AtomicUsize::new(0)).unwrap();
        assert!(service.evict("admission"));
        assert!(!service.holds("ace"));
        generate(&service, "ace", &AtomicUsize::new(0)).unwrap();
        drop(service);
        assert_eq!(script.shutdowns.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_service_that_ended_on_its_own_is_started_again() {
        let (service, script) = service();
        generate(&service, "ace", &AtomicUsize::new(0)).unwrap();
        service.running.lock().as_mut().unwrap().process.kill();
        generate(&service, "ace", &AtomicUsize::new(0)).unwrap();
        assert_eq!(script.spawned.load(Ordering::SeqCst), 2);
    }

    mod http {
        use super::*;
        use wiremock::matchers::{body_json, method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        fn port_of(server: &MockServer) -> u16 {
            server.address().port()
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn readiness_reads_the_info_and_nothing_while_silent() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/info"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({ "readiness": "warming" })),
                )
                .mount(&server)
                .await;
            let port = port_of(&server);
            let answer = tokio::task::spawn_blocking(move || HttpClient::new().readiness(port))
                .await
                .unwrap();
            assert_eq!(answer.as_deref(), Some("warming"));
            let silent = tokio::task::spawn_blocking(|| HttpClient::new().readiness(9))
                .await
                .unwrap();
            assert_eq!(silent, None);
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_song_is_created_followed_fetched_stopped_and_deleted() {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/api/sessions"))
                .and(body_json(json!({ "caption": "jazz" })))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "abc" })))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/sessions/abc/events"))
                .and(query_param("since", "4"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({ "status": "running", "events": [] })),
                )
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/sessions/abc/mp3"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"ID3".to_vec()))
                .mount(&server)
                .await;
            for (route, body) in [
                ("/api/sessions/abc/stop", json!({})),
                (
                    "/api/library",
                    json!({ "action": "delete_song", "id": "abc" }),
                ),
                ("/api/shutdown", json!({})),
            ] {
                Mock::given(method("POST"))
                    .and(path(route))
                    .and(body_json(body))
                    .respond_with(ResponseTemplate::new(202).set_body_json(json!({})))
                    .expect(1)
                    .mount(&server)
                    .await;
            }
            let port = port_of(&server);
            tokio::task::spawn_blocking(move || {
                let client = HttpClient::new();
                assert_eq!(
                    client.create(port, &json!({ "caption": "jazz" })).unwrap(),
                    "abc"
                );
                assert_eq!(client.events(port, "abc", 4).unwrap()["status"], "running");
                assert_eq!(client.audio(port, "abc", "mp3").unwrap(), b"ID3");
                client.stop(port, "abc").unwrap();
                client.delete(port, "abc").unwrap();
                client.shutdown(port).unwrap();
            })
            .await
            .unwrap();
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn only_a_refused_request_is_a_refusal_and_other_failures_name_their_status() {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/api/sessions"))
                .respond_with(
                    ResponseTemplate::new(400)
                        .set_body_json(json!({ "error": "caption is required" })),
                )
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/sessions/abc/flac"))
                .respond_with(ResponseTemplate::new(503).set_body_string("warming"))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/sessions/empty/wav"))
                .respond_with(ResponseTemplate::new(200))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/sessions/lost/events"))
                .respond_with(
                    ResponseTemplate::new(400).set_body_json(json!({ "error": "no such session" })),
                )
                .mount(&server)
                .await;
            let port = port_of(&server);
            tokio::task::spawn_blocking(move || {
                let client = HttpClient::new();
                let refused = client.create(port, &json!({})).unwrap_err();
                assert!(refused.downcast_ref::<Refusal>().is_some());
                assert!(refused.to_string().contains("caption is required"));
                let lost = client.events(port, "lost", 0).unwrap_err();
                assert!(lost.downcast_ref::<Refusal>().is_none());
                assert!(lost.to_string().contains("no such session"), "{lost}");
                let busy = client.audio(port, "abc", "flac").unwrap_err();
                assert!(busy.downcast_ref::<Refusal>().is_none());
                assert!(busy.to_string().contains("503"), "{busy}");
                let empty = client.audio(port, "empty", "wav").unwrap_err();
                assert!(empty.to_string().contains("empty"), "{empty}");
            })
            .await
            .unwrap();
        }

        /// What the service answers for a song whose events file is not there.
        fn no_events_file() -> ResponseTemplate {
            ResponseTemplate::new(400)
                .set_body_json(json!({ "error": "No such file or directory (os error 2)" }))
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_song_read_before_its_first_event_is_asked_again_and_made() {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/api/sessions"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "abc" })))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/sessions/abc/events"))
                .respond_with(no_events_file())
                .up_to_n_times(2)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/sessions/abc/events"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "status": "complete",
                    "events": [{ "seq": 1, "event": "status", "status": "complete", "seed": 9 }]
                })))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/sessions/abc/mp3"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"mp3 bytes".to_vec()))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/api/library"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
                .mount(&server)
                .await;
            let port = port_of(&server);
            let song = tokio::task::spawn_blocking(move || {
                WarmMusicService::new(
                    Box::new(FakeLauncher(Arc::default())),
                    Box::new(HttpClient::new()),
                    Timings {
                        song_timeout: SONG_TIMEOUT,
                        ..quick()
                    },
                )
                .song(port, &json!({ "caption": "warm jazz" }), "mp3")
            })
            .await
            .unwrap()
            .unwrap();
            assert_eq!(song.bytes, b"mp3 bytes");
            assert_eq!(song.meta["seed"], 9);
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_song_whose_events_file_went_missing_after_an_event_is_lost() {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/sessions/abc/events"))
                .respond_with(no_events_file())
                .mount(&server)
                .await;
            let port = port_of(&server);
            tokio::task::spawn_blocking(move || {
                let client = HttpClient::new();
                assert_eq!(
                    client.events(port, "abc", 0).unwrap(),
                    json!({ "status": "queued", "events": [] })
                );
                let lost = client.events(port, "abc", 3).unwrap_err();
                assert!(lost.to_string().contains("os error 2"), "{lost}");
            })
            .await
            .unwrap();
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_song_without_an_id_is_an_error() {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/api/sessions"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({ "status": "queued" })),
                )
                .mount(&server)
                .await;
            let port = port_of(&server);
            let err =
                tokio::task::spawn_blocking(move || HttpClient::new().create(port, &json!({})))
                    .await
                    .unwrap()
                    .unwrap_err();
            assert!(err.to_string().contains("without an id"), "{err}");
        }
    }
}
