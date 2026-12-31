//! The `acemusic` engine: songs from a description and lyrics with ACE Music V1 Flash, served by
//! ACE Music's own `acemusic` program, kept warm between songs (`docs/engines/acemusic.md`).
//!
//! On the first song the engine provisions the program ([`provision`]), has it download the
//! weights and prepare its Python environment, sizes a launch to the device memory free
//! ([`api::LaunchPlan`]) and starts `acemusic serve` ([`service`]); every song after reuses the
//! running service until it idles out or another job needs the memory.
//!
//! Seams keep it testable without a GPU: [`ToolSource`] finds the program, [`Commands`] runs its
//! one-shot commands, [`crate::admission::MemoryProbe`] reads the device's memory, and the
//! service has its own ([`service::ServiceLauncher`], [`service::ServiceClient`]).

pub mod api;
mod model_logs;
pub mod provision;
pub mod service;
mod weights;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use parking_lot::Mutex;
use serde_json::Value;
use tracing::{info, warn};

use crate::admission::MemoryProbe;
use crate::engine::{Engine, EngineCapabilities, UnsupportedTask};
use crate::music;
use crate::types::{ModelEngine, ModelSource, MusicParams, Task, TaskKind, TaskResult};

use self::api::{LaunchPlan, Layout};
use self::service::{Launch, ServiceKey, WarmMusicService};
use self::weights::WeightsSeen;

pub(crate) const TRACE_TARGET: &str = "studio_worker::engine::acemusic";

/// How long the service stays warm after a song when the model names no `keepWarmSeconds`.
/// A cold start takes about a minute once the first has compiled.  Safe range 60..=3600 s.
pub const DEFAULT_KEEP_WARM: Duration = Duration::from_secs(10 * 60);
/// How long `acemusic download` may take: 10.5 GB.  An interrupted download continues from what
/// arrived on the next song.  Safe range 10..=44 min.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(40 * 60);
/// How long `acemusic setup` may take: uv, Python and the PyTorch and vLLM wheels (72 s measured,
/// longer on a slow line).  Safe range 5..=44 min.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long `acemusic hardware --json` may take.  Safe range 10..=120 s.
pub const HARDWARE_TIMEOUT: Duration = Duration::from_secs(60);

/// Finds `acemusic`.
pub trait ToolSource: Send + Sync {
    fn tool(&self) -> Result<PathBuf>;
}

/// Runs one of `acemusic`'s one-shot commands; its stdout once it exited 0.
pub trait Commands: Send + Sync {
    fn run(
        &self,
        tool: &Path,
        args: &[OsString],
        env: &[(OsString, Option<OsString>)],
        timeout: Duration,
    ) -> Result<String>;
}

/// Where ACE Music runs: Linux x86_64 and Windows x64 with an NVIDIA GPU, and Apple silicon.
pub fn platform_refusal(os: &str, arch: &str, nvidia_gpu: bool) -> Option<String> {
    match (os, arch) {
        ("macos", "aarch64") => None,
        ("linux" | "windows", "x86_64") if nvidia_gpu => None,
        ("linux" | "windows", "x86_64") => {
            Some("ACE Music needs an NVIDIA GPU here: nvidia-smi did not answer".into())
        }
        _ => Some(format!(
            "ACE Music runs on Linux x86_64 and Windows x64 with an NVIDIA GPU, and on Apple \
             silicon; not on {os} {arch}"
        )),
    }
}

/// This machine, probed once per process (the engine roster is built more than once).
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn probe_platform() -> Option<String> {
    static PROBED: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    PROBED
        .get_or_init(|| {
            let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
            let mut smi = crate::process::command("nvidia-smi");
            smi.args(["--query-gpu=name", "--format=csv,noheader"]);
            let nvidia = os != "macos"
                && crate::process::output(smi, crate::process::QUESTION)
                    .is_ok_and(|output| output.status.success() && !output.stdout.is_empty());
            let refusal = platform_refusal(os, arch, nvidia);
            match &refusal {
                None => info!(target: TRACE_TARGET, op = "platform", "music jobs can be served here"),
                Some(reason) => {
                    info!(target: TRACE_TARGET, op = "platform", reason = %reason, "music jobs not served here")
                }
            }
            refusal
        })
        .clone()
}

struct Provisioned {
    models_root: PathBuf,
}

impl ToolSource for Provisioned {
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn tool(&self) -> Result<PathBuf> {
        provision::resolve(&self.models_root)
    }
}

/// The production commands: a child process with no console, its stderr in the job log at
/// `debug`, killed past its time limit.
struct Process;

impl Commands for Process {
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn run(
        &self,
        tool: &Path,
        args: &[OsString],
        env: &[(OsString, Option<OsString>)],
        timeout: Duration,
    ) -> Result<String> {
        use crate::process::stream::{self, Ended, Pipe};
        let command = service::command(
            tool,
            &Launch {
                args: args.to_vec(),
                env: env.to_vec(),
                ..Launch::default()
            },
        );
        let mut stdout = String::new();
        let ended = stream::run(command, timeout, |pipe, line| match pipe {
            Pipe::Stdout => {
                stdout.push_str(line);
                stdout.push('\n');
            }
            Pipe::Stderr => {
                tracing::debug!(target: TRACE_TARGET, op = "command", line = %line, "acemusic")
            }
        })
        .with_context(|| format!("starting {}", tool.display()))?;
        match ended {
            Ended::Exited { status, .. } if status.success() => Ok(stdout),
            Ended::Exited { status, tail } => {
                bail!("acemusic exited {}: {tail}", stream::describe(&status))
            }
            Ended::TimedOut { tail } | Ended::Stopped { tail } => {
                bail!(
                    "acemusic did not end within {} s, killed: {tail}",
                    timeout.as_secs()
                )
            }
        }
    }
}

pub struct AceMusicEngine {
    layout: Layout,
    tools: Box<dyn ToolSource>,
    commands: Box<dyn Commands>,
    memory: Box<dyn MemoryProbe + Send + Sync>,
    /// The service songs run on: the process-wide one unless a test gives its own.
    service: Option<Arc<WarmMusicService>>,
    /// Why music cannot be made here, if it cannot.
    platform: Option<String>,
    /// `acemusic` once found, for the worker's lifetime.
    tool: Mutex<Option<PathBuf>>,
    /// The weights as their last check left them; none before the first and after a failed song.
    checked: Mutex<Option<WeightsSeen>>,
}

impl AceMusicEngine {
    pub fn new(models_root: &Path) -> Self {
        Self {
            layout: Layout::new(models_root),
            tools: Box::new(Provisioned {
                models_root: models_root.to_path_buf(),
            }),
            commands: Box::new(Process),
            memory: Box::new(crate::admission::SystemProbe),
            service: None,
            platform: probe_platform(),
            tool: Mutex::new(None),
            checked: Mutex::new(None),
        }
    }

    /// An engine on fakes: tests give every seam and the platform's verdict.
    pub fn with_parts(
        models_root: &Path,
        tools: Box<dyn ToolSource>,
        commands: Box<dyn Commands>,
        memory: Box<dyn MemoryProbe + Send + Sync>,
        service: Arc<WarmMusicService>,
        platform: Option<String>,
    ) -> Self {
        Self {
            layout: Layout::new(models_root),
            tools,
            commands,
            memory,
            service: Some(service),
            platform,
            tool: Mutex::new(None),
            checked: Mutex::new(None),
        }
    }

    fn service(&self) -> &WarmMusicService {
        match &self.service {
            Some(service) => service,
            None => service::warm_service(),
        }
    }

    fn tool(&self) -> Result<PathBuf> {
        let mut cached = self.tool.lock();
        if let Some(tool) = cached.as_ref().filter(|t| t.is_file()) {
            return Ok(tool.clone());
        }
        let tool = self.tools.tool()?;
        *cached = Some(tool.clone());
        Ok(tool)
    }

    /// Everything a cold service needs, in order: the weights, the Python environment, and a
    /// launch sized to the device memory free now.
    fn prepare(&self, tool: &Path, model: &str, cap_gib: Option<f32>) -> Result<Launch> {
        let weights = self.layout.weights(model);
        let env = self.layout.env();
        for dir in [
            self.layout.songs(),
            self.layout.config(),
            self.layout.data(),
        ] {
            std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        self.check_weights(tool, model, &weights, &env)?;
        let started = Instant::now();
        info!(target: TRACE_TARGET, op = "setup", "preparing the Python environment");
        self.commands
            .run(tool, &args(&["setup", "--quiet"]), &env, SETUP_TIMEOUT)
            .context("preparing ACE Music's Python environment (acemusic setup)")?;
        info!(target: TRACE_TARGET, op = "setup", elapsed_ms = started.elapsed().as_millis() as u64, "Python environment ready");

        let (free, total) = (self.memory.free_gib()?, self.memory.total_gib());
        let simulate = LaunchPlan::simulate(free, cap_gib);
        let tier = match simulate {
            Some(gib) => {
                let mut sized = env.clone();
                sized.push((
                    "ACEMUSIC_SIMULATE_VRAM_GIB".into(),
                    Some(gib.to_string().into()),
                ));
                let report = self
                    .commands
                    .run(
                        tool,
                        &args(&["hardware", "--json"]),
                        &sized,
                        HARDWARE_TIMEOUT,
                    )
                    .context("reading the configuration for the free memory (acemusic hardware)")?;
                let report: Value = serde_json::from_str(report.trim())
                    .context("acemusic hardware answered without JSON")?;
                let field = |pointer: &str| {
                    report
                        .pointer(pointer)
                        .map(Value::to_string)
                        .unwrap_or_default()
                };
                info!(
                    target: TRACE_TARGET,
                    op = "launch",
                    tier = %field("/recommended/tier"),
                    precision = %field("/recommended/precision"),
                    staged = %field("/recommended/staged"),
                    "configuration for the free memory"
                );
                api::tier_utilization(&report)
            }
            None => None,
        };
        let plan = LaunchPlan::new(simulate, total, tier);
        info!(
            target: TRACE_TARGET,
            op = "launch",
            free_gib = free,
            total_gib = total,
            cap_gib,
            simulate_vram_gib = plan.simulate_vram_gib,
            gpu_memory_utilization = plan.gpu_memory_utilization,
            "sized the music service to the free device memory"
        );
        let mut launch_args: Vec<OsString> = vec![
            "--models".into(),
            weights.into_os_string(),
            "--out".into(),
            self.layout.songs().into_os_string(),
        ];
        launch_args.extend(plan.args());
        // Later entries win: the plan's size replaces the inherited one the layout removes.
        let mut launch_env = env;
        launch_env.extend(plan.env());
        Ok(Launch {
            args: launch_args,
            env: launch_env,
            logs: self.layout.logs(),
        })
    }

    /// The weights, checked once: `acemusic download` hashes every byte of them, so a start that
    /// finds the files its last check left does not ask again.  Offline with weights already
    /// there, the song goes on with them.
    fn check_weights(
        &self,
        tool: &Path,
        model: &str,
        weights: &Path,
        env: &[(OsString, Option<OsString>)],
    ) -> Result<()> {
        let mut checked = self.checked.lock();
        if checked.is_some() && *checked == WeightsSeen::read(weights).ok() {
            info!(target: TRACE_TARGET, op = "download", model, "weights unchanged since their last check");
            return Ok(());
        }
        *checked = None;
        if let Err(error) = self.download(tool, model, weights, env) {
            if !has_weights(weights) {
                return Err(error);
            }
            warn!(target: TRACE_TARGET, op = "download", model, error = %format!("{error:#}"), "could not check the weights; using the ones already here");
            return Ok(());
        }
        *checked = WeightsSeen::read(weights)
            .inspect_err(|error| {
                warn!(target: TRACE_TARGET, op = "download", model, %error, "could not read the weights folder; the next start checks it again");
            })
            .ok();
        Ok(())
    }

    /// `acemusic download`: it checks sizes and sha256, resumes, and skips what is there.
    fn download(
        &self,
        tool: &Path,
        model: &str,
        weights: &Path,
        env: &[(OsString, Option<OsString>)],
    ) -> Result<()> {
        let started = Instant::now();
        info!(target: TRACE_TARGET, op = "download", model, dest = %weights.display(), "checking the weights");
        let mut download_args = args(&["download", "--json", "--models"]);
        download_args.push(weights.as_os_str().to_owned());
        let stdout = self
            .commands
            .run(tool, &download_args, env, DOWNLOAD_TIMEOUT)
            .context("downloading ACE Music's weights (acemusic download)")?;
        let report: Value = serde_json::from_str(stdout.trim()).unwrap_or_default();
        let folders = report
            .get("folders")
            .map(Value::to_string)
            .unwrap_or_default();
        let bytes = report.get("bytes").and_then(|b| b.as_u64());
        let downloaded = report.get("downloaded").and_then(|d| d.as_bool());
        info!(
            target: TRACE_TARGET,
            op = "download",
            model,
            elapsed_ms = started.elapsed().as_millis() as u64,
            folders = %folders,
            bytes,
            downloaded,
            "weights ready"
        );
        Ok(())
    }

    fn make(&self, model: &str, params: MusicParams, source: &ModelSource) -> Result<TaskResult> {
        music::check(&params, source.cli_defaults.max_seconds)?;
        if let Some(reason) = &self.platform {
            bail!("{reason}");
        }
        let tool = self.tool()?;
        let key = ServiceKey {
            model: model.to_string(),
            weights: self.layout.weights(model),
        };
        let keep_warm = source
            .cli_defaults
            .keep_warm_seconds
            .filter(|s| *s > 0)
            .map(|s| Duration::from_secs(u64::from(s)))
            .unwrap_or(DEFAULT_KEEP_WARM);
        info!(
            target: TRACE_TARGET,
            op = "generate",
            model,
            seed = params.seed,
            duration = params.duration,
            lyrics = !params.lyrics.trim().is_empty(),
            abc = params.abc,
            score = params.score.is_some(),
            ext = %params.ext,
            looped = params.looped,
            "making a song"
        );
        // A loop is asked longer, as WAV, and cut into one here (`music::shape`).
        let asked = music::to_make(&params);
        let started = Instant::now();
        let song = self.service().generate(
            &tool,
            &key,
            keep_warm,
            &mut || self.prepare(&tool, model, source.cli_defaults.max_vram_gib),
            &api::session_body(&asked),
            &asked.ext,
        );
        let elapsed_ms = started.elapsed().as_millis() as u64;
        if song.is_err() {
            *self.checked.lock() = None;
        }
        let song = song.inspect_err(|e| {
            warn!(target: TRACE_TARGET, op = "generate", model, elapsed_ms, error = %format!("{e:#}"), "song failed");
        })?;
        info!(
            target: TRACE_TARGET,
            op = "generate",
            model,
            elapsed_ms,
            seed = song.progress.seed,
            seconds = song.progress.seconds(),
            bytes = song.bytes.len(),
            "song made"
        );
        let mut meta = song.meta;
        let (bytes, looped) = music::shape(song.bytes, &params, &meta["plan"])?;
        if let Some(seconds) = looped {
            info!(target: TRACE_TARGET, op = "generate", model, seconds, bytes = bytes.len(), "song looped");
            meta["seconds"] = serde_json::json!(seconds);
        }
        Ok(TaskResult::Music {
            bytes,
            ext: params.ext,
            meta,
        })
    }
}

/// Whether `weights` holds the folders a service loads.
fn has_weights(weights: &Path) -> bool {
    ["dit", "decoder"]
        .iter()
        .all(|folder| weights.join(folder).is_dir())
        && std::fs::read_dir(weights).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("lm"))
        })
}

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

impl Engine for AceMusicEngine {
    fn name(&self) -> &'static str {
        ModelEngine::AceMusic.backend()
    }

    fn capabilities(&self) -> EngineCapabilities {
        let mut supported_models_per_kind = BTreeMap::new();
        if self.platform.is_none() {
            supported_models_per_kind.insert(TaskKind::Music, vec!["ace-music:*".to_string()]);
        }
        EngineCapabilities {
            supported_models_per_kind,
        }
    }

    fn dispatch(&self, _model: &str, _task: Task) -> Result<TaskResult> {
        bail!("the acemusic engine needs the model's source: its defaults")
    }

    fn dispatch_with_source(
        &self,
        model: &str,
        task: Task,
        source: &ModelSource,
    ) -> Result<TaskResult> {
        match task {
            Task::Music(params) => self.make(model, params, source),
            other => Err(UnsupportedTask::new("acemusic", other.kind()).into()),
        }
    }
}

#[cfg(test)]
mod tests;
