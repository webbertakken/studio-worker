//! Long-running auto-update task + one-shot CLI helpers.
//!
//! After the WS migration the runtime owns just two background
//! tasks: the WebSocket session (`ws::session::spawn_ws_session`,
//! which subsumes heartbeats, claim/accept/complete, fail, and log
//! shipping) and the auto-updater (`spawn_auto_updater`).  Per-tick
//! helpers from the old polling loops are gone.
use crate::{
    config::{self, Config, SharedConfig},
    engine::Engine,
    sys,
    types::*,
    update, AGENT_VERSION,
};
use anyhow::{anyhow, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use parking_lot::Mutex;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tracing::{info, warn};

/// Tracing target for runtime-level events (startup, state mutations).
/// Stable so operators can filter with `RUST_LOG=studio_worker::runtime=debug`.
const TRACE_TARGET: &str = "studio_worker::runtime";

/// Maximum number of finished jobs kept in `WorkerObservers::recent_jobs`.
/// Older entries fall off the back of the ring.
pub const RECENT_JOBS_CAP: usize = 50;

/// Maximum number of log entries kept in `WorkerObservers::recent_logs`
/// for the UI's Logs page.  The shipping queue (`logs: Arc<Mutex<Vec<…>>>`)
/// is drained on every WS tick — the display ring is what the UI reads.
pub const RECENT_LOGS_CAP: usize = 1000;

/// Prompt previews stored in `CurrentJob` / `RecentJob` are clipped to
/// this many chars so the in-memory state stays bounded even when LLM
/// prompts are huge.
pub const PROMPT_PREVIEW_CHARS: usize = 200;

/// Maximum number of entries the WS ship queue (`logs:
/// Arc<Mutex<Vec<LogEntry>>>`) may hold.  The shipper pump only drains
/// while a session is connected, so a long approval wait or reconnect
/// backoff would otherwise grow the queue without bound.  On overflow
/// the oldest entries are dropped and a warn-level marker records the
/// loss.
pub const LOG_SHIP_QUEUE_CAP: usize = 5_000;

/// Where a job came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobSource {
    /// An offer from the studio.
    #[default]
    Studio,
    /// A local API request run as a transient job.
    Local,
    /// A local API request served on a loaded model's lane.
    Lane,
    /// A streaming speech session on the LAN listener.
    Stream,
}

impl JobSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            JobSource::Studio => "studio",
            JobSource::Local => "local",
            JobSource::Lane => "lane",
            JobSource::Stream => "stream",
        }
    }
}

/// A job in flight.  The studio's job also sits in
/// `WorkerObservers::current_job` (the heartbeat reports it); every running
/// job, whatever its source, sits in `WorkerObservers::active_jobs`.
#[derive(Debug, Clone, PartialEq)]
pub struct CurrentJob {
    pub job_id: String,
    pub kind: TaskKind,
    pub model: String,
    pub prompt: String,
    pub started_at: DateTime<Utc>,
    pub source: JobSource,
}

/// Outcome a finished job ended with.  Failures carry the human
/// reason (already surfaced to logs + Sentry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobOutcome {
    Completed,
    Failed { reason: String },
}

/// One finished job, retained in the recent-jobs ring for the UI.
#[derive(Debug, Clone, PartialEq)]
pub struct RecentJob {
    pub job_id: String,
    pub kind: TaskKind,
    pub model: String,
    pub prompt: String,
    pub outcome: JobOutcome,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub source: JobSource,
}

/// Result of the most recent heartbeat the WS session sent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum HeartbeatOutcome {
    Ok,
    Err { reason: String },
}

/// Where the WS session is in its lifecycle, surfaced to the UI so a
/// worker that can't reach the studio shows *why* instead of sitting
/// silently.  Terminal states (`AuthFailed`, `Fatal`) carry a
/// call-to-action the Worker page renders.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionState {
    /// No credentials yet — waiting for the studio operator to approve.
    #[default]
    WaitingForApproval,
    /// Opening / re-opening the socket.
    Connecting,
    /// Welcomed by the studio; claiming jobs.
    Connected,
    /// Lost the connection; backing off before the next attempt.
    Reconnecting { attempt: u32 },
    /// Studio rejected our auth — the worker must be re-registered.
    AuthFailed { reason: String },
    /// A fatal server error ended the session.
    Fatal { reason: String },
    /// Clean shutdown.
    Stopped,
}

impl SessionState {
    /// One-line operator-facing summary for the UI Worker page,
    /// including the recovery action for terminal states.
    pub fn summary(&self) -> String {
        match self {
            SessionState::WaitingForApproval => "waiting for studio operator approval".into(),
            SessionState::Connecting => "connecting to the studio…".into(),
            SessionState::Connected => "connected — ready for jobs".into(),
            SessionState::Reconnecting { attempt } => {
                format!("reconnecting (attempt {attempt})…")
            }
            SessionState::AuthFailed { reason } => format!(
                "authentication failed: {reason}. Re-register with \
                 `studio-worker register --reset`."
            ),
            SessionState::Fatal { reason } => {
                format!("session ended: {reason}")
            }
            SessionState::Stopped => "stopped".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatStatus {
    #[serde(flatten)]
    pub outcome: HeartbeatOutcome,
    pub last_attempt_at: DateTime<Utc>,
}

/// Bundle of in-process observation slots the WS session writes to and
/// the optional native UI reads from.  `Default` gives empty slots so
/// existing (headless) call sites stay one-liners.  Cheap to clone —
/// every field is an `Arc`.
#[derive(Clone, Default)]
pub struct WorkerObservers {
    pub current_job: Arc<Mutex<Option<CurrentJob>>>,
    /// Every running job, whatever its source (see [`crate::job_run::JobRun`]).
    pub active_jobs: Arc<Mutex<Vec<CurrentJob>>>,
    /// Thumbnails of recent image jobs.
    pub thumbnails: crate::thumbnail::Thumbnails,
    pub recent_jobs: Arc<Mutex<VecDeque<RecentJob>>>,
    /// Finished jobs submitted to the local API (the in-app "local queue"),
    /// kept separate from studio-claimed jobs.
    pub local_jobs: Arc<Mutex<VecDeque<RecentJob>>>,
    /// URL the always-on local image API is reachable at, once bound.
    pub local_api_url: Arc<Mutex<Option<String>>>,
    pub last_heartbeat: Arc<Mutex<Option<HeartbeatStatus>>>,
    /// Current WS lifecycle state, so the UI can show a connecting /
    /// reconnecting / auth-failed status instead of silent nothing.
    pub session_state: Arc<Mutex<SessionState>>,
    /// GPU-runtime readiness, probed once at startup.  `None` until
    /// probed.
    pub gpu_runtime: Arc<Mutex<Option<GpuRuntimeStatus>>>,
    /// The local model catalog, shared between the local API (which
    /// serves from it) and the WS session (which mirrors studio-offered
    /// models into it).  Empty until `spawn_local_api` loads it.
    pub catalog: Arc<Mutex<crate::catalog::Catalog>>,
    /// Where the catalog persists (`None` = don't persist, e.g. an
    /// unreadable file).
    pub catalog_path: Arc<Mutex<Option<std::path::PathBuf>>>,
    /// Where the config persists, so the WS session can save a studio move
    /// (docs/runtime/relocation.md); `None` keeps a move in memory only.
    pub config_path: Arc<Mutex<Option<std::path::PathBuf>>>,
    /// Bounded ring of every log entry the worker has emitted, kept
    /// for the UI's Logs page.  Separate from the WS ship queue
    /// (which is drained every second) so the display doesn't blank
    /// out between ticks.
    pub recent_logs: Arc<Mutex<VecDeque<LogEntry>>>,
    /// Entries ever pushed into `recent_logs`; the newest entry's sequence
    /// number.  Written under the `recent_logs` lock.
    pub recent_logs_seq: Arc<std::sync::atomic::AtomicU64>,
    /// Whether the person is using this computer (the daemon's presence
    /// monitor writes it); `None` while unknown.
    pub user_presence: crate::presence::PresenceSlot,
    /// The model host, once `spawn_local_api` starts it: the WS session admits a studio offer
    /// against the models it holds loaded (docs/runtime/model-lifecycle.md).
    pub model_host: Arc<Mutex<Option<crate::host::ModelHost>>>,
    /// An update waits for the running jobs to end, or is being installed: the WS session turns
    /// new offers away as `busy` and no lent job is taken until it is cleared (`UpdateDrain`).
    pub update_pending: Arc<AtomicBool>,
    /// Lent jobs run here, or may start at any moment (docs/runtime/lend-to-spinner.md): an update
    /// waits until they do not.
    pub lent_jobs: Arc<AtomicBool>,
    /// Studio jobs completed today and in total, per kind; the daemon loads
    /// it from `job-tally.json` at start.
    pub job_tally: crate::job_tally::SharedTally,
    /// Spinner's gpu pool on this machine (docs/runtime/gpu-slot.md); absent by default, so a job
    /// takes no ticket unless the daemon found Spinner.
    pub gpu_pool: crate::gpu_slot::GpuPool,
}

/// Entries of `recent_logs` newer than sequence number `after`, and the
/// newest sequence number.  A client passes the returned number back as
/// `after` next time to receive only what is new; an `after` beyond the
/// newest number (the daemon restarted) answers the whole ring.
pub fn recent_logs_after(observers: &WorkerObservers, after: u64) -> (Vec<LogEntry>, u64) {
    let ring = observers.recent_logs.lock();
    let newest = observers.recent_logs_seq.load(Ordering::SeqCst);
    let oldest = newest - ring.len() as u64;
    let after = if after > newest { 0 } else { after.max(oldest) };
    let skip = (after - oldest) as usize;
    (ring.iter().skip(skip).cloned().collect(), newest)
}

impl WorkerObservers {
    /// Observers whose worker log is the process-wide ring the installed
    /// [`crate::job_log::WorkerLogLayer`] fills: the daemon's.
    pub fn with_global_worker_log() -> Self {
        let ring = crate::job_log::global_worker_log();
        Self {
            recent_logs: ring.entries.clone(),
            recent_logs_seq: ring.seq.clone(),
            ..Self::default()
        }
    }

    /// The worker log ring, as a handle.
    pub fn worker_log(&self) -> crate::job_log::WorkerLogRing {
        crate::job_log::WorkerLogRing {
            entries: self.recent_logs.clone(),
            seq: self.recent_logs_seq.clone(),
        }
    }
}

/// Record the WS lifecycle state for the UI to read.
pub fn set_session_state(observers: &WorkerObservers, state: SessionState) {
    *observers.session_state.lock() = state;
}

/// GPU-runtime readiness, probed once at startup so a missing Vulkan
/// loader surfaces as an actionable status (UI + `/healthz`) *before*
/// the first image job fails, not after.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GpuRuntimeStatus {
    /// True when the runtime sd-cli needs is present (always true on
    /// macOS/Metal).
    pub ok: bool,
    /// Human-readable detail: "available" or the exact remedy.
    pub detail: String,
}

/// Mirror a model seen on a studio job offer into the shared local
/// catalog so the local API can serve it too.  Persists atomically
/// when the catalog changed; a local-origin entry of the same id is
/// never clobbered.  Best-effort: a persist failure is warn-logged but
/// never fails the job.
pub fn sync_studio_model(
    observers: &WorkerObservers,
    model_id: &str,
    kind: TaskKind,
    source: &ModelSource,
) {
    let incoming = crate::catalog::CatalogModel {
        id: model_id.to_string(),
        display_name: model_id.to_string(),
        kind,
        vram_gb_estimate: 0.0,
        description: None,
        source: source.clone(),
        enabled: true,
        origin: "studio".into(),
        exclusive_group: None,
    };
    let changed = observers.catalog.lock().sync_studio_model(incoming);
    if !changed {
        return;
    }
    let path = observers.catalog_path.lock().clone();
    if let Some(path) = path {
        let snapshot = observers.catalog.lock().clone();
        if let Err(e) = snapshot.save(&path) {
            warn!(
                target: TRACE_TARGET,
                op = "catalog_sync",
                model_id,
                error = %e,
                "failed to persist studio model into the local catalog"
            );
        } else {
            info!(
                target: TRACE_TARGET,
                op = "catalog_sync",
                model_id,
                kind = kind.as_str(),
                "mirrored studio model into the local catalog"
            );
        }
    }
}

/// Probe the GPU runtime and record it in `observers`, warn-logging the
/// remedy when it's missing.  `status` is injected (the live caller
/// passes `sd_provision::vulkan_runtime_status()`) so the
/// observer-write + logging are testable without a real GPU stack.
pub fn set_gpu_runtime_status(observers: &WorkerObservers, status: Result<()>) {
    let value = match &status {
        Ok(()) => GpuRuntimeStatus {
            ok: true,
            detail: "GPU runtime available".into(),
        },
        Err(e) => {
            warn!(
                target: TRACE_TARGET,
                op = "gpu_preflight",
                error = %e,
                "GPU runtime missing at startup; image jobs will fail until it is installed"
            );
            GpuRuntimeStatus {
                ok: false,
                detail: e.to_string(),
            }
        }
    };
    *observers.gpu_runtime.lock() = Some(value);
}

pub fn truncate_prompt(s: &str) -> String {
    if s.chars().count() <= PROMPT_PREVIEW_CHARS {
        return s.to_string();
    }
    let mut out: String = s.chars().take(PROMPT_PREVIEW_CHARS).collect();
    out.push('…');
    out
}

pub fn record_recent_job(observers: &WorkerObservers, entry: RecentJob) {
    let mut ring = observers.recent_jobs.lock();
    ring.push_front(entry);
    while ring.len() > RECENT_JOBS_CAP {
        ring.pop_back();
    }
}

/// Record a finished local-API job into the local-queue ring.
pub fn record_local_job(observers: &WorkerObservers, entry: RecentJob) {
    let mut ring = observers.local_jobs.lock();
    ring.push_front(entry);
    while ring.len() > RECENT_JOBS_CAP {
        ring.pop_back();
    }
}

/// Test-only helper to populate the recent-jobs ring without driving a
/// full claim cycle.  Lives in the library surface so integration
/// tests can pin the ring-capacity contract cheaply.
#[doc(hidden)]
pub fn push_recent_job_for_tests(observers: &WorkerObservers, job_id: &str) {
    let now = Utc::now();
    record_recent_job(
        observers,
        RecentJob {
            job_id: job_id.to_string(),
            kind: TaskKind::Image,
            model: "synthetic".into(),
            prompt: String::new(),
            outcome: JobOutcome::Completed,
            started_at: now,
            finished_at: now,
            source: JobSource::Studio,
        },
    );
}

pub const AUTO_UPDATE_TICK: Duration = Duration::from_secs(60);
/// Cadence at which the auto-updater's idle wait re-checks the `stop`
/// flag.  Mirrors the WS session's shutdown tick so a SIGTERM / SIGINT
/// landing during the (up to `AUTO_UPDATE_TICK`-long) idle window wakes
/// the loop within ~250 ms instead of leaving `run_loops`' join blocked
/// for a whole tick.
pub const AUTO_UPDATE_SHUTDOWN_TICK: Duration = Duration::from_millis(250);

/// Schedule for the long-running loops.
#[derive(Debug, Clone, Copy)]
pub struct LoopSchedule {
    pub ws_session: crate::ws::session::SessionSchedule,
    pub auto_update_tick: Duration,
    /// How often the idle wait between update checks re-polls the
    /// `stop` flag, so a shutdown request isn't deferred for a whole
    /// `auto_update_tick`.
    pub shutdown_tick: Duration,
}

impl Default for LoopSchedule {
    fn default() -> Self {
        Self {
            ws_session: crate::ws::session::SessionSchedule::default(),
            auto_update_tick: AUTO_UPDATE_TICK,
            shutdown_tick: AUTO_UPDATE_SHUTDOWN_TICK,
        }
    }
}

impl LoopSchedule {
    /// Schedule with 1 ms intervals — used by tests to exercise the
    /// loop wrappers without blocking.
    pub fn fast_for_tests() -> Self {
        Self {
            ws_session: crate::ws::session::SessionSchedule::fast_for_tests(),
            auto_update_tick: Duration::from_millis(1),
            shutdown_tick: Duration::from_millis(1),
        }
    }
}

// ---------------------------------------------------------------------------
// One-shot helpers used by the CLI subcommands
// ---------------------------------------------------------------------------

/// Bundle of flags from `studio-worker register`.
#[derive(Debug, Clone, Default)]
pub struct RegisterArgs {
    pub api_base_url: Option<String>,
    pub reset: bool,
}

/// Persist registration metadata for the next launch.  No HTTP — the
/// auto-register orchestration inside `run` / `ui` is the only thing
/// that talks to the studio.
pub async fn register(config_path: Option<&str>, args: RegisterArgs) -> Result<()> {
    let (mut cfg, path) = config::load(config_path)?;

    if args.reset {
        clear_registration(&mut cfg);
    }
    if let Some(url) = args.api_base_url {
        cfg.api_base_url = url;
    }

    config::save(&cfg, &path)?;
    if args.reset {
        info!(
            config_path = %path.display(),
            "local registration state cleared; next launch will auto-register"
        );
        println!(
            "local registration state cleared; run `studio-worker run` or \
             `studio-worker ui` to auto-register"
        );
    } else {
        info!(
            config_path = %path.display(),
            "register flags persisted; next launch will auto-register"
        );
        println!(
            "saved; run `studio-worker run` or `studio-worker ui` to auto-register against {}",
            cfg.api_base_url
        );
    }
    Ok(())
}

pub async fn status(config_path: Option<&str>) -> Result<()> {
    let (cfg, path) = config::load(config_path)?;
    println!("{}", format_status(&cfg, &path));
    Ok(())
}

pub fn format_status(cfg: &Config, path: &std::path::Path) -> String {
    let mut out = String::new();
    use std::fmt::Write as _;
    let _ = writeln!(out, "config path:        {}", path.display());
    let _ = writeln!(out, "api_base_url:       {}", cfg.api_base_url);
    let registration_line = if cfg.worker_id.is_some() && cfg.auth_token.is_some() {
        format!("approved as {}", cfg.worker_id.as_deref().unwrap_or(""))
    } else if let Some(rid) = cfg.registration_request_id.as_deref() {
        format!("pending operator approval (request {rid})")
    } else {
        "not registered (will auto-register on next launch)".into()
    };
    let _ = writeln!(out, "registration:       {registration_line}");
    let _ = writeln!(out, "vram_threshold_gb:  {}", cfg.vram_threshold_gb);
    let _ = writeln!(out, "models_root:        {}", cfg.models_root.display());
    let _ = writeln!(out, "auto_update:        {}", cfg.auto_update_enabled);
    let _ = writeln!(
        out,
        "update_interval:    {}s",
        cfg.auto_update_interval_secs
    );
    out
}

pub fn set_threshold(config_path: Option<&str>, gb: f32) -> Result<()> {
    if gb < 0.0 {
        return Err(anyhow!("threshold must be >= 0"));
    }
    let (mut cfg, path) = config::load(config_path)?;
    cfg.vram_threshold_gb = gb;
    config::save(&cfg, &path)?;
    info!(
        target: TRACE_TARGET,
        op = "set_threshold",
        vram_threshold_gb = gb,
        config_path = path.display().to_string(),
        "VRAM threshold persisted"
    );
    println!("vram_threshold_gb = {gb}");
    Ok(())
}

/// Emit a one-shot startup banner so operators can confirm which
/// config the worker actually loaded.  Without this the only thing in
/// `journalctl -u studio-worker` on a healthy boot is whatever the
/// loops happen to log on their first tick.
pub fn log_startup_banner(cfg: &Config, path: &std::path::Path) {
    info!(
        target: TRACE_TARGET,
        op = "startup",
        version = AGENT_VERSION,
        variant = crate::variant::Variant::current().as_str(),
        config_path = path.display().to_string(),
        api_base_url = cfg.api_base_url.as_str(),
        vram_threshold_gb = cfg.vram_threshold_gb,
        memory_max_gb = cfg.memory_max_gb,
        auto_update_enabled = cfg.auto_update_enabled,
        auto_update_interval_secs = cfg.auto_update_interval_secs,
        models_root = cfg.models_root.display().to_string(),
        worker_id = cfg.worker_id.as_deref().unwrap_or("(unregistered)"),
        "studio-worker booting"
    );
}

pub fn show_config(config_path: Option<&str>) -> Result<()> {
    let (cfg, path) = config::load(config_path)?;
    println!("# {}", path.display());
    print!("{}", toml::to_string_pretty(&cfg)?);
    Ok(())
}

pub async fn check_update(config_path: Option<&str>) -> Result<()> {
    let (cfg, _) = config::load(config_path)?;
    let current = semver::Version::parse(AGENT_VERSION)
        .map_err(|e| anyhow!("invalid current version {AGENT_VERSION}: {e}"))?;
    let outcome = tokio::task::spawn_blocking(move || {
        update::check(&cfg.auto_update_feed, &current, cfg.auto_update_prerelease)
    })
    .await??;
    println!("{}", format_check_outcome(&outcome));
    Ok(())
}

pub fn format_check_outcome(outcome: &update::CheckOutcome) -> String {
    match outcome {
        update::CheckOutcome::UpToDate { current } => format!("up to date: {current}"),
        update::CheckOutcome::NewerAvailable { current, latest } => {
            format!("update available: {current} -> {latest}")
        }
    }
}

// ---------------------------------------------------------------------------
// Long-running run loop
// ---------------------------------------------------------------------------

pub async fn run(config_path: Option<&str>) -> Result<()> {
    let (cfg, path) = config::load(config_path)?;
    // One daemon per config directory: a second one would fight the first
    // over the local API port and the studio session.
    let _lock = match crate::daemon_lock::acquire(&path)? {
        crate::daemon_lock::Acquired::Mine(lock) => lock,
        crate::daemon_lock::Acquired::HeldElsewhere => return Ok(()),
    };
    log_startup_banner(&cfg, &path);
    // The scope takes the configured ceiling (a hand edit since the last start included), then
    // the log says what holds this process.
    let ceiling = crate::memory_ceiling::MemoryCeiling::from_config(&cfg);
    crate::memory_ceiling::reconcile(ceiling);
    crate::memory_ceiling::log_effective(ceiling);
    // A tray-started daemon writes to daemon.log; nothing else rotates it.
    crate::log_trim::spawn(crate::daemon_link::daemon_log_path(&path));

    let mut control = crate::control::DaemonControl::new(
        config::shared(cfg),
        path,
        sys::detect_vram_gb().unwrap_or(0.0),
    );
    let busy = Arc::new(AtomicBool::new(false));
    let logs: Arc<Mutex<Vec<LogEntry>>> = Arc::new(Mutex::new(Vec::new()));
    let observers = WorkerObservers {
        gpu_pool: crate::gpu_slot::GpuPool::of_this_machine(),
        ..WorkerObservers::with_global_worker_log()
    };
    *observers.config_path.lock() = Some(control.config_path.clone());
    observers
        .job_tally
        .replace(crate::job_tally::JobTally::load_for_serving(
            config::job_tally_path_for(&control.config_path),
        ));
    let presence_cfg = control.cfg.clone();
    let presence_monitor = crate::presence::spawn_monitor(
        observers.user_presence.clone(),
        control.stop.clone(),
        move |presence| {
            // Only when idle: the person came back, so the warm models' memory goes back
            // to them (docs/runtime/model-lifecycle.md#warm-models).
            if crate::presence::holds_back(presence_cfg.lock().only_when_idle, Some(presence)) {
                crate::engine::warm::evict_started("presence");
            }
        },
    );
    let keeper = crate::lending::keeper::start(&mut control, &observers);
    // A tray UI that vanished (crashed, killed, lost with its session bus) comes back.
    #[cfg(feature = "ui")]
    crate::tray_watchdog::spawn(control.clone());

    let stop_clone = control.stop.clone();
    tokio::spawn(async move {
        let signal = wait_for_shutdown_signal().await;
        request_shutdown(&stop_clone, signal);
    });

    // The local API (and with it the model host and stream listener) starts
    // before the registration gate, so it serves even when the worker is not
    // (yet) registered with a studio.  It shares the one-job gate with the
    // WS session so a local job and a studio job never share the GPU.
    let gate = crate::job_gate::JobGate::from_shared(busy.clone());
    let local_api = spawn_local_api(&control, observers.clone(), gate);

    let outcome = serve_studio(&control, logs, busy, observers, LoopSchedule::default()).await;

    // Shutting down: ensure the local API thread observes `stop` and joins.
    control.stop.store(true, Ordering::SeqCst);
    if let Some(handle) = local_api {
        let _ = handle.join();
    }
    presence_monitor.abort();
    if let Some(keeper) = keeper {
        keeper.settle();
    }
    crate::engine::warm::evict_started("shutdown");
    outcome
}

/// How often the rejection wait checks for a reset or a stop.
pub const REGISTRATION_RESET_POLL: Duration = Duration::from_millis(250);

/// Register with the studio, then run the studio loops.  A rejection does
/// not end the daemon: it keeps serving locally and waits for a
/// registration reset (from the tray UI) or a stop.
pub async fn serve_studio(
    control: &crate::control::DaemonControl,
    logs: Arc<Mutex<Vec<LogEntry>>>,
    busy: Arc<AtomicBool>,
    observers: WorkerObservers,
    schedule: LoopSchedule,
) -> Result<()> {
    loop {
        match ensure_registered(
            &control.cfg,
            &control.config_path,
            &control.registration,
            &control.stop,
        )
        .await
        {
            Ok(RegistrationGate::Stopped) => {
                info!(
                    target: TRACE_TARGET,
                    op = "shutdown",
                    "stopped before registration completed; exiting cleanly"
                );
                return Ok(());
            }
            Ok(RegistrationGate::Ready) => {
                match run_loops(
                    control.cfg.clone(),
                    control.stop.clone(),
                    logs.clone(),
                    busy.clone(),
                    control.paused.clone(),
                    observers.clone(),
                    schedule,
                )
                .await
                {
                    Ok(crate::ws::session::StudioExit::Stopped) => return Ok(()),
                    Ok(crate::ws::session::StudioExit::RegistrationRevoked) => {
                        // The operator deleted this worker while it held
                        // stale credentials.  Clear them locally and fall
                        // back through `ensure_registered` so it lands in
                        // the studio's approval queue again rather than
                        // reconnecting against a row that is gone.
                        tracing::warn!(
                            target: TRACE_TARGET,
                            op = "registration",
                            "studio revoked this worker's registration; asking for approval again"
                        );
                        reset_registration(control)?;
                    }
                    Err(err) => return Err(err),
                }
            }
            Err(err) => {
                tracing::error!(
                    target: TRACE_TARGET,
                    op = "registration",
                    error = %err,
                    "studio registration rejected; the local API keeps serving; \
                     reset the registration from the tray UI to ask again"
                );
                if !wait_for_registration_reset(control).await {
                    return Ok(());
                }
                reset_registration(control)?;
            }
        }
    }
}

/// Wait for a registration reset (`true`) or a stop (`false`).
async fn wait_for_registration_reset(control: &crate::control::DaemonControl) -> bool {
    loop {
        if control.stop.load(Ordering::SeqCst) {
            return false;
        }
        if control.reset_requested.swap(false, Ordering::SeqCst) {
            return true;
        }
        tokio::time::sleep(REGISTRATION_RESET_POLL).await;
    }
}

/// Clear the local registration state, as `register --reset` does.
pub fn clear_registration(cfg: &mut Config) {
    cfg.worker_id = None;
    cfg.auth_token = None;
    cfg.registration_request_id = None;
    cfg.registration_secret = None;
    cfg.install_id = None;
}

/// Clear and persist the registration state so the next tick asks the
/// studio afresh.
fn reset_registration(control: &crate::control::DaemonControl) -> Result<()> {
    let snapshot = {
        let mut cfg = control.cfg.lock();
        clear_registration(&mut cfg);
        cfg.clone()
    };
    config::save(&snapshot, &control.config_path)?;
    *control.registration.lock() = crate::auto_register::RegistrationState::Pristine;
    info!(
        target: TRACE_TARGET,
        op = "registration",
        "registration reset; asking the studio again"
    );
    Ok(())
}

/// Flip the `stop` flag and emit a shutdown breadcrumb so an operator
/// tailing the journal sees a clean stop, mirroring
/// [`log_startup_banner`].  Pulled out of the signal task so the
/// shutdown decision is unit-testable without delivering a real OS
/// signal.  `signal` names whatever woke us (e.g. `"SIGTERM"`).
pub fn request_shutdown(stop: &AtomicBool, signal: &str) {
    let already_stopping = stop.swap(true, Ordering::SeqCst);
    info!(
        target: TRACE_TARGET,
        op = "shutdown",
        signal,
        already_stopping,
        "shutdown signal received; stopping worker gracefully"
    );
}

/// Block until the OS asks the worker to stop, returning the name of
/// the signal that fired.
///
/// On Unix we wait on **both** SIGINT (interactive Ctrl-C) and SIGTERM.
/// SIGTERM is the signal host shutdown, `kill` and a logout deliver by
/// default.  Listening for Ctrl-C alone meant such a stop never reached
/// the graceful path: the WS session was killed mid-`close`, the studio saw an
/// abrupt disconnect, and the final log batch never flushed.  If the
/// SIGTERM handler can't be installed we degrade to Ctrl-C only rather
/// than abort the shutdown task.
///
/// On non-Unix we wait on Ctrl-C, which tokio maps to the console
/// Ctrl-C / close events.
#[cfg_attr(coverage_nightly, coverage(off))]
async fn wait_for_shutdown_signal() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(e) => {
                warn!(
                    target: TRACE_TARGET,
                    op = "shutdown",
                    error = %e,
                    "could not install SIGTERM handler; falling back to Ctrl-C only"
                );
                let _ = tokio::signal::ctrl_c().await;
                return "SIGINT";
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => "SIGINT",
            _ = sigterm.recv() => "SIGTERM",
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        "ctrl-c"
    }
}

/// Outcome of the startup registration gate ([`ensure_registered`]).
///
/// A clean stop signal (Ctrl-C / SIGTERM) that arrives **before** the
/// studio approves the worker is a routine shutdown, not a failure:
/// the pre-approval wait is the normal state of a freshly-installed
/// worker sitting in the studio's approval queue.  Surfacing it as a
/// distinct [`Stopped`](RegistrationGate::Stopped) outcome lets `run`
/// exit 0 — so `systemctl stop` doesn't mark the unit failed — and
/// skip the top-level `tracing::error!` that would otherwise ship a
/// spurious Sentry event on every clean stop of an unapproved worker.
/// An operator *rejection*, by contrast, stays a hard `Err`: it's a
/// terminal state the operator must act on (`register --reset`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationGate {
    /// The worker is registered (already, or just approved); proceed
    /// to open the WS session.
    Ready,
    /// A stop signal arrived before approval; shut down cleanly.
    Stopped,
}

/// Loop auto_register::tick on a 30s cadence until `worker_id` +
/// `auth_token` are populated (Approved → [`RegistrationGate::Ready`]),
/// a stop signal arrives (→ [`RegistrationGate::Stopped`]), or the
/// operator rejects the worker (→ `Err` with recovery guidance).
pub async fn ensure_registered(
    cfg: &SharedConfig,
    path: &std::path::Path,
    registration: &crate::auto_register::SharedRegistration,
    stop: &Arc<AtomicBool>,
) -> Result<RegistrationGate> {
    use std::time::Duration;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(RegistrationGate::Stopped);
        }
        {
            let snap = cfg.lock();
            if snap.worker_id.is_some() && snap.auth_token.is_some() {
                return Ok(RegistrationGate::Ready);
            }
        }
        let state = crate::auto_register::tick(cfg, path, registration).await;
        match state {
            crate::auto_register::RegistrationState::Approved => {
                return Ok(RegistrationGate::Ready)
            }
            crate::auto_register::RegistrationState::Rejected { reason } => {
                return Err(anyhow!(
                    "registration rejected by the studio operator: {reason}.  \
                     Run `studio-worker register --reset` to clear local state \
                     and submit a fresh request."
                ));
            }
            _ => {}
        }
        // Sleep with a fast-cancel on stop.
        for _ in 0..30 {
            if stop.load(Ordering::SeqCst) {
                return Ok(RegistrationGate::Stopped);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

/// Spawn the WS session + auto-updater, wait for them.  Pulled out of
/// `run` so tests can drive with a different schedule.
///
/// `paused` is the runtime-only Pause / Resume toggle the UI flips.
/// When set, the WS session advertises `auto_enabled = false` in
/// heartbeats and refuses new job offers without restarting the
/// session.
pub async fn run_loops(
    cfg: SharedConfig,
    stop: Arc<AtomicBool>,
    logs: Arc<Mutex<Vec<LogEntry>>>,
    busy: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    observers: WorkerObservers,
    schedule: LoopSchedule,
) -> Result<crate::ws::session::StudioExit> {
    let session = crate::ws::session::spawn_ws_session(
        cfg.clone(),
        stop.clone(),
        logs.clone(),
        busy.clone(),
        paused.clone(),
        observers.clone(),
        schedule.ws_session,
    );
    let auto_updater = spawn_auto_updater(
        cfg.clone(),
        stop.clone(),
        logs.clone(),
        busy.clone(),
        UpdateDrain::new(observers.update_pending.clone())
            .with_lent_jobs(observers.lent_jobs.clone()),
        schedule,
    );
    // The session owns the daemon's reason to run: once it ends (stop,
    // auth failure, or a revoked registration) the auto-updater must not
    // keep the join — and with it `serve_studio` — alive past it.
    let session_result = session.await;
    auto_updater.abort();
    session_result
}

/// Default port for the always-on local image API. Override with
/// `STUDIO_WORKER_LOCAL_API_PORT`.
pub const DEFAULT_LOCAL_API_PORT: u16 = 4787;

/// Resolve the local API port: a valid `STUDIO_WORKER_LOCAL_API_PORT`
/// env value wins, then the config's `local_api_port`, then the
/// built-in default.  An *invalid* env value used to be silently
/// ignored; now it warn-logs what it fell back to so a typo'd unit
/// file can't quietly move the API.  Pure so every branch is
/// unit-testable.
pub fn resolve_local_api_port(env_value: Option<&str>, cfg_port: Option<u16>) -> u16 {
    resolve_port(
        "STUDIO_WORKER_LOCAL_API_PORT",
        env_value,
        cfg_port,
        DEFAULT_LOCAL_API_PORT,
    )
}

/// The LAN stream listener's port: `STUDIO_WORKER_STREAM_PORT`, else the
/// config's `stream_port`, else [`crate::stt_stream::server::DEFAULT_STREAM_PORT`].
pub fn resolve_stream_port(env_value: Option<&str>, cfg_port: Option<u16>) -> u16 {
    resolve_port(
        "STUDIO_WORKER_STREAM_PORT",
        env_value,
        cfg_port,
        crate::stt_stream::server::DEFAULT_STREAM_PORT,
    )
}

/// Env beats config beats default; an invalid env value falls back, logged.
fn resolve_port(
    env_name: &str,
    env_value: Option<&str>,
    cfg_port: Option<u16>,
    default: u16,
) -> u16 {
    let fallback = cfg_port.unwrap_or(default);
    match env_value {
        Some(raw) => match raw.parse::<u16>() {
            Ok(port) => port,
            Err(_) => {
                warn!(
                    target: "studio_worker::local_api",
                    op = "resolve_port",
                    invalid = raw,
                    fallback,
                    "{env_name} is not a valid port; falling back"
                );
                fallback
            }
        },
        None => fallback,
    }
}

/// Ensure the per-install local API bearer token exists, minting and
/// persisting one on first launch.  A failed persist is warn-logged
/// but non-fatal: the in-memory token still guards this session and
/// the discovery file still tells clients what it is.
pub fn ensure_local_api_token(cfg: &SharedConfig, config_path: &std::path::Path) -> String {
    let mut snap = cfg.lock();
    if let Some(token) = snap.local_api_token.clone() {
        return token;
    }
    let token = crate::secrets::new_secret_hex();
    snap.local_api_token = Some(token.clone());
    let snapshot = snap.clone();
    drop(snap);
    if let Err(e) = config::save(&snapshot, config_path) {
        warn!(
            target: "studio_worker::local_api",
            op = "ensure_token",
            config_path = %config_path.display(),
            error = %e,
            "failed to persist the local api token; a fresh one will be minted next launch"
        );
    }
    token
}

/// Bind the LAN streaming speech listener (TLS, with the certificate kept
/// beside the config) and serve it on its own thread.  A certificate that
/// cannot be loaded or made, or a failed bind, is logged and leaves no
/// endpoint, so stream-token requests answer `stream_listener_down`
/// instead of pointing nowhere.
#[cfg_attr(coverage_nightly, coverage(off))]
fn spawn_stream_listener(
    cfg: &SharedConfig,
    config_path: &std::path::Path,
    services: &crate::local_api::ModelServices,
    observers: &WorkerObservers,
    stop: Arc<AtomicBool>,
) {
    let port = resolve_stream_port(
        std::env::var("STUDIO_WORKER_STREAM_PORT").ok().as_deref(),
        cfg.lock().stream_port,
    );
    let addr = format!("0.0.0.0:{port}");
    let cert_dir = crate::stt_stream::tls::dir_for(config_path);
    let cert = match crate::stt_stream::tls::StreamCertificate::load_or_create(&cert_dir) {
        Ok(cert) => cert,
        Err(err) => {
            tracing::warn!(
                target: "studio_worker::stt_stream",
                dir = %cert_dir.display(),
                error = %err,
                "stream certificate unavailable; streaming speech is unavailable"
            );
            return;
        }
    };
    match crate::stt_stream::server::StreamServer::bind(
        &addr,
        &cert,
        services.host.clone(),
        services.tokens.clone(),
        observers.clone(),
    )
    .map(|server| match &services.voice_samples {
        Some(store) => server.with_voice_samples(services.voice_tokens.clone(), store.clone()),
        None => server,
    }) {
        Ok(server) => {
            let endpoint = server.endpoint();
            tracing::info!(target: "studio_worker::stt_stream", addr = %server.local_addr(), cert_sha256 = %endpoint.cert_sha256, "stream listener listening (wss)");
            *services.stream_endpoint.write() = Some(endpoint);
            std::thread::spawn(move || server.serve(&stop));
        }
        Err(err) => tracing::warn!(
            target: "studio_worker::stt_stream",
            %addr,
            error = %err,
            "stream listener could not bind; streaming speech is unavailable"
        ),
    }
}

/// Build the engine + catalog and start the local image API server on a
/// background thread. Returns the thread handle, or `None` when it could not
/// start (logged, non-fatal — the studio session keeps running).
pub fn spawn_local_api(
    control: &crate::control::DaemonControl,
    observers: WorkerObservers,
    gate: crate::job_gate::JobGate,
) -> Option<std::thread::JoinHandle<()>> {
    let cfg = control.cfg.clone();
    let config_path = control.config_path.as_path();
    let stop = control.stop.clone();
    let engine: Arc<dyn crate::engine::Engine> = match crate::engine::build(&cfg.lock()) {
        Ok(engine) => engine.into(),
        Err(err) => {
            tracing::warn!(target: "studio_worker::local_api", error = %err, "local api: engine build failed");
            return None;
        }
    };

    // `load_for_serving` quarantines corrupt files and drops the save
    // path when the file is unreadable, so a later `POST /models` can
    // never clobber a catalog the worker couldn't read.  The loaded
    // catalog is published into the observers so the WS session can
    // mirror studio-offered models into the same shared instance.
    let (loaded, catalog_path) =
        crate::catalog::Catalog::load_for_serving(crate::config::catalog_path_for(config_path));
    *observers.catalog.lock() = loaded;
    *observers.catalog_path.lock() = catalog_path.clone();
    let catalog = observers.catalog.clone();

    let token = ensure_local_api_token(&cfg, config_path);
    let port = resolve_local_api_port(
        std::env::var("STUDIO_WORKER_LOCAL_API_PORT")
            .ok()
            .as_deref(),
        cfg.lock().local_api_port,
    );

    let models_root = Some(cfg.lock().models_root.clone());
    let host = crate::host::ModelHost::new(
        catalog.clone(),
        Arc::new(crate::loaders::Loaders::new(cfg.lock().models_root.clone())),
        Arc::new(crate::admission::SystemProbe),
        crate::residency::Residency::load_for_serving(crate::config::residency_path_for(
            config_path,
        )),
    );
    *observers.model_host.lock() = Some(host.clone());
    let mut services = crate::local_api::ModelServices::new(host.clone());
    let voice_samples = crate::voice_samples::store::dir_for(config_path)
        .map(crate::voice_samples::VoiceSamples::new);
    if let Some(store) = &voice_samples {
        services = services.with_voice_samples(store.clone());
    }
    spawn_stream_listener(&cfg, config_path, &services, &observers, stop.clone());
    let mut wake_words = crate::wake_word::WakeWords::new(
        cfg.lock().models_root.clone(),
        observers.clone(),
        gate.clone(),
    );
    if let Some(store) = voice_samples {
        wake_words = wake_words.with_voice_samples(store);
    }
    let api = crate::local_api::LocalApi::bind(
        &format!("127.0.0.1:{port}"),
        engine.clone(),
        catalog.clone(),
        catalog_path.clone(),
        observers.clone(),
        token.clone(),
        gate.clone(),
        models_root.clone(),
        services.clone(),
    )
    .or_else(|_| {
        crate::local_api::LocalApi::bind(
            "127.0.0.1:0",
            engine,
            catalog,
            catalog_path,
            observers.clone(),
            token.clone(),
            gate.clone(),
            models_root,
            services.clone(),
        )
    });

    let api = match api {
        Ok(api) => api
            .with_control(control.clone())
            .with_wake_words(wake_words),
        Err(err) => {
            tracing::warn!(target: "studio_worker::local_api", error = %err, "local api: bind failed");
            return None;
        }
    };

    // One-shot GPU-runtime preflight at startup so a missing Vulkan
    // loader shows up in the UI + /healthz immediately, instead of
    // only when the first image job crashes sd-cli.
    set_gpu_runtime_status(
        &observers,
        crate::engine::sd_provision::vulkan_runtime_status(),
    );

    // Bring back the models the operator left loaded.
    host.restore_residents();

    let url = api.url();
    *observers.local_api_url.lock() = Some(url.clone());
    tracing::info!(target: "studio_worker::local_api", url = %url, "local image API listening");

    // Publish URL + token for local clients; removed again after the
    // serve loop exits so a stale file can't point at a dead port.
    let discovery_path = crate::config::local_api_discovery_path_for(config_path);
    if let Some(path) = &discovery_path {
        if let Err(e) = crate::local_api::write_discovery_file(path, &url, &token) {
            tracing::warn!(
                target: "studio_worker::local_api",
                error = %e,
                path = %path.display(),
                "failed to write the local api discovery file"
            );
        }
    }

    Some(std::thread::spawn(move || {
        api.serve(&stop);
        if let Some(path) = &discovery_path {
            crate::local_api::remove_discovery_file(path);
        }
    }))
}

// ---------------------------------------------------------------------------
// Per-tick helpers — pure async fns, easy to drive from unit tests.
// ---------------------------------------------------------------------------

// (The old per-tick HTTP helpers — heartbeat_tick, claim_tick, log_shipper_tick,
//  run_job, ClaimOutcome — lived here.  They are gone with the WS migration.
//  See `ws::session::spawn_ws_session` for the replacement that runs the
//  whole session in one connected loop.)

/// What the auto-updater decided this tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoUpdateDecision {
    /// Auto-update is turned off — do nothing.
    Disabled,
    /// A newer version waited for the running job longer than the drain limit; the next check
    /// tries again.
    SkippedBusy,
    /// Local version is already the latest.
    UpToDate,
    /// Check failed (network etc.) — leave a log entry, try again later.
    CheckError(String),
    /// A newer version was applied successfully.  Caller should restart.
    Updated,
    /// A newer version was found but the install failed.
    UpdateError(String),
}

/// How an update found while a job runs waits for it (docs/runtime/daemon-and-tray.md, "Auto-update").
/// While `pending` is set, the WS session turns new offers away as `busy` and the keeper of lending
/// takes no job, so what runs is the last before the install.
#[derive(Clone)]
pub struct UpdateDrain {
    pub pending: Arc<AtomicBool>,
    /// Lent jobs run, or may start at any moment.
    pub lent_jobs: Arc<AtomicBool>,
    /// How often the free job slot is tried while waiting.
    pub poll: Duration,
    /// How long to wait for the running job before giving up until the next check.
    pub limit: Duration,
}

/// A job slot tried every 5 s.  Safe range 1..=30 s.
pub const UPDATE_DRAIN_POLL: Duration = Duration::from_secs(5);
/// Longer than a studio job takes (image jobs end within minutes; a clue batch within 20); past it
/// the update gives up until the next check.  Safe range 10..=60 min.
pub const UPDATE_DRAIN_LIMIT: Duration = Duration::from_secs(30 * 60);

impl UpdateDrain {
    pub fn new(pending: Arc<AtomicBool>) -> Self {
        Self {
            pending,
            lent_jobs: Arc::default(),
            poll: UPDATE_DRAIN_POLL,
            limit: UPDATE_DRAIN_LIMIT,
        }
    }

    pub fn with_lent_jobs(self, lent_jobs: Arc<AtomicBool>) -> Self {
        Self { lent_jobs, ..self }
    }

    pub fn with_timing(self, poll: Duration, limit: Duration) -> Self {
        Self {
            poll,
            limit,
            ..self
        }
    }

    /// The job slot, when no lent job runs either.
    fn free_slot(
        &self,
        gate: &crate::job_gate::JobGate,
    ) -> Option<crate::job_gate::JobReservation> {
        if self.lent_jobs.load(Ordering::SeqCst) {
            return None;
        }
        gate.try_reserve()
    }

    /// The job slot once the running jobs end; `None` past the limit.
    fn wait_for_slot(
        &self,
        gate: &crate::job_gate::JobGate,
    ) -> Option<crate::job_gate::JobReservation> {
        let started = std::time::Instant::now();
        loop {
            if let Some(slot) = self.free_slot(gate) {
                return Some(slot);
            }
            if started.elapsed() >= self.limit {
                return None;
            }
            std::thread::sleep(self.poll);
        }
    }
}

pub async fn auto_update_tick(
    cfg: &Config,
    gate: &crate::job_gate::JobGate,
    drain: &UpdateDrain,
    logs: &Arc<Mutex<Vec<LogEntry>>>,
) -> AutoUpdateDecision {
    if !cfg.auto_update_enabled {
        return AutoUpdateDecision::Disabled;
    }
    // A running job never skips the check (PCWebber, busy all day, stayed on an old version): only
    // the install waits for the job to end.
    let waiting = drain.clone();
    let feed = cfg.auto_update_feed.clone();
    let prerelease = cfg.auto_update_prerelease;
    let logs_for_task = logs.clone();
    let gate = gate.clone();
    let outcome = tokio::task::spawn_blocking(move || -> Result<AutoUpdateDecision> {
        let current = semver::Version::parse(AGENT_VERSION)
            .map_err(|e| anyhow!("invalid AGENT_VERSION {AGENT_VERSION}: {e}"))?;
        match update::check(&feed, &current, prerelease) {
            Ok(update::CheckOutcome::UpToDate { current }) => {
                push_log(
                    &logs_for_task,
                    "info",
                    "auto-update",
                    &format!("up to date at {current}"),
                    None,
                );
                Ok(AutoUpdateDecision::UpToDate)
            }
            Ok(update::CheckOutcome::NewerAvailable { current, latest }) => {
                // Reserve the one-job slot *before* touching the installer, so an offer arriving
                // mid-install is rejected as busy (the WS session shares this gate) and
                // `restart_self` can never kill an in-flight job.  A running job is waited for, with
                // new offers turned away meanwhile.
                waiting.pending.store(true, Ordering::SeqCst);
                let reservation = match waiting.free_slot(&gate) {
                    Some(slot) => Some(slot),
                    None => {
                        push_log(
                            &logs_for_task,
                            "info",
                            "auto-update",
                            &format!(
                                "update {current} -> {latest} waits for the running job to end; \
                                 new offers are turned away until then (at most {} min)",
                                waiting.limit.as_secs() / 60
                            ),
                            None,
                        );
                        waiting.wait_for_slot(&gate)
                    }
                };
                let Some(_reservation) = reservation else {
                    push_log(
                        &logs_for_task,
                        "warn",
                        "auto-update",
                        &format!(
                            "update {current} -> {latest} gave up waiting for the running job after \
                             {} min; offers flow again, and the next check tries again",
                            waiting.limit.as_secs() / 60
                        ),
                        None,
                    );
                    return Ok(AutoUpdateDecision::SkippedBusy);
                };
                push_log(
                    &logs_for_task,
                    "info",
                    "auto-update",
                    &format!("update available {current} -> {latest}; applying"),
                    None,
                );
                match update::apply(&feed, &latest) {
                    Ok(()) => {
                        push_log(
                            &logs_for_task,
                            "info",
                            "auto-update",
                            "binary replaced; restart pending",
                            None,
                        );
                        Ok(AutoUpdateDecision::Updated)
                    }
                    Err(e) => {
                        push_log(
                            &logs_for_task,
                            "error",
                            "auto-update",
                            // "update blocked by the OS: …" when the OS refused the swap.
                            &crate::self_install::describe_failure(&e),
                            None,
                        );
                        Ok(AutoUpdateDecision::UpdateError(e.to_string()))
                    }
                }
            }
            Err(e) => {
                push_log(
                    &logs_for_task,
                    "warn",
                    "auto-update",
                    &format!("check failed: {e}"),
                    None,
                );
                Ok(AutoUpdateDecision::CheckError(e.to_string()))
            }
        }
    })
    .await;
    let decision = match outcome {
        Ok(Ok(decision)) => decision,
        Ok(Err(e)) => AutoUpdateDecision::CheckError(e.to_string()),
        Err(e) => AutoUpdateDecision::CheckError(e.to_string()),
    };
    // A worker that was updated takes nothing more: it is about to start again.
    if decision != AutoUpdateDecision::Updated {
        drain.pending.store(false, Ordering::SeqCst);
    }
    decision
}

// ---------------------------------------------------------------------------
// Long-running task wrappers — they exist solely to call the ticks in a
// loop on a schedule.  All real logic lives in the ticks.
// ---------------------------------------------------------------------------

// (`spawn_heartbeat`, `spawn_claim_loop`, `spawn_log_shipper`, and
//  `next_delay_for` lived here.  Their behaviour is now carried by the
//  WS-driven tasks in `ws::session`.)

/// Sleep up to `total`, re-checking `stop` every `tick` and returning
/// the instant a shutdown is requested.  Keeps long idle waits (the
/// auto-update tick here, reconnect backoff in the WS session)
/// responsive to SIGTERM / SIGINT without busy-looping.  Shared by the
/// runtime auto-updater and `ws::session`.
pub(crate) async fn wait_with_stop(total: Duration, stop: &Arc<AtomicBool>, tick: Duration) {
    let mut elapsed = Duration::ZERO;
    while elapsed < total {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let next = tick.min(total - elapsed);
        tokio::time::sleep(next).await;
        elapsed += next;
    }
}

pub fn spawn_auto_updater(
    cfg: SharedConfig,
    stop: Arc<AtomicBool>,
    logs: Arc<Mutex<Vec<LogEntry>>>,
    busy: Arc<AtomicBool>,
    drain: UpdateDrain,
    schedule: LoopSchedule,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut elapsed = Duration::from_secs(0);
        while !stop.load(Ordering::SeqCst) {
            // Stop-aware idle wait: a shutdown signal during this window
            // wakes the loop within `schedule.shutdown_tick` instead of
            // leaving `run_loops`' join() blocked for a full
            // `auto_update_tick`.
            wait_with_stop(schedule.auto_update_tick, &stop, schedule.shutdown_tick).await;
            if stop.load(Ordering::SeqCst) {
                break;
            }
            elapsed += schedule.auto_update_tick;
            let snapshot = cfg.lock().clone();
            if elapsed < Duration::from_secs(snapshot.auto_update_interval_secs) {
                continue;
            }
            elapsed = Duration::from_secs(0);
            let gate = crate::job_gate::JobGate::from_shared(busy.clone());
            let decision = auto_update_tick(&snapshot, &gate, &drain, &logs).await;
            if matches!(decision, AutoUpdateDecision::Updated) {
                stop.store(true, Ordering::SeqCst);
                update::restart_self();
            }
        }
    })
}

// (`run_job` lived here.  See `ws::session::run_offered_job` for the
//  WS-driven replacement.)

pub fn prompt_for(task: &Task) -> String {
    match task {
        Task::Image(p) => p.prompt.clone(),
        Task::Llm(p) => p
            .messages
            .last()
            .map(|m| m.content.clone())
            .unwrap_or_default(),
        Task::AudioStt(p) => p.input_url.clone(),
        Task::AudioTts(p) => p.text.clone(),
        Task::Video(p) => p.prompt.clone(),
        // A mesh job has no words: its picture is the input, and its URL (a capability, or a
        // data URL of megabytes) is never a prompt.
        Task::Mesh(_) => String::new(),
        // An svg job has no words either: its picture is its input.
        Task::Svg(_) => String::new(),
        // A conversion names what it converts.
        Task::ModelConvert(p) => format!("{} {}", p.source, p.file),
        Task::Sound(p) => p.prompt.clone(),
        Task::Music(p) => p.caption.clone(),
    }
}

/// Whether a failed job would fail again on any worker: an unsupported kind, an unreadable picture, a
/// torch run that cannot succeed as configured.  The studio does not retry it (`retryable: false`).
pub fn is_permanent_failure(e: &anyhow::Error) -> bool {
    // Typed check first — survives context wrapping and rewording.
    // The string check remains as a fallback for error paths that
    // haven't migrated to `engine::UnsupportedTask` yet.
    e.chain().any(|cause| {
        cause
            .downcast_ref::<crate::engine::UnsupportedTask>()
            .is_some()
            || cause
                .downcast_ref::<crate::vision::ImageRefusal>()
                .is_some()
            || cause
                .downcast_ref::<crate::job_input::JobInputError>()
                .is_some_and(crate::job_input::JobInputError::is_permanent)
            || cause.downcast_ref::<crate::sound::Refusal>().is_some()
            || cause.downcast_ref::<crate::music::Refusal>().is_some()
            || cause
                .downcast_ref::<crate::task_limits::TooMuch>()
                .is_some()
            || cause
                .downcast_ref::<crate::engine::options::OptionRefusal>()
                .is_some()
            || cause
                .downcast_ref::<crate::engine::torch::TorchError>()
                .is_some_and(crate::engine::torch::TorchError::is_permanent)
            || cause
                .downcast_ref::<crate::engine::convert::ConvertError>()
                .is_some_and(crate::engine::convert::ConvertError::is_permanent)
            || cause
                .downcast_ref::<crate::llama_process::LlamaProcessError>()
                .is_some_and(crate::llama_process::LlamaProcessError::is_permanent)
    }) || e.to_string().contains("cannot serve")
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub fn build_capabilities(cfg: &Config, engine: &dyn Engine) -> WorkerCapabilities {
    build_capabilities_with(cfg, engine, true, None)
}

/// What this worker announces to the studio beyond its engines: which kinds, and the models the
/// operator switched on for the kinds behind the switch.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Announced {
    /// The studio's kinds, less any kind behind the operator's switch
    /// ([`TaskKind::needs_operator_switch`]) with none of its models switched on.
    pub kinds: Vec<TaskKind>,
    /// The ids of the models switched on for those kinds, by kind: announced beside the engine's
    /// own model names, so a flip of the switch changes what the studio sees at once.
    pub switched_on: Vec<(TaskKind, String)>,
}

/// [`Announced`] from the operator's catalogue.
pub fn announced(catalog: &crate::catalog::Catalog) -> Announced {
    let switched_on: Vec<(TaskKind, String)> = catalog
        .list()
        .iter()
        .filter(|m| m.kind.needs_operator_switch() && catalog.switched_on_by_operator(&m.id))
        .map(|m| (m.kind, m.id.clone()))
        .collect();
    let kinds = TaskKind::STUDIO
        .into_iter()
        .filter(|k| !k.needs_operator_switch() || switched_on.iter().any(|(on, _)| on == k))
        .collect();
    Announced { kinds, switched_on }
}

/// Same as [`build_capabilities`] but lets the caller drive
/// `auto_enabled` from a runtime pause flag (the UI's Pause/Resume
/// button).  The persisted [`Config`] no longer carries that bit —
/// it's an in-process toggle.  `presence` is the latest
/// [`crate::presence`] sample (`None` while unknown).  Announces no kind behind the operator's
/// switch: the session uses [`build_capabilities_announcing`] with the live catalogue.
pub fn build_capabilities_with(
    cfg: &Config,
    engine: &dyn Engine,
    auto_enabled: bool,
    presence: Option<crate::presence::UserPresence>,
) -> WorkerCapabilities {
    let announcing = announced(&crate::catalog::Catalog::default());
    build_capabilities_announcing(cfg, engine, auto_enabled, presence, &announcing)
}

/// [`build_capabilities_with`] announcing only `announcing.kinds` and the engines serving them, with
/// the switched-on models beside each kind's own.
pub fn build_capabilities_announcing(
    cfg: &Config,
    engine: &dyn Engine,
    auto_enabled: bool,
    presence: Option<crate::presence::UserPresence>,
    announcing: &Announced,
) -> WorkerCapabilities {
    let vram = sys::detect_vram_gb().unwrap_or(0.0);
    let kinds = announcing.kinds.as_slice();
    let mut caps = engine.capabilities().only(kinds);
    for (kind, id) in &announcing.switched_on {
        if let Some(models) = caps.supported_models_per_kind.get_mut(kind) {
            if !models.contains(id) {
                models.push(id.clone());
            }
        }
    }
    let supported_models_per_kind = caps.supported_models_per_kind.clone();
    let task_kinds = caps.kinds();
    // Legacy `supported_models` is a flat list across all kinds so the
    // studio API's claim filter (which only knows about this field) can
    // match jobs of any modality this worker can serve.
    let supported_models = {
        let mut all = caps.flat_models();
        all.sort();
        all.dedup();
        all
    };

    WorkerCapabilities {
        machine_name: sys::machine_name(),
        username: sys::username(),
        agent_version: AGENT_VERSION.to_string(),
        engine: engine.name().to_string(),
        vram_total_gb: vram,
        vram_threshold_gb: cfg.vram_threshold_gb,
        auto_enabled,
        // The tray UI's login entry exists while `auto_start` is on; a build
        // without the UI has no login entry.
        auto_start: cfg!(feature = "ui") && cfg.auto_start,
        auto_update: cfg.auto_update_enabled,
        start_minimised: cfg.start_minimised,
        only_when_idle: cfg.only_when_idle,
        user_presence: presence,
        supported_models,
        task_inputs: crate::types::task_inputs(&task_kinds),
        task_kinds,
        supported_models_per_kind,
        model_engines: engine.model_engines_serving(kinds),
        machine_id: crate::machine_id::machine_id(),
    }
}

/// One-line, operator-facing summary of what this worker advertises to
/// the studio on the WS handshake.  Logged once per session attempt so
/// the worker's own logs (and the studio's shipped-log view) record
/// exactly which task kinds, models, and VRAM budget were offered — the
/// missing complement to [`log_startup_banner`], which only covers the
/// loaded config.  Without it, an operator chasing "why won't my worker
/// claim image jobs" has no record of what the worker told the studio
/// it could do.  Pure so the formatting is unit-tested without a live
/// session.
pub fn summarize_capabilities(caps: &WorkerCapabilities) -> String {
    let kinds = caps
        .task_kinds
        .iter()
        .map(|k| k.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    // The studio's spelling (`sd-cpp`), as the handshake carries it.
    let model_engines = caps
        .model_engines
        .iter()
        .filter_map(|e| serde_json::to_value(e).ok())
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "advertising engine={}, vram={:.1}/{:.1}GB threshold, auto_enabled={}, \
         only_when_idle={}, user_presence={}, kinds=[{}], model_engines=[{}], {} model(s)=[{}]",
        caps.engine,
        caps.vram_total_gb,
        caps.vram_threshold_gb,
        caps.auto_enabled,
        caps.only_when_idle,
        caps.user_presence.map_or("unknown", |p| p.as_str()),
        kinds,
        model_engines,
        caps.supported_models.len(),
        caps.supported_models.join(", "),
    )
}

/// Operator-facing warning when the configured VRAM threshold exceeds
/// the GPU VRAM the worker actually detected.
///
/// The studio matches jobs to a worker purely by its advertised
/// `vram_threshold_gb`, so a threshold set above the card's real
/// capacity — e.g. the default 12 GB on an 8 GB consumer GPU — makes the
/// worker accept jobs its GPU can't fit: they load, exhaust VRAM, and
/// fail with an OOM the operator then has to trace back to a config
/// value.  Surfacing it on the handshake (one line next to the
/// capability summary) turns a silent OOM-on-claim into an actionable
/// "lower your threshold" breadcrumb.
///
/// Only fires when the VRAM probe returned a real positive total: a
/// detected 0 GB means the probe failed (no `nvidia-smi` / sysfs tree,
/// or a non-NVIDIA GPU we can't size), where the threshold is the only
/// capacity signal we have and second-guessing it would be wrong.  The
/// boundary is strict (`threshold > total`), so a threshold that exactly
/// matches the card stays silent.  Pure so the wording + boundary are
/// unit-tested without a live GPU.
pub fn vram_threshold_warning(caps: &WorkerCapabilities) -> Option<String> {
    if caps.vram_total_gb > 0.0 && caps.vram_threshold_gb > caps.vram_total_gb {
        Some(format!(
            "configured VRAM threshold {:.1}GB exceeds detected GPU VRAM {:.1}GB; \
             the studio may offer jobs larger than this card can fit and they will \
             OOM on load — lower vram_threshold_gb to at or below {:.1}GB",
            caps.vram_threshold_gb, caps.vram_total_gb, caps.vram_total_gb
        ))
    } else {
        None
    }
}

pub fn push_log(
    logs: &Arc<Mutex<Vec<LogEntry>>>,
    level: &str,
    category: &str,
    message: &str,
    job_id: Option<String>,
) {
    push_log_with_observers(logs, None, level, category, message, job_id);
}

/// Same as [`push_log`] but also appends to
/// [`WorkerObservers::recent_logs`] so the UI's Logs page keeps a
/// rolling display window.  The WS session uses this variant so
/// operators don't see the Logs page blank out every second when the
/// shipping queue gets drained.
pub fn push_log_with_observers(
    logs: &Arc<Mutex<Vec<LogEntry>>>,
    observers: Option<&WorkerObservers>,
    level: &str,
    category: &str,
    message: &str,
    job_id: Option<String>,
) {
    let entry = LogEntry {
        ts: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        level: level.to_string(),
        category: category.to_string(),
        message: message.to_string(),
        job_id,
    };
    // Carry the job id as a structured field so operators can pivot
    // shipped studio logs / Sentry breadcrumbs on it. `Option<&str>`
    // only records the field when `Some`, so jobless breadcrumbs stay
    // free of a noisy empty `job_id`.
    let job_id = entry.job_id.as_deref();
    if level == "error" {
        tracing::error!(target: "studio_worker", job_id, "[{category}] {message}");
    } else if level == "warn" {
        tracing::warn!(target: "studio_worker", job_id, "[{category}] {message}");
    } else {
        info!(target: "studio_worker", job_id, "[{category}] {message}");
    }
    {
        let mut queue = logs.lock();
        if queue.len() >= LOG_SHIP_QUEUE_CAP {
            // +1 for the entry below, +1 for the drop marker.
            let overflow = queue.len() + 2 - LOG_SHIP_QUEUE_CAP;
            queue.drain(0..overflow);
            queue.push(LogEntry {
                ts: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
                level: "warn".to_string(),
                category: "logs".to_string(),
                message: format!(
                    "ship queue full ({LOG_SHIP_QUEUE_CAP} entries); dropped {overflow} oldest"
                ),
                job_id: None,
            });
        }
        queue.push(entry.clone());
    }
    if let Some(o) = observers {
        o.worker_log().push(entry);
    }
}

/// Put a drained-but-unsent batch back at the front of the ship queue
/// so it survives for the next session attempt.  Entries that arrived
/// while the batch was in flight stay behind it (newest last).  The
/// combined queue is clipped to [`LOG_SHIP_QUEUE_CAP`], dropping the
/// oldest entries first.
pub fn restore_unshipped(logs: &Arc<Mutex<Vec<LogEntry>>>, mut batch: Vec<LogEntry>) {
    let mut queue = logs.lock();
    batch.append(&mut queue);
    *queue = batch;
    if queue.len() > LOG_SHIP_QUEUE_CAP {
        let overflow = queue.len() - LOG_SHIP_QUEUE_CAP;
        queue.drain(0..overflow);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::engine::SyntheticEngine;

    fn push_messages(observers: &WorkerObservers, count: usize) {
        let logs = Arc::new(Mutex::new(Vec::new()));
        for i in 0..count {
            push_log_with_observers(&logs, Some(observers), "info", "t", &format!("m{i}"), None);
        }
    }

    #[test]
    fn recent_logs_after_answers_only_newer_entries() {
        let observers = WorkerObservers::default();
        push_messages(&observers, 3);
        let (all, newest) = recent_logs_after(&observers, 0);
        assert_eq!((all.len(), newest), (3, 3));
        let (newer, _) = recent_logs_after(&observers, 2);
        assert_eq!(newer.len(), 1);
        assert_eq!(newer[0].message, "m2");
        assert!(recent_logs_after(&observers, 3).0.is_empty());
    }

    #[test]
    fn the_daemons_observers_share_the_global_worker_log() {
        let a = WorkerObservers::with_global_worker_log();
        let b = WorkerObservers::with_global_worker_log();
        assert!(Arc::ptr_eq(&a.recent_logs, &b.recent_logs));
        assert!(!Arc::ptr_eq(
            &a.recent_logs,
            &WorkerObservers::default().recent_logs
        ));
    }

    #[test]
    fn recent_logs_after_a_restart_answers_the_whole_ring() {
        let observers = WorkerObservers::default();
        push_messages(&observers, 2);
        assert_eq!(recent_logs_after(&observers, 99).0.len(), 2);
    }

    #[test]
    fn recent_logs_after_skips_entries_that_left_the_ring() {
        let observers = WorkerObservers::default();
        push_messages(&observers, RECENT_LOGS_CAP + 5);
        let (all, newest) = recent_logs_after(&observers, 0);
        assert_eq!(all.len(), RECENT_LOGS_CAP);
        assert_eq!(all[0].message, "m5");
        assert_eq!(newest, (RECENT_LOGS_CAP + 5) as u64);
    }

    #[test]
    fn is_permanent_failure_detects_typed_unsupported_task() {
        let err: anyhow::Error =
            crate::engine::UnsupportedTask::new("synthetic", TaskKind::Llm).into();
        assert!(is_permanent_failure(&err));
        // The message keeps the legacy operator-facing shape.
        assert!(err.to_string().contains("cannot serve llm"));
    }

    #[test]
    fn is_permanent_failure_survives_context_wrapping() {
        // String sniffing broke as soon as a caller added context (the
        // outer message no longer contains "cannot serve"); the typed
        // downcast searches the whole chain.
        let err = anyhow::Error::from(crate::engine::UnsupportedTask::new(
            "sdcpp",
            TaskKind::AudioTts,
        ))
        .context("dispatching job j-1");
        assert!(is_permanent_failure(&err));
    }

    fn entry(message: &str) -> LogEntry {
        LogEntry {
            ts: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            level: "info".into(),
            category: "test".into(),
            message: message.into(),
            job_id: None,
        }
    }

    #[test]
    fn restore_unshipped_requeues_batch_ahead_of_newer_entries() {
        // A batch the shipper drained but failed to send must survive
        // for the next session, ordered before entries that arrived
        // while it was in flight.
        let logs: Arc<Mutex<Vec<LogEntry>>> = Arc::new(Mutex::new(vec![entry("newer")]));
        restore_unshipped(&logs, vec![entry("batch-1"), entry("batch-2")]);
        let queue = logs.lock();
        let order: Vec<&str> = queue.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(order, vec!["batch-1", "batch-2", "newer"]);
    }

    #[test]
    fn restore_unshipped_respects_the_queue_cap() {
        // Requeueing must never grow the queue past the ship cap; the
        // oldest (front) entries give way so the newest survive.
        let logs: Arc<Mutex<Vec<LogEntry>>> =
            Arc::new(Mutex::new(vec![entry("newest"); LOG_SHIP_QUEUE_CAP]));
        restore_unshipped(&logs, vec![entry("old-batch"); 100]);
        let queue = logs.lock();
        assert_eq!(queue.len(), LOG_SHIP_QUEUE_CAP);
        assert_eq!(
            queue.last().map(|e| e.message.as_str()),
            Some("newest"),
            "newest entries must survive the cap"
        );
    }

    #[test]
    fn ship_queue_is_bounded_and_records_dropped_entries() {
        // The WS shipper only drains while a session is connected; a
        // long approval wait / reconnect backoff must not grow the
        // queue without bound.
        let logs: Arc<Mutex<Vec<LogEntry>>> = Arc::new(Mutex::new(Vec::new()));
        for i in 0..(LOG_SHIP_QUEUE_CAP + 100) {
            push_log_with_observers(&logs, None, "info", "test", &format!("entry {i}"), None);
        }
        let queue = logs.lock();
        assert!(
            queue.len() <= LOG_SHIP_QUEUE_CAP,
            "ship queue exceeded its cap: {}",
            queue.len()
        );
        // The newest entry always survives.
        assert_eq!(
            queue.last().map(|e| e.message.as_str()),
            Some(format!("entry {}", LOG_SHIP_QUEUE_CAP + 99).as_str())
        );
        // Loss is visible: a marker entry names how many were dropped.
        assert!(
            queue
                .iter()
                .any(|e| e.level == "warn" && e.message.contains("dropped")),
            "overflow must leave a visible drop marker"
        );
    }

    #[test]
    fn recent_logs_ring_is_bounded_at_recent_logs_cap() {
        // The observer ring backing the UI Logs page is never drained
        // (unlike the ship queue, which the WS shipper empties every
        // second), so this cap is its only bound.  A regression that
        // dropped the eviction loop would leak memory for the lifetime
        // of a long-running worker; one that flipped `pop_front` for
        // `pop_back` would silently retain the *oldest* entries and show
        // a stale Logs page.  Mirrors `recent_jobs_ring_caps_at_*`.
        let logs: Arc<Mutex<Vec<LogEntry>>> = Arc::new(Mutex::new(Vec::new()));
        let observers = WorkerObservers::default();
        let overflow = 25;
        for i in 0..(RECENT_LOGS_CAP + overflow) {
            push_log_with_observers(
                &logs,
                Some(&observers),
                "info",
                "test",
                &format!("entry {i}"),
                None,
            );
        }
        let ring = observers.recent_logs.lock();
        assert_eq!(
            ring.len(),
            RECENT_LOGS_CAP,
            "the recent-logs ring must cap at RECENT_LOGS_CAP"
        );
        // Newest entries go to the back; the oldest `overflow` entries
        // must have been evicted from the front.
        assert_eq!(
            ring.back().map(|e| e.message.as_str()),
            Some(format!("entry {}", RECENT_LOGS_CAP + overflow - 1).as_str()),
            "the newest entry must survive at the back of the ring"
        );
        assert_eq!(
            ring.front().map(|e| e.message.as_str()),
            Some(format!("entry {overflow}").as_str()),
            "the oldest surviving entry must be entry #overflow (older evicted)"
        );
    }

    #[test]
    fn session_state_summaries_carry_recovery_actions_for_terminal_states() {
        assert!(SessionState::default() == SessionState::WaitingForApproval);
        assert!(SessionState::Connected.summary().contains("connected"));
        assert!(SessionState::Reconnecting { attempt: 3 }
            .summary()
            .contains("attempt 3"));
        // The two terminal states must name the fix so a stranded
        // worker isn't a silent dead end.
        let auth = SessionState::AuthFailed {
            reason: "bad token".into(),
        }
        .summary();
        assert!(auth.contains("register --reset"), "got: {auth}");
        assert!(auth.contains("bad token"));
        assert!(SessionState::Fatal {
            reason: "boom".into()
        }
        .summary()
        .contains("boom"));
    }

    #[test]
    fn set_session_state_updates_the_observer_slot() {
        let observers = WorkerObservers::default();
        assert_eq!(
            *observers.session_state.lock(),
            SessionState::WaitingForApproval
        );
        set_session_state(&observers, SessionState::Connected);
        assert_eq!(*observers.session_state.lock(), SessionState::Connected);
    }

    #[test]
    fn sync_studio_model_mirrors_into_the_shared_catalog_and_persists() {
        use crate::types::{ModelCliDefaults, ModelEngine, ModelSource};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        let observers = WorkerObservers::default();
        *observers.catalog_path.lock() = Some(path.clone());

        let source = ModelSource {
            engine: ModelEngine::Synthetic,
            files: vec![],
            cli_defaults: ModelCliDefaults::default(),
        };
        sync_studio_model(&observers, "studio-llm", TaskKind::Llm, &source);

        // In-memory catalog gained the studio model…
        assert!(observers.catalog.lock().get("studio-llm").is_some());
        assert_eq!(
            observers.catalog.lock().get("studio-llm").unwrap().origin,
            "studio"
        );
        // …and it was persisted to disk.
        let reloaded = crate::catalog::Catalog::load_or_seed(&path).unwrap();
        assert!(reloaded.get("studio-llm").is_some());
    }

    #[test]
    fn sync_studio_model_without_a_path_stays_in_memory_only() {
        use crate::types::{ModelCliDefaults, ModelEngine, ModelSource};
        let observers = WorkerObservers::default();
        // No catalog_path set (unreadable file / None): must not panic,
        // just updates the in-memory catalog.
        let source = ModelSource {
            engine: ModelEngine::Synthetic,
            files: vec![],
            cli_defaults: ModelCliDefaults::default(),
        };
        sync_studio_model(&observers, "m", TaskKind::Image, &source);
        assert!(observers.catalog.lock().get("m").is_some());
    }

    #[test]
    fn set_gpu_runtime_status_records_ok_without_warning() {
        let observers = WorkerObservers::default();
        assert!(observers.gpu_runtime.lock().is_none(), "unprobed at first");
        let out = crate::test_support::capture({
            let observers = observers.clone();
            move || set_gpu_runtime_status(&observers, Ok(()))
        });
        let status = observers.gpu_runtime.lock().clone().unwrap();
        assert!(status.ok);
        assert!(status.detail.contains("available"));
        assert!(
            !out.contains("GPU runtime missing"),
            "the ok path must not warn: {out}"
        );
    }

    #[test]
    fn set_gpu_runtime_status_records_and_warns_the_remedy_when_missing() {
        let observers = WorkerObservers::default();
        let out = crate::test_support::capture({
            let observers = observers.clone();
            move || {
                set_gpu_runtime_status(
                    &observers,
                    Err(anyhow!("Vulkan runtime not available: install libvulkan1")),
                )
            }
        });
        let status = observers.gpu_runtime.lock().clone().unwrap();
        assert!(!status.ok);
        assert!(
            status.detail.contains("libvulkan1"),
            "got: {}",
            status.detail
        );
        assert!(
            out.contains("GPU runtime missing") && out.contains("WARN"),
            "a missing runtime must warn with the remedy: {out}"
        );
    }

    #[test]
    fn capabilities_name_the_model_engines_the_worker_routes_to() {
        let cfg = Config::default();
        let engine = SyntheticEngine::new();
        let cap = build_capabilities(&cfg, &engine);
        assert_eq!(
            cap.model_engines,
            vec![crate::types::ModelEngine::Synthetic]
        );
        assert!(
            summarize_capabilities(&cap).contains("model_engines=[synthetic]"),
            "the handshake log names the engines: {}",
            summarize_capabilities(&cap)
        );
    }

    #[test]
    fn capabilities_advertises_all_synthetic_kinds() {
        let cfg = Config::default();
        let engine = SyntheticEngine::new();
        let cap = build_capabilities(&cfg, &engine);
        assert_eq!(cap.engine, "synthetic");
        let kinds = announced(&crate::catalog::Catalog::default()).kinds;
        assert_eq!(cap.task_kinds, kinds);
        assert!(cap.auto_enabled, "default capability snapshot is unpaused");
        for kind in kinds {
            assert!(cap.supported_models_per_kind.contains_key(&kind));
        }
    }

    /// A kind behind the operator's switch (`sound`, served by the synthetic engine) is not
    /// announced while no model of it is switched on: not as a kind, not as models, not in the
    /// flat model list.
    #[test]
    fn capabilities_leave_out_a_kind_the_operator_has_not_switched_on() {
        let engine = SyntheticEngine::new();
        assert!(engine
            .capabilities()
            .supported_models_per_kind
            .contains_key(&TaskKind::Sound));
        let cap = build_capabilities(&Config::default(), &engine);
        assert!(!cap.task_kinds.contains(&TaskKind::Sound));
        assert!(!cap.supported_models_per_kind.contains_key(&TaskKind::Sound));
        assert!(!cap
            .supported_models
            .contains(&"synthetic-sound".to_string()));
        let wire = serde_json::to_string(&cap).unwrap();
        assert!(!wire.contains("sound"), "{wire}");
    }

    /// The seed announces `sound` (its licence accepted on the operator's behalf); switched off it
    /// does not, and switched back on the next handshake or heartbeat announces `sound` and the
    /// engines that serve it; a studio-mirrored entry alone does not.
    #[test]
    fn capabilities_announce_sound_once_the_operator_switches_a_sound_model_on() {
        let mut catalog = crate::catalog::Catalog::seed();
        assert!(announced(&catalog).kinds.contains(&TaskKind::Sound));
        catalog
            .models
            .iter_mut()
            .find(|m| m.id == "stable-audio-3-small-sfx")
            .unwrap()
            .enabled = false;
        let off = announced(&catalog);
        assert!(!off.kinds.contains(&TaskKind::Sound));
        assert!(off.kinds.contains(&TaskKind::Music));
        assert_eq!(
            off.switched_on,
            vec![(TaskKind::Music, "ace-music-v1-flash".to_string())]
        );
        catalog
            .models
            .iter_mut()
            .find(|m| m.id == "stable-audio-3-small-sfx")
            .unwrap()
            .enabled = true;
        let on = announced(&catalog);
        assert_eq!(on.kinds, TaskKind::STUDIO.to_vec());
        assert_eq!(
            on.switched_on,
            vec![
                (TaskKind::Sound, "stable-audio-3-small-sfx".to_string()),
                (TaskKind::Music, "ace-music-v1-flash".to_string())
            ]
        );
        let engine = SyntheticEngine::new();
        let cap = build_capabilities_announcing(&Config::default(), &engine, true, None, &on);
        assert!(cap.task_kinds.contains(&TaskKind::Sound));
        assert!(cap
            .supported_models
            .contains(&"synthetic-sound".to_string()));
        // The switched-on model is named, so a flip of the switch changes what the studio sees.
        assert!(cap
            .supported_models
            .contains(&"stable-audio-3-small-sfx".to_string()));
        assert!(cap.supported_models_per_kind[&TaskKind::Sound]
            .contains(&"stable-audio-3-small-sfx".to_string()));
        let none = build_capabilities_announcing(
            &Config::default(),
            &engine,
            true,
            None,
            &Announced::default(),
        );
        assert!(none.task_kinds.is_empty());
        assert!(none.model_engines.is_empty());
        // A kind that is not announced has no inputs to name either.
        assert!(none.task_inputs.is_empty());
        assert_eq!(cap.task_inputs[&TaskKind::Sound], ["initAudioUrl"]);

        // Music likewise: the seed's switch announces it, its switch-off withdraws it.
        catalog
            .models
            .iter_mut()
            .find(|m| m.id == "ace-music-v1-flash")
            .unwrap()
            .enabled = false;
        let no_music = announced(&catalog);
        assert!(!no_music.kinds.contains(&TaskKind::Music));
        assert!(no_music.kinds.contains(&TaskKind::Sound));
    }

    #[test]
    fn capabilities_with_paused_flag_drives_auto_enabled() {
        let cfg = Config::default();
        let engine = SyntheticEngine::new();
        let paused_caps = build_capabilities_with(&cfg, &engine, false, None);
        assert!(!paused_caps.auto_enabled);
    }

    #[test]
    fn capabilities_auto_start_follows_the_config_in_a_ui_build() {
        let engine = SyntheticEngine::new();
        let on = build_capabilities(&Config::default(), &engine);
        assert_eq!(on.auto_start, cfg!(feature = "ui"));
        let off_cfg = Config {
            auto_start: false,
            ..Config::default()
        };
        assert!(!build_capabilities(&off_cfg, &engine).auto_start);
    }

    #[test]
    fn summarize_capabilities_lists_engine_kinds_models_vram_and_pause_state() {
        let cfg = Config {
            vram_threshold_gb: 6.0,
            ..Config::default()
        };
        let engine = SyntheticEngine::new();
        let caps = build_capabilities_with(&cfg, &engine, true, None);
        let summary = summarize_capabilities(&caps);
        // Engine name + every advertised kind is present.
        assert!(summary.contains("engine=synthetic"), "got: {summary}");
        for kind in &caps.task_kinds {
            assert!(
                summary.contains(kind.as_str()),
                "missing kind {} in: {summary}",
                kind.as_str()
            );
        }
        // Model count + an actual advertised model id are present.
        assert!(
            summary.contains(&format!("{} model(s)", caps.supported_models.len())),
            "missing model count in: {summary}"
        );
        assert!(
            summary.contains("synthetic"),
            "missing model id in: {summary}"
        );
        // VRAM budget (total/threshold) + unpaused state are visible.
        assert!(
            summary.contains("6.0"),
            "missing vram threshold in: {summary}"
        );
        assert!(summary.contains("auto_enabled=true"), "got: {summary}");
    }

    #[test]
    fn summarize_capabilities_reflects_paused_state() {
        let cfg = Config::default();
        let engine = SyntheticEngine::new();
        let caps = build_capabilities_with(&cfg, &engine, false, None);
        assert!(
            summarize_capabilities(&caps).contains("auto_enabled=false"),
            "paused worker must advertise auto_enabled=false"
        );
    }

    /// Build a capability snapshot, then override the two VRAM fields so
    /// the threshold/total relationship is deterministic regardless of
    /// the host's real GPU (the probe is `0.0` on CI).
    fn caps_with_vram(total_gb: f32, threshold_gb: f32) -> WorkerCapabilities {
        let mut caps =
            build_capabilities_with(&Config::default(), &SyntheticEngine::new(), true, None);
        caps.vram_total_gb = total_gb;
        caps.vram_threshold_gb = threshold_gb;
        caps
    }

    #[test]
    fn vram_threshold_warning_flags_threshold_above_detected_vram() {
        // The default 12 GB threshold on an 8 GB card: the studio will
        // offer up-to-12 GB jobs this GPU can't fit, and they OOM on
        // load.  The breadcrumb must name both numbers and the config
        // key the operator has to lower.
        let warning = vram_threshold_warning(&caps_with_vram(8.0, 12.0))
            .expect("threshold above detected VRAM must warn");
        assert!(warning.contains("12.0"), "missing threshold in: {warning}");
        assert!(
            warning.contains("8.0"),
            "missing detected VRAM in: {warning}"
        );
        assert!(
            warning.contains("vram_threshold_gb"),
            "must name the config key to change: {warning}"
        );
    }

    #[test]
    fn vram_threshold_warning_silent_when_threshold_within_detected_vram() {
        // A 24 GB card with a 12 GB threshold is correctly conservative.
        assert!(vram_threshold_warning(&caps_with_vram(24.0, 12.0)).is_none());
    }

    #[test]
    fn vram_threshold_warning_silent_when_threshold_equals_detected() {
        // The boundary is strict: a threshold that exactly matches the
        // card fits, so it stays silent.
        assert!(vram_threshold_warning(&caps_with_vram(12.0, 12.0)).is_none());
    }

    #[test]
    fn vram_threshold_warning_silent_when_vram_undetected() {
        // A detected 0 GB means the probe failed (no nvidia-smi / sysfs)
        // or it's a non-NVIDIA GPU we can't size; the threshold is then
        // the only capacity signal we have, so second-guessing it with a
        // spurious OOM warning would be wrong.
        assert!(vram_threshold_warning(&caps_with_vram(0.0, 12.0)).is_none());
    }

    #[test]
    fn prompt_for_extracts_per_kind() {
        let image = Task::Image(ImageParams {
            prompt: "a stone golem".into(),
            ..Default::default()
        });
        assert_eq!(prompt_for(&image), "a stone golem");

        let llm = Task::Llm(LlmParams {
            messages: vec![
                ChatMessage {
                    role: "system".into(),
                    content: "be helpful".into(),
                },
                ChatMessage {
                    role: "user".into(),
                    content: "hi".into(),
                },
            ],
            max_tokens: 32,
            temperature: 0.5,
            ..Default::default()
        });
        assert_eq!(prompt_for(&llm), "hi");

        let llm_empty = Task::Llm(LlmParams {
            messages: vec![],
            ..Default::default()
        });
        assert_eq!(prompt_for(&llm_empty), "");
        let sound = Task::Sound(crate::types::SoundParams {
            prompt: "a diesel truck idling".into(),
            seconds: 5.0,
            seed: None,
            looped: false,
            ext: "wav".into(),
            init_audio_url: None,
            denoise: None,
        });
        assert_eq!(prompt_for(&sound), "a diesel truck idling");

        let stt = Task::AudioStt(AudioSttParams {
            input_url: "https://example.com/clip.wav".into(),
            ..Default::default()
        });
        assert_eq!(prompt_for(&stt), "https://example.com/clip.wav");

        let tts = Task::AudioTts(AudioTtsParams {
            text: "hi there".into(),
            voice: "v".into(),
            ext: "wav".into(),
            ..Default::default()
        });
        assert_eq!(prompt_for(&tts), "hi there");

        let video = Task::Video(VideoParams {
            prompt: "a tiny dragon".into(),
            seconds: 1.0,
            width: 256,
            height: 256,
            ext: "mp4".into(),
            ..Default::default()
        });
        assert_eq!(prompt_for(&video), "a tiny dragon");
    }

    #[test]
    fn truncate_prompt_passes_short_through_and_clips_long_prompts() {
        // Under the cap → returned verbatim, no ellipsis.
        let short = "a stone golem";
        assert_eq!(truncate_prompt(short), short);

        // Exactly at the cap is the boundary: still untouched.
        let exactly = "x".repeat(PROMPT_PREVIEW_CHARS);
        assert_eq!(
            truncate_prompt(&exactly),
            exactly,
            "a prompt exactly at the cap must not be clipped"
        );

        // One past the cap → clipped to PROMPT_PREVIEW_CHARS chars plus
        // the single ellipsis terminator.
        let over = "y".repeat(PROMPT_PREVIEW_CHARS + 1);
        let clipped = truncate_prompt(&over);
        assert_eq!(
            clipped.chars().count(),
            PROMPT_PREVIEW_CHARS + 1,
            "clipped preview is the cap plus one ellipsis char"
        );
        assert!(
            clipped.ends_with('\u{2026}'),
            "a clipped preview ends with an ellipsis"
        );
        assert_eq!(
            clipped
                .chars()
                .take(PROMPT_PREVIEW_CHARS)
                .collect::<String>(),
            "y".repeat(PROMPT_PREVIEW_CHARS),
            "the kept prefix is the first PROMPT_PREVIEW_CHARS chars"
        );
    }

    #[test]
    fn truncate_prompt_clips_on_char_boundaries_for_multibyte_text() {
        // Each char here is 3 bytes, so the cap-th *byte* lands
        // mid-codepoint: a naive `&s[..PROMPT_PREVIEW_CHARS]` byte slice
        // would panic.  `truncate_prompt` counts chars, so a one-over
        // multibyte prompt clips cleanly to the cap plus the ellipsis.
        let multibyte = "\u{3042}".repeat(PROMPT_PREVIEW_CHARS + 1);
        let clipped = truncate_prompt(&multibyte);
        assert_eq!(clipped.chars().count(), PROMPT_PREVIEW_CHARS + 1);
        assert!(clipped.ends_with('\u{2026}'));
        assert_eq!(
            clipped.chars().filter(|c| *c == '\u{3042}').count(),
            PROMPT_PREVIEW_CHARS,
            "exactly PROMPT_PREVIEW_CHARS multibyte chars survive the clip"
        );
    }

    #[test]
    fn is_permanent_failure_matches_engine_message() {
        let err = anyhow!("multi engine cannot serve llm tasks");
        assert!(is_permanent_failure(&err));
        let other = anyhow!("network timeout");
        assert!(!is_permanent_failure(&other));
    }

    #[test]
    fn format_status_includes_every_field() {
        let cfg = Config::default();
        let out = format_status(&cfg, std::path::Path::new("/tmp/x.toml"));
        assert!(out.contains("config path:"));
        assert!(out.contains("api_base_url:"));
        assert!(out.contains("registration:"));
        assert!(out.contains("not registered"));
        assert!(out.contains("models_root:"));
        assert!(out.contains("auto_update:"));
        assert!(out.contains("update_interval:"));
    }

    #[test]
    fn format_status_shows_worker_id_when_registered() {
        let cfg = Config {
            worker_id: Some("w-abc".into()),
            auth_token: Some("tok".into()),
            ..Config::default()
        };
        let out = format_status(&cfg, std::path::Path::new("/tmp/x.toml"));
        assert!(out.contains("w-abc"));
        assert!(out.contains("approved"));
    }

    #[test]
    fn format_status_shows_pending_request_id() {
        let cfg = Config {
            registration_request_id: Some("rr-7".into()),
            ..Config::default()
        };
        let out = format_status(&cfg, std::path::Path::new("/tmp/x.toml"));
        assert!(out.contains("pending operator approval"));
        assert!(out.contains("rr-7"));
    }

    #[test]
    fn format_check_outcome_handles_both_branches() {
        let up = update::CheckOutcome::UpToDate {
            current: semver::Version::new(1, 2, 3),
        };
        assert!(format_check_outcome(&up).contains("up to date"));
        let newer = update::CheckOutcome::NewerAvailable {
            current: semver::Version::new(1, 2, 3),
            latest: semver::Version::new(1, 3, 0),
        };
        let s = format_check_outcome(&newer);
        assert!(s.contains("1.2.3 -> 1.3.0"));
    }

    #[test]
    fn push_log_appends_an_entry() {
        let logs: Arc<Mutex<Vec<LogEntry>>> = Arc::new(Mutex::new(Vec::new()));
        push_log(&logs, "info", "test", "hi", None);
        push_log(&logs, "warn", "test", "wat", Some("j-1".into()));
        push_log(&logs, "error", "test", "boom", None);
        let v = logs.lock();
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].level, "info");
        assert_eq!(v[1].level, "warn");
        assert_eq!(v[1].job_id.as_deref(), Some("j-1"));
        assert_eq!(v[2].level, "error");
    }

    #[test]
    fn push_log_emits_job_id_as_a_structured_tracing_field() {
        // Operators correlating shipped studio logs / Sentry
        // breadcrumbs by job need the job id as a *field*, not just
        // buried in the message text, so `RUST_LOG` filters and Sentry
        // tag search can pivot on it.
        use crate::test_support::capture;
        let logs = capture(|| {
            let logs: Arc<Mutex<Vec<LogEntry>>> = Arc::new(Mutex::new(Vec::new()));
            push_log(
                &logs,
                "info",
                "ws",
                "binary upload ok",
                Some("job-42".into()),
            );
        });
        assert!(
            logs.contains("job_id=\"job-42\""),
            "expected structured job_id field, got: {logs}"
        );
        assert!(
            logs.contains("[ws] binary upload ok"),
            "expected the human-readable message to survive, got: {logs}"
        );
    }

    #[test]
    fn push_log_omits_job_id_field_when_absent() {
        // Jobless breadcrumbs (startup banners, heartbeats, auto-update
        // ticks) must not gain a noisy empty `job_id` field.
        use crate::test_support::capture;
        let logs = capture(|| {
            let logs: Arc<Mutex<Vec<LogEntry>>> = Arc::new(Mutex::new(Vec::new()));
            push_log(&logs, "info", "auto-update", "up to date", None);
        });
        assert!(
            !logs.contains("job_id"),
            "expected no job_id field for a jobless log, got: {logs}"
        );
    }

    // --- async tick tests ---

    #[test]
    fn request_shutdown_sets_the_stop_flag() {
        let stop = AtomicBool::new(false);
        request_shutdown(&stop, "SIGTERM");
        assert!(stop.load(Ordering::SeqCst));
    }

    #[test]
    fn request_shutdown_reconfirms_when_already_stopping() {
        // A second signal (or a race with another shutdown path) must
        // not panic or clear the flag — it just re-confirms the stop.
        let stop = AtomicBool::new(true);
        request_shutdown(&stop, "SIGINT");
        assert!(stop.load(Ordering::SeqCst));
    }

    #[test]
    fn request_shutdown_emits_a_named_shutdown_breadcrumb() {
        use crate::test_support::capture;
        let logs = capture(|| {
            let stop = AtomicBool::new(false);
            request_shutdown(&stop, "SIGTERM");
        });
        assert!(logs.contains("INFO"), "expected INFO event, got: {logs}");
        assert!(
            logs.contains("studio_worker::runtime"),
            "expected runtime target, got: {logs}"
        );
        assert!(
            logs.contains("op=\"shutdown\""),
            "expected op field, got: {logs}"
        );
        assert!(
            logs.contains("signal=\"SIGTERM\""),
            "expected signal field, got: {logs}"
        );
    }

    #[tokio::test]
    async fn auto_update_tick_disabled_when_flag_off() {
        let cfg = Config {
            auto_update_enabled: false,
            ..Config::default()
        };
        let logs = Arc::new(Mutex::new(Vec::new()));
        let decision = auto_update_tick(
            &cfg,
            &crate::job_gate::JobGate::new(),
            &UpdateDrain::new(Arc::new(AtomicBool::new(false))),
            &logs,
        )
        .await;
        assert_eq!(decision, AutoUpdateDecision::Disabled);
    }

    #[tokio::test]
    async fn wait_with_stop_short_circuits_when_already_stopped() {
        let stop = Arc::new(AtomicBool::new(true));
        let start = std::time::Instant::now();
        wait_with_stop(Duration::from_secs(60), &stop, Duration::from_millis(10)).await;
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "an already-set stop must return without sleeping the full duration"
        );
    }

    #[tokio::test]
    async fn auto_updater_stops_promptly_during_idle_wait() {
        // A huge auto_update_tick means a non-cancellable idle sleep
        // would pin the JoinHandle — and thus `run_loops`' join() — for
        // the whole tick after stop is set, defeating graceful
        // shutdown.  The stop-aware wait must let the task finish well
        // inside the tick.
        let cfg = crate::config::shared(Config {
            auto_update_enabled: false,
            ..Config::default()
        });
        let stop = Arc::new(AtomicBool::new(false));
        let logs: Arc<Mutex<Vec<LogEntry>>> = Arc::new(Mutex::new(Vec::new()));
        let busy = Arc::new(AtomicBool::new(false));
        let schedule = LoopSchedule {
            ws_session: crate::ws::session::SessionSchedule::fast_for_tests(),
            auto_update_tick: Duration::from_secs(3600),
            shutdown_tick: Duration::from_millis(1),
        };
        let handle = spawn_auto_updater(
            cfg,
            stop.clone(),
            logs,
            busy,
            UpdateDrain::new(Arc::new(AtomicBool::new(false))),
            schedule,
        );
        // Let the loop reach its idle wait, then request shutdown.
        tokio::time::sleep(Duration::from_millis(10)).await;
        stop.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_millis(250), handle)
            .await
            .expect("auto-updater did not observe stop promptly")
            .expect("auto-updater task panicked");
    }

    // -----------------------------------------------------------------
    // Local API bootstrap helpers.
    // -----------------------------------------------------------------

    #[test]
    fn resolve_local_api_port_prefers_env_then_config_then_default() {
        assert_eq!(resolve_local_api_port(Some("5000"), Some(4000)), 5000);
        assert_eq!(resolve_local_api_port(None, Some(4000)), 4000);
        assert_eq!(resolve_local_api_port(None, None), DEFAULT_LOCAL_API_PORT);
    }

    #[test]
    fn resolve_local_api_port_warns_on_invalid_env_and_falls_back() {
        // An invalid env value used to be silently ignored; it must
        // fall back *and* leave a warn naming the bad value.
        let logs = crate::test_support::capture(|| {
            assert_eq!(
                resolve_local_api_port(Some("not-a-port"), None),
                DEFAULT_LOCAL_API_PORT
            );
            assert_eq!(resolve_local_api_port(Some("99999"), Some(4001)), 4001);
        });
        assert!(logs.contains("WARN"), "expected a WARN, got: {logs}");
        assert!(
            logs.contains("not-a-port"),
            "the warn must name the invalid value, got: {logs}"
        );
        assert!(
            logs.contains("STUDIO_WORKER_LOCAL_API_PORT"),
            "the warn must name the env var, got: {logs}"
        );
    }

    #[test]
    fn ensure_local_api_token_mints_once_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cfg = config::shared(Config::default());

        let minted = ensure_local_api_token(&cfg, &path);
        assert_eq!(minted.len(), 64, "expected a 64-hex token");
        assert!(minted.chars().all(|c| c.is_ascii_hexdigit()));

        // Persisted to disk…
        let (loaded, _) = config::load(Some(&path.to_string_lossy())).unwrap();
        assert_eq!(loaded.local_api_token.as_deref(), Some(minted.as_str()));

        // …and stable across calls (no re-mint).
        let again = ensure_local_api_token(&cfg, &path);
        assert_eq!(again, minted);
    }

    #[test]
    fn ensure_local_api_token_keeps_an_existing_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cfg = config::shared(Config {
            local_api_token: Some("pre-existing".into()),
            ..Config::default()
        });
        assert_eq!(ensure_local_api_token(&cfg, &path), "pre-existing");
        assert!(!path.exists(), "no save when nothing changed");
    }

    #[test]
    fn ensure_local_api_token_survives_a_failed_persist() {
        // Unwritable config path: the token must still be minted (the
        // session stays guarded) and a warn must surface the failure.
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("blocked");
        std::fs::write(&blocked, b"a file, not a dir").unwrap();
        let path = blocked.join("config.toml");
        let cfg = config::shared(Config::default());
        let logs = crate::test_support::capture({
            let cfg = cfg.clone();
            move || {
                let token = ensure_local_api_token(&cfg, &path);
                assert_eq!(token.len(), 64);
            }
        });
        assert!(
            logs.contains("failed to persist the local api token"),
            "a failed persist must warn: {logs}"
        );
        assert!(
            cfg.lock().local_api_token.is_some(),
            "the in-memory token must survive the failed persist"
        );
    }
}
