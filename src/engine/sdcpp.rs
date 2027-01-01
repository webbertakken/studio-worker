//! Engine that runs real image inference by subprocess-invoking the
//! `stable-diffusion.cpp` (`sd-cli`) binary.
//!
//! The studio's offer carries a [`ModelSource`] with everything we
//! need: an engine identifier (`sd-cpp`), the list of files to
//! download (diffusion-model + text-encoder + VAE, each with a public
//! URL + filename), and CLI defaults (cfg-scale, steps, dimensions).
//! The worker has zero hardcoded model knowledge — it caches
//! whatever the studio asks for under `cfg.models_root` and invokes
//! `sd-cli` with the files arranged by role.  LoRA files in the source are
//! passed through to sd-cli with `--lora-model-dir` plus one
//! `<lora:name:weight>` prompt tag per file, so a registry model that ships
//! a LoRA actually applies it.
//!
//! Layout under `cfg.models_root` (default `~/models`):
//! ```text
//! ~/models/<filename1>
//! ~/models/<filename2>
//! …
//! ```
//! Files are downloaded on first use - skipped when already present
//! under `cfg.models_root`.  The streamed body is checked against the
//! server's `Content-Length` so a truncated download is rejected and
//! cleaned up instead of being renamed into place as a corrupt model
//! that every later job would fail to load.  Cached files are re-used
//! across every subsequent job that names them.
//!
//! The engine self-registers only when `sd-cli` is present on the box
//! (either at `$STUDIO_WORKER_SD_CLI`, or `~/.local/bin/sd-cli`, or on
//! `$PATH`).  Without `sd-cli` the worker can't run real-image jobs
//! at all so it skips registration and the multi engine falls through
//! to synthetic for any kind it doesn't have a real backend for.

use crate::engine::download::{self, TempFileGuard};
use crate::engine::options::{ModelOptions, OptionRefusal};
use crate::engine::sd_server::{EditBase, WarmEdit};
use crate::engine::{sd_provision, sd_server};
use crate::engine::{Engine, EngineCapabilities};
use crate::job_input;
use crate::process::stream::{self, Ended, Pipe};
use crate::types::{ImageParams, ModelFileRole, ModelSource, Task, TaskKind, TaskResult};
use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

/// The longest `sd-cli` may take for one picture before it is killed: on a hung GPU it never ends, and
/// its job holds the worker's slot.  Evidence: a card short of memory took 20 to 28 minutes for each
/// picture; one that takes 1.6 minutes hung for 175, and 111 jobs were turned away.  Safe range
/// 45..=120 minutes.
const RUN_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// How far an init image is noised when the job does not say: `sd-cli`'s own default.
const DEFAULT_STRENGTH: f32 = 0.75;

const TRACE_TARGET: &str = "studio_worker::engine::sdcpp";

/// Default sample-steps when the studio's `ImageParams.steps` is the
/// upstream default (20).  Z-Image-Turbo is an 8-step distilled
/// schedule so 20 wastes time; we honour `ModelSource.cliDefaults.steps`
/// instead.  Only used as the very last fallback.
const STEPS_FALLBACK: u32 = 8;

/// Worker-side engine that drives `sd-cli` per job.
///
/// `sd-cli` is resolved lazily on the first image job and cached: an
/// operator install (env / PATH / `~/.local/bin`) wins, otherwise the
/// binary is auto-provisioned into `<models_root>/bin/`.  The `Mutex`
/// serialises that one-time resolution so two concurrent jobs can't
/// race the download.
pub struct SdCppEngine {
    sd_cli: Mutex<Option<PathBuf>>,
    models_root: PathBuf,
}

impl SdCppEngine {
    /// Build the engine.  Always registers: `sd-cli` is resolved (and
    /// provisioned into `<models_root>/bin/` if missing) lazily on the
    /// first image job, so the engine serves real image work even on a
    /// box that has never had a stable-diffusion.cpp build installed.
    /// `models_root` is created on demand by the provisioner / model
    /// downloader, so registration touches no filesystem.
    pub fn new(models_root: &Path) -> Self {
        info!(
            target: TRACE_TARGET,
            op = "register",
            models_root = %models_root.display(),
            sd_cli_name = sd_provision::binary_name(),
            "sdcpp engine registered (sd-cli resolved/provisioned on first image job)"
        );
        Self {
            sd_cli: Mutex::new(None),
            models_root: models_root.to_path_buf(),
        }
    }

    /// For tests: build with explicit paths (bypasses sd-cli lookup +
    /// provisioning by seeding the resolved-path cache).
    #[cfg(test)]
    pub fn with_paths(sd_cli: PathBuf, models_root: PathBuf) -> Self {
        Self {
            sd_cli: Mutex::new(Some(sd_cli)),
            models_root,
        }
    }

    /// Resolve the `sd-cli` binary, provisioning it on first use.
    /// Resolution order: a cached path from a previous job, then the env
    /// override (warned about when off-pin), then the provisioner's own
    /// `<models_root>/bin` slot (re-provisioned when its release marker
    /// no longer matches the pin), then `~/.local/bin` / `$PATH` when its
    /// `--version` reports the pinned commit (else the pinned build is
    /// provisioned), then a fresh download into `<models_root>/bin/`.
    /// The result is cached for the worker's lifetime.
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn ensure_sd_cli(&self) -> Result<PathBuf> {
        let mut guard = self.sd_cli.lock();
        if let Some(p) = guard.as_ref() {
            if p.is_file() {
                return Ok(p.clone());
            }
        }
        let slot = self
            .models_root
            .join("bin")
            .join(sd_provision::binary_name());
        let pinned = sd_provision::pinned_commit();
        let resolved = match env_sd_cli() {
            Some(p) => {
                // The explicit override is honoured even off-pin, but never silently.
                let found = sd_provision::probe_commit(&p);
                if !sd_provision::matches_pin(found.as_deref(), pinned.as_deref()) {
                    warn!(
                        target: TRACE_TARGET,
                        op = "resolve",
                        sd_cli = %p.display(),
                        found = found.as_deref().unwrap_or("unknown"),
                        pinned = pinned.as_deref().unwrap_or("unknown"),
                        "STUDIO_WORKER_SD_CLI is not the pinned stable-diffusion.cpp commit; newer models may fail"
                    );
                }
                info!(target: TRACE_TARGET, op = "resolve", sd_cli = %p.display(), source = "env", "using existing sd-cli");
                p
            }
            None if slot.is_file() => match sd_provision::provision(&self.models_root) {
                Ok(p) => p,
                Err(e) => {
                    warn!(
                        target: TRACE_TARGET,
                        op = "resolve",
                        sd_cli = %slot.display(),
                        error = %e,
                        "could not refresh the provisioned sd-cli; keeping the installed one"
                    );
                    slot
                }
            },
            None => match implicit_sd_cli() {
                Some(p) => {
                    let found = sd_provision::probe_commit(&p);
                    if sd_provision::matches_pin(found.as_deref(), pinned.as_deref()) {
                        info!(
                            target: TRACE_TARGET,
                            op = "resolve",
                            sd_cli = %p.display(),
                            commit = found.as_deref().unwrap_or("unknown"),
                            "using existing sd-cli (pinned commit)"
                        );
                        p
                    } else {
                        warn!(
                            target: TRACE_TARGET,
                            op = "resolve",
                            sd_cli = %p.display(),
                            found = found.as_deref().unwrap_or("unknown"),
                            pinned = pinned.as_deref().unwrap_or("unknown"),
                            "installed sd-cli is not the pinned commit; provisioning the pinned build"
                        );
                        match sd_provision::provision(&self.models_root) {
                            Ok(provisioned) => provisioned,
                            Err(e) => {
                                warn!(
                                    target: TRACE_TARGET,
                                    op = "resolve",
                                    sd_cli = %p.display(),
                                    error = %e,
                                    "could not provision the pinned sd-cli; falling back to the installed one"
                                );
                                p
                            }
                        }
                    }
                }
                None => sd_provision::provision(&self.models_root)
                    .context("auto-provisioning sd-cli (stable-diffusion.cpp)")?,
            },
        };
        *guard = Some(resolved.clone());
        Ok(resolved)
    }

    /// Ensure each file in `source.files` is present under a per-model
    /// subdir of `self.models_root` (so two models naming the same file
    /// don't collide).  Downloads anything missing; reuses a legacy
    /// flat-cache copy in place.  Returns the resolved local path for
    /// each file (in the same order).
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn ensure_files(
        &self,
        model: &str,
        source: &ModelSource,
    ) -> Result<Vec<(ModelFileRole, PathBuf)>> {
        let mut out = Vec::with_capacity(source.files.len());
        for file in &source.files {
            let local = download::ensure_file_for_model(&self.models_root, model, file)?;
            out.push((file.role, local));
        }
        Ok(out)
    }

    /// Subprocess to `sd-cli` with the resolved diffusion / VAE /
    /// text-encoder files.  Excluded from coverage: requires an
    /// actual `sd-cli` binary + cached model files on disk, neither
    /// of which exists on the CI runner.  Exercised end-to-end via
    /// the live dev loop.
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn dispatch_image(
        &self,
        model: &str,
        params: ImageParams,
        source: &ModelSource,
    ) -> Result<TaskResult> {
        // A job's options are checked before anything is provisioned or downloaded.
        let options = SdOptions::parse(&params.options)?;
        // Resolve (provisioning on first use) the sd-cli binary before
        // we touch model files, so a missing binary fails fast with the
        // provisioning error rather than after a multi-GB weight pull.
        let sd_cli = self.ensure_sd_cli()?;
        // Preflight the GPU runtime next: a missing Vulkan loader can't be
        // auto-provisioned (it ships with the driver / a system package),
        // so surface the actionable remedy now instead of after a
        // multi-GB weight pull and a cryptic sd-cli crash.
        if let Err(e) = sd_provision::vulkan_runtime_status() {
            warn!(
                target: TRACE_TARGET,
                op = "preflight",
                model,
                error = %e,
                "GPU runtime missing; refusing image job"
            );
            return Err(e);
        }
        let files = self.ensure_files(model, source)?;
        let model_files = ImageModelFiles::from_files(&files)?;
        // LoRA files are applied through sd-cli's `--lora-model-dir` + prompt tags, not as
        // standalone model paths; collect them in source order for the arg builder.
        let loras: Vec<&Path> = files
            .iter()
            .filter(|(role, _)| *role == ModelFileRole::Lora)
            .map(|(_, path)| path.as_path())
            .collect();

        // A warm-eligible job runs on the warm server; any failure there runs it on sd-cli
        // (docs/engines/sdcpp.md#warm-server).
        if let Some(keep_warm) = warm_keep(&params, source, !loras.is_empty(), &options) {
            match sd_server::sibling_sd_server(&sd_cli) {
                Some(sd_server_bin) => {
                    let mut load_args = model_file_args(&model_files);
                    load_args.extend(model_flag_args(source));
                    let start_args = warm_start_args(&load_args, source);
                    let key = sd_server::WarmKey {
                        model: model.to_string(),
                        load_args,
                    };
                    let made = warm_request(&params, source, &options).and_then(|request| {
                        sd_server::warm_servers().generate(
                            &sd_server_bin,
                            key,
                            &start_args,
                            keep_warm,
                            &request,
                        )
                    });
                    match made {
                        Ok(bytes) => {
                            return Ok(TaskResult::Image {
                                bytes,
                                ext: normalize_output_ext(&params.ext),
                            })
                        }
                        Err(error) => warn!(
                            target: "studio_worker::engine::sd_server",
                            op = "fallback",
                            model,
                            error = %format!("{error:#}"),
                            "warm server failed; running the job on sd-cli"
                        ),
                    }
                }
                None => warn!(
                    target: "studio_worker::engine::sd_server",
                    op = "fallback",
                    model,
                    sd_cli = %sd_cli.display(),
                    error = "no sd-server beside sd-cli",
                    "model asks to stay warm but sd-server is missing; running the job on sd-cli"
                ),
            }
        }

        let out_dir = std::env::temp_dir().join("studio-worker-sdcpp");
        std::fs::create_dir_all(&out_dir)
            .with_context(|| format!("creating sdcpp output dir {}", out_dir.display()))?;
        let stem = format!(
            "out-{}-{}",
            std::process::id(),
            jiff::Timestamp::now().as_nanosecond()
        );
        // sd-cli picks the encoder from the output file extension, so honour the
        // requested `ext` (png/jpg/webp); anything else falls back to webp.
        let out_ext = normalize_output_ext(&params.ext);
        debug!(target: TRACE_TARGET, op = "dispatch", requested_ext = %params.ext, out_ext = %out_ext, "resolved output extension");
        let out_path = out_dir.join(format!("{stem}.{out_ext}"));

        // Own the scratch files from the moment their paths exist so
        // every failure path (sd-cli error, unreadable output) cleans
        // up instead of leaking them into the temp dir.
        let mut temp_files = TempFileGuard::new();
        temp_files.push(out_path.clone());

        let mut write_input = |url: Option<&str>, role: &str| -> Result<Option<PathBuf>> {
            let Some(url) = url.filter(|url| !url.is_empty()) else {
                return Ok(None);
            };
            let path = job_input::write_picture(url, &out_dir, &format!("{stem}-{role}"))
                .with_context(|| format!("the {role} image cannot be used"))?;
            temp_files.push(path.clone());
            Ok(Some(path))
        };
        let init_img_path = write_input(params.init_image_url.as_deref(), "init")?;
        // The reference image of an instruction-edit model (`sd-cli -r`): when present the arg
        // builder uses reference mode instead of the img2img/mask path.
        let ref_img_path = write_input(params.ref_image_url.as_deref(), "ref")?;
        // A mask constrains the edit region of either base; white pixels mark what the model may
        // change.
        let has_base = init_img_path.is_some() || ref_img_path.is_some();
        let mask_url = params.mask_url.as_deref().filter(|_| has_base);
        let mask_path = write_input(mask_url, "mask")?;

        let args = build_sdcli_args(
            &params,
            source,
            &model_files,
            &out_path,
            init_img_path.as_deref(),
            mask_path.as_deref(),
            ref_img_path.as_deref(),
            &loras,
            &options,
        );
        let mut cmd = crate::process::command(&sd_cli);
        cmd.args(&args);
        apply_library_path(&mut cmd, &sd_cli);

        debug!(
            target: TRACE_TARGET,
            op = "spawn",
            sd_cli = %sd_cli.display(),
            model,
            i2i = init_img_path.is_some(),
            arg_count = args.len(),
            "running sd-cli"
        );

        let started = Instant::now();
        run_sd_cli(cmd, model, RUN_TIMEOUT)?;
        let elapsed_ms = started.elapsed().as_millis() as u64;

        let bytes = std::fs::read(&out_path)
            .with_context(|| format!("reading sd-cli output at {}", out_path.display()))?;
        info!(
            target: TRACE_TARGET,
            op = "dispatch",
            model,
            elapsed_ms,
            bytes = bytes.len(),
            "ok"
        );

        Ok(TaskResult::Image {
            bytes,
            ext: out_ext,
        })
    }
}

/// Run `sd_cli` to its end, `timeout` at most: `Ok` once it exited 0.  An error says how it ended
/// and its last error line, or the last thing it said.
fn run_sd_cli(sd_cli: Command, model: &str, timeout: Duration) -> Result<()> {
    let program = sd_cli.get_program().to_owned();
    let started = Instant::now();
    let mut last_error = None;
    let ended = stream::run(sd_cli, timeout, |pipe, line| {
        debug!(target: TRACE_TARGET, op = "output", "{line}");
        if pipe == Pipe::Stderr {
            last_error = Some(line.to_string());
        }
    })
    .with_context(|| format!("running {}", program.display()))?;
    let (how, tail) = match ended {
        Ended::Exited { status, .. } if status.success() => return Ok(()),
        Ended::Exited { status, tail } => (stream::describe(&status), tail),
        Ended::TimedOut { tail } | Ended::Stopped { tail } => (
            format!("no picture after {} min, killed", timeout.as_secs() / 60),
            tail,
        ),
    };
    warn!(
        target: TRACE_TARGET,
        op = "spawn",
        model,
        elapsed_ms = started.elapsed().as_millis() as u64,
        how,
        output = %tail,
        "sd-cli failed"
    );
    let said = last_error
        .as_deref()
        .or_else(|| tail.lines().last())
        .unwrap_or("it said nothing");
    bail!("sd-cli failed ({how}): {said}")
}

/// Map a requested image extension onto one `sd-cli` can encode, defaulting to
/// `webp`. Keeps the returned `TaskResult` ext in lock-step with the bytes.
fn normalize_output_ext(ext: &str) -> String {
    match ext.trim().to_ascii_lowercase().as_str() {
        "png" => "png",
        "jpg" | "jpeg" => "jpg",
        "bmp" => "bmp",
        _ => "webp",
    }
    .to_string()
}

impl Engine for SdCppEngine {
    fn name(&self) -> &'static str {
        "sdcpp"
    }

    fn capabilities(&self) -> EngineCapabilities {
        // Image kind only.  The studio's selection is kind-based now
        // and the offer carries the model-source, so we don't need to
        // enumerate model names ourselves.  We still list a single
        // sentinel string so downstream code that reads
        // `supportedModels` for display sees "any sd-cpp model".
        let mut map: BTreeMap<TaskKind, Vec<String>> = BTreeMap::new();
        map.insert(TaskKind::Image, vec!["sd-cpp:*".to_string()]);
        EngineCapabilities {
            supported_models_per_kind: map,
        }
    }

    fn dispatch(&self, _model: &str, _task: Task) -> Result<TaskResult> {
        bail!(
            "sdcpp engine requires a ModelSource on the offer; legacy push-based offers \
             (no modelSource) cannot be served - re-promote the job through the studio"
        )
    }

    fn dispatch_with_source(
        &self,
        model: &str,
        task: Task,
        source: &ModelSource,
    ) -> Result<TaskResult> {
        match task {
            Task::Image(p) => self.dispatch_image(model, p, source),
            other => {
                // Surface the rejection at this engine's own target,
                // matching the onnx/llama/whisper/candle engines.
                // Without it an operator filtering
                // `RUST_LOG=studio_worker::engine::sdcpp=debug` sees
                // nothing when sdcpp refuses a non-image task.
                let kind = other.kind();
                warn!(
                    target: TRACE_TARGET,
                    op = "dispatch",
                    model,
                    kind = kind.as_str(),
                    "sdcpp engine only serves image jobs"
                );
                Err(crate::engine::UnsupportedTask::new("sdcpp", kind).into())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

// The per-job scratch cleanup primitives (`remove_temp_file` +
// `TempFileGuard`) live in `engine::download` so this engine and the
// onnx engine share one tested implementation.

fn file_for_role(files: &[(ModelFileRole, PathBuf)], role: ModelFileRole) -> Option<&Path> {
    files
        .iter()
        .find(|(r, _)| *r == role)
        .map(|(_, p)| p.as_path())
}

/// An image model's files, by the flag sd-cli loads each with
/// ([model source](../../docs/runtime/model-source.md)).
#[derive(Debug, Clone, Copy, PartialEq)]
struct ImageModelFiles<'a> {
    /// The diffusion weights (`--diffusion-model`), or a full checkpoint (`--model`).
    diffusion_model: &'a Path,
    /// Whether `diffusion_model` is a full checkpoint.
    full_checkpoint: bool,
    vae: Option<&'a Path>,
    /// The LLM text encoder (`--llm`).
    text_encoder: Option<&'a Path>,
    /// The LLM text encoder's vision tower (`--llm_vision`).
    text_encoder_vision: Option<&'a Path>,
    /// FLUX.1's CLIP-L text encoder (`--clip_l`).
    clip_l: Option<&'a Path>,
    /// FLUX.1's T5-XXL text encoder (`--t5xxl`).
    t5xxl: Option<&'a Path>,
}

impl<'a> ImageModelFiles<'a> {
    /// Standalone diffusion weights and nothing else.
    #[cfg(test)]
    fn of(diffusion_model: &'a Path) -> Self {
        Self {
            diffusion_model,
            full_checkpoint: false,
            vae: None,
            text_encoder: None,
            text_encoder_vision: None,
            clip_l: None,
            t5xxl: None,
        }
    }

    /// A model's downloaded files by role.  A `diffusion-model` file is the standalone diffusion
    /// weights, used with split vae and encoders; a `model` file is a full checkpoint.  The
    /// explicit diffusion-model role wins.
    fn from_files(files: &'a [(ModelFileRole, PathBuf)]) -> Result<Self> {
        let diffusion_only = file_for_role(files, ModelFileRole::DiffusionModel);
        let diffusion_model = diffusion_only
            .or_else(|| file_for_role(files, ModelFileRole::Model))
            .ok_or_else(|| anyhow!("modelSource has no diffusion-model / model file"))?;
        Ok(Self {
            diffusion_model,
            full_checkpoint: diffusion_only.is_none(),
            vae: file_for_role(files, ModelFileRole::Vae),
            text_encoder: file_for_role(files, ModelFileRole::TextEncoder),
            text_encoder_vision: file_for_role(files, ModelFileRole::TextEncoderVision),
            clip_l: file_for_role(files, ModelFileRole::TextEncoderClipL),
            t5xxl: file_for_role(files, ModelFileRole::TextEncoderT5xxl),
        })
    }
}

/// The LoRA prompt-tag stem for a resolved file: its file name without the
/// `.safetensors` / `.ckpt` / `.gguf` extension.  `None` for a name sd-cli
/// cannot address as a LoRA.
fn lora_stem(path: &Path) -> Option<&str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(ext.as_str(), "safetensors" | "ckpt" | "gguf") {
        return None;
    }
    path.file_stem()?.to_str().filter(|stem| !stem.is_empty())
}

/// How an option's value is written as an `sd-cli` flag value.
#[derive(Debug, Clone, Copy)]
enum FlagValue {
    /// A whole number.
    Whole,
    /// Any finite number.
    Number,
    /// A word such as `karras` or `dpm++2m`: letters, digits and `_ + . -`, never a leading `-`.
    Word,
}

/// The `sd-cli` flag of every option on `engine::options::SD_CPP_KEYS` that is not a typed field.
const SD_CLI_FLAGS: [(&str, &str, FlagValue); 11] = [
    ("clip_skip", "--clip-skip", FlagValue::Whole),
    ("eta", "--eta", FlagValue::Number),
    ("guidance", "--guidance", FlagValue::Number),
    ("img_cfg_scale", "--img-cfg-scale", FlagValue::Number),
    ("rng", "--rng", FlagValue::Word),
    ("sampler_rng", "--sampler-rng", FlagValue::Word),
    ("scheduler", "--scheduler", FlagValue::Word),
    ("skip_layer_end", "--skip-layer-end", FlagValue::Number),
    ("skip_layer_start", "--skip-layer-start", FlagValue::Number),
    ("slg_scale", "--slg-scale", FlagValue::Number),
    ("timestep_shift", "--timestep-shift", FlagValue::Whole),
];

/// A job's model options as `sd-cli` takes them: the three that override typed fields, and the
/// flags of the rest.  `sd-cli` checks the values' ranges; the worker checks their shape.
#[derive(Debug, Clone, Default, PartialEq)]
struct SdOptions {
    steps: Option<u32>,
    cfg_scale: Option<f32>,
    sampling_method: Option<String>,
    flags: Vec<OsString>,
}

impl SdOptions {
    fn parse(options: &ModelOptions) -> Result<Self, OptionRefusal> {
        let mut parsed = Self::default();
        for (key, value) in options {
            match key.as_str() {
                "steps" => {
                    parsed.steps = Some(
                        value
                            .as_u64()
                            .filter(|n| *n >= 1)
                            .and_then(|n| u32::try_from(n).ok())
                            .ok_or_else(|| shape(key, "a whole number from 1", value))?,
                    )
                }
                "cfg_scale" => parsed.cfg_scale = Some(number(key, value)? as f32),
                "sampling_method" => parsed.sampling_method = Some(word(key, value)?),
                _ => {
                    let Some((_, flag, kind)) = SD_CLI_FLAGS.iter().find(|(k, ..)| k == key) else {
                        return Err(OptionRefusal(format!(
                            "the sdcpp engine does not take the option {key}"
                        )));
                    };
                    let text = match kind {
                        FlagValue::Whole => value
                            .as_i64()
                            .ok_or_else(|| shape(key, "a whole number", value))?
                            .to_string(),
                        FlagValue::Number => number(key, value)?.to_string(),
                        FlagValue::Word => word(key, value)?,
                    };
                    parsed.flags.push((*flag).into());
                    parsed.flags.push(text.into());
                }
            }
        }
        Ok(parsed)
    }
}

fn shape(key: &str, what: &str, value: &serde_json::Value) -> OptionRefusal {
    OptionRefusal(format!("the option {key} must be {what}, not {value}"))
}

fn number(key: &str, value: &serde_json::Value) -> Result<f64, OptionRefusal> {
    value
        .as_f64()
        .filter(|n| n.is_finite())
        .ok_or_else(|| shape(key, "a number", value))
}

fn word(key: &str, value: &serde_json::Value) -> Result<String, OptionRefusal> {
    value
        .as_str()
        .filter(|w| {
            !w.is_empty()
                && !w.starts_with('-')
                && w.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_+.-".contains(c))
        })
        .map(str::to_string)
        .ok_or_else(|| shape(key, "a word", value))
}

/// Resolve final per-job width / height / steps / cfg / sampler /
/// negative-prompt by layering `params` over `source.cli_defaults`
/// with the agreed precedence (per-job override beats model default
/// beats engine fallback).  Pure for testability.
fn resolve_image_args(
    params: &ImageParams,
    source: &ModelSource,
    options: &SdOptions,
) -> ResolvedImageArgs {
    let width = if params.width > 0 {
        params.width
    } else if source.cli_defaults.width > 0 {
        source.cli_defaults.width
    } else {
        1024
    };
    let height = if params.height > 0 {
        params.height
    } else if source.cli_defaults.height > 0 {
        source.cli_defaults.height
    } else {
        1024
    };
    // Steps: per-job override wins (treat the deserialiser default of
    // 20 as "caller didn't pick" so the model's tuned step count
    // doesn't get clobbered by a stale default).
    let steps = if let Some(steps) = options.steps {
        steps
    } else if params.steps > 0 && params.steps != 20 {
        params.steps
    } else if source.cli_defaults.steps > 0 {
        source.cli_defaults.steps
    } else {
        STEPS_FALLBACK
    };
    let source_cfg = if source.cli_defaults.cfg_scale > 0.0 {
        source.cli_defaults.cfg_scale
    } else {
        1.0
    };
    let cfg_scale = options
        .cfg_scale
        .or(params.cfg_scale.filter(|v| *v > 0.0))
        .unwrap_or(source_cfg);
    let sampling_method = options
        .sampling_method
        .clone()
        .or_else(|| params.sampling_method.clone())
        .or_else(|| source.cli_defaults.sampling_method.clone());
    ResolvedImageArgs {
        width,
        height,
        steps,
        cfg_scale,
        sampling_method,
    }
}

/// Resolved per-job sd-cli numerics.  Output of [`resolve_image_args`].
#[derive(Debug, Clone, PartialEq)]
struct ResolvedImageArgs {
    width: u32,
    height: u32,
    steps: u32,
    cfg_scale: f32,
    sampling_method: Option<String>,
}

/// Build the full `sd-cli` argv for one image job.  Pure (no I/O):
/// the caller resolves files / out-path / init-image-path, this
/// function only assembles the flag list so it can be asserted in
/// unit tests without spawning the binary.
// The i2i paths are each optional and independent; grouping them adds indirection without
// improving readability (mirrors the `#[allow]` already used in ws::session).
#[allow(clippy::too_many_arguments)]
fn build_sdcli_args(
    params: &ImageParams,
    source: &ModelSource,
    files: &ImageModelFiles,
    out_path: &Path,
    init_img_path: Option<&Path>,
    mask_path: Option<&Path>,
    ref_img_path: Option<&Path>,
    loras: &[&Path],
    options: &SdOptions,
) -> Vec<OsString> {
    let resolved = resolve_image_args(params, source, options);
    let mut args: Vec<OsString> = Vec::with_capacity(32);

    args.extend(model_file_args(files));
    // LoRA pass-through: every LoRA of a model shares its cache directory, so
    // one `--lora-model-dir` suffices; each file is named by a
    // `<lora:stem:weight>` prompt tag appended to the positive prompt.  A file
    // whose name has no recognised extension is skipped.
    let lora_weight = source.cli_defaults.lora_weight.unwrap_or(1.0);
    let mut lora_tags: Vec<String> = Vec::new();
    let mut lora_dir: Option<&Path> = None;
    for lora in loras {
        let Some(stem) = lora_stem(lora) else {
            continue;
        };
        if lora_dir.is_none() {
            lora_dir = lora.parent();
        }
        lora_tags.push(format!("<lora:{stem}:{lora_weight}>"));
    }
    if let Some(dir) = lora_dir {
        args.push("--lora-model-dir".into());
        args.push(dir.into());
    }
    args.push("-p".into());
    if lora_tags.is_empty() {
        args.push((&params.prompt as &str).into());
    } else {
        args.push(format!("{} {}", params.prompt, lora_tags.join(" ")).into());
    }
    if let Some(neg) = params.negative_prompt.as_deref() {
        if !neg.is_empty() {
            args.push("--negative-prompt".into());
            args.push(neg.into());
        }
    }
    if let Some(reference) = ref_img_path {
        // Reference / instruction-edit mode (Qwen-Image-Edit, Flux Kontext): the model regenerates
        // the image from the reference per the prompt. Mutually exclusive with the `--init-img`
        // img2img path. A `--mask` is honoured here too: it constrains the edit to the masked
        // region (white = editable) and leaves the rest, so the studio can place the edit inside
        // the author's drawn shape. No `--strength` (that's an img2img-only knob).
        args.push("-r".into());
        args.push(reference.into());
        if let Some(mask) = mask_path {
            args.push("--mask".into());
            args.push(mask.into());
        }
    } else if let Some(init) = init_img_path {
        args.push("--init-img".into());
        args.push(init.into());
        // `--strength` only makes sense alongside an init image
        // (sd-cli ignores it otherwise).
        let strength = params.denoise.unwrap_or(DEFAULT_STRENGTH);
        args.push("--strength".into());
        args.push(strength.to_string().into());
        // Mask-guided inpaint: only valid with an init image.
        if let Some(mask) = mask_path {
            args.push("--mask".into());
            args.push(mask.into());
        }
    }
    args.push("--cfg-scale".into());
    args.push(resolved.cfg_scale.to_string().into());
    args.push("--steps".into());
    args.push(resolved.steps.to_string().into());
    args.push("-W".into());
    args.push(resolved.width.to_string().into());
    args.push("-H".into());
    args.push(resolved.height.to_string().into());
    args.push("-o".into());
    args.push(out_path.into());
    if let Some(seed) = params.seed {
        args.push("--seed".into());
        args.push(seed.to_string().into());
    }
    if let Some(method) = resolved.sampling_method.as_deref() {
        args.push("--sampling-method".into());
        args.push(method.into());
    }
    args.extend(options.flags.iter().cloned());
    args.extend(model_flag_args(source));
    args
}

/// The model's files, as `sd-cli` and `sd-server` load them.  Load time: part of the warm key.
fn model_file_args(files: &ImageModelFiles) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::with_capacity(12);
    // A full checkpoint loads via `-m`/`--model`; standalone diffusion weights via
    // `--diffusion-model` (alongside split vae/clip files).
    args.push(
        if files.full_checkpoint {
            "--model"
        } else {
            "--diffusion-model"
        }
        .into(),
    );
    args.push(files.diffusion_model.into());
    for (flag, path) in [
        ("--vae", files.vae),
        ("--llm", files.text_encoder),
        ("--llm_vision", files.text_encoder_vision),
        ("--clip_l", files.clip_l),
        ("--t5xxl", files.t5xxl),
    ] {
        if let Some(path) = path {
            args.push(flag.into());
            args.push(path.into());
        }
    }
    args
}

/// The model-level flags from the registry, and the flags safe on every box.  Load time: part
/// of the warm key.
fn model_flag_args(source: &ModelSource) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::with_capacity(10);
    // Flow / instruction-edit model flags (model-level constants from the registry). Only emitted
    // when the model declares them, so SDXL-style models are unaffected.
    if let Some(shift) = source.cli_defaults.flow_shift {
        args.push("--flow-shift".into());
        args.push(shift.to_string().into());
    }
    if source.cli_defaults.zero_cond_t == Some(true) {
        args.push("--model-args".into());
        args.push("qwen_image_zero_cond_t=true".into());
    }
    if source.cli_defaults.offload_to_cpu == Some(true) {
        args.push("--offload-to-cpu".into());
    }
    if source.cli_defaults.mmap == Some(true) {
        args.push("--mmap".into());
    }
    if let Some(budget) = source.cli_defaults.max_vram_gib {
        args.push("--max-vram".into());
        args.push(budget.to_string().into());
    }
    // VRAM-saving flags that are safe on every box.
    args.push("--diffusion-fa".into());
    args
}

/// What a warm server is started with beyond its port: the load-time arguments, then the model's
/// defaults (each request sets its own values on top).
fn warm_start_args(load_args: &[OsString], source: &ModelSource) -> Vec<OsString> {
    let defaults = resolve_image_args(&ImageParams::default(), source, &SdOptions::default());
    let mut args = load_args.to_vec();
    args.push("--cfg-scale".into());
    args.push(defaults.cfg_scale.to_string().into());
    args.push("--steps".into());
    args.push(defaults.steps.to_string().into());
    args.push("-W".into());
    args.push(defaults.width.to_string().into());
    args.push("-H".into());
    args.push(defaults.height.to_string().into());
    if let Some(method) = defaults.sampling_method {
        args.push("--sampling-method".into());
        args.push(method.into());
    }
    // `sd-server` searches this folder, whole, for every picture; by default, the daemon's own.
    args.push("--lora-model-dir".into());
    args.push("".into());
    args
}

/// How long a job's model may stay warm, when the job may run on a warm server
/// (docs/engines/sdcpp.md#warm-server): the model sets `keepWarmSeconds` and no LoRA, the job sets
/// no option passed as an `sd-cli` flag, and its format is one `sd-server` encodes.
fn warm_keep(
    params: &ImageParams,
    source: &ModelSource,
    has_loras: bool,
    options: &SdOptions,
) -> Option<std::time::Duration> {
    let seconds = source.cli_defaults.keep_warm_seconds.filter(|s| *s > 0)?;
    if has_loras
        || !options.flags.is_empty()
        || warm_output_format(&normalize_output_ext(&params.ext)).is_none()
    {
        return None;
    }
    Some(std::time::Duration::from_secs(u64::from(seconds)))
}

/// `sd-server`'s name for an output extension; `None` for one it does not encode.
fn warm_output_format(ext: &str) -> Option<&'static str> {
    match ext {
        "png" => Some("png"),
        "jpg" => Some("jpeg"),
        "webp" => Some("webp"),
        _ => None,
    }
}

/// One job's warm request, resolved exactly as `build_sdcli_args` resolves it for `sd-cli`.
fn warm_request(
    params: &ImageParams,
    source: &ModelSource,
    options: &SdOptions,
) -> Result<sd_server::WarmRequest> {
    let resolved = resolve_image_args(params, source, options);
    Ok(sd_server::WarmRequest {
        prompt: params.prompt.clone(),
        negative_prompt: params.negative_prompt.clone().filter(|n| !n.is_empty()),
        width: resolved.width,
        height: resolved.height,
        steps: resolved.steps,
        cfg_scale: resolved.cfg_scale,
        sampling_method: resolved.sampling_method,
        seed: params.seed,
        output_format: warm_output_format(&normalize_output_ext(&params.ext))
            .unwrap_or("webp")
            .to_string(),
        edit: warm_edit(params)?,
    })
}

/// The pictures of a job, as `build_sdcli_args` uses them: a reference goes before an init image,
/// and a mask needs one of the two.
fn warm_edit(params: &ImageParams) -> Result<Option<WarmEdit>> {
    let picture = |url: &Option<String>, role: &str| -> Result<Option<Vec<u8>>> {
        url.as_deref()
            .filter(|url| !url.is_empty())
            .map(job_input::picture)
            .transpose()
            .with_context(|| format!("the {role} image cannot be used"))
    };
    let base = if let Some(reference) = picture(&params.ref_image_url, "ref")? {
        EditBase::Reference(reference)
    } else if let Some(init) = picture(&params.init_image_url, "init")? {
        EditBase::Init {
            picture: init,
            strength: params.denoise.unwrap_or(DEFAULT_STRENGTH),
        }
    } else {
        return Ok(None);
    };
    let mask = picture(&params.mask_url, "mask")?;
    Ok(Some(WarmEdit { base, mask }))
}

/// Point the per-job `Command`'s dynamic linker at the shared library
/// that ships next to an auto-provisioned `sd-cli` (Linux / macOS).
/// No-op on Windows (sibling DLLs resolve automatically) and when the
/// resolved binary has no sibling library (operator wrapper-script
/// installs manage their own load path).  Prepends to any inherited
/// value so a pre-set `LD_LIBRARY_PATH` isn't clobbered.
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn apply_library_path(cmd: &mut Command, sd_cli: &Path) {
    let Some((var, dir)) = sd_provision::library_path_env(sd_cli) else {
        return;
    };
    let value = match std::env::var_os(var) {
        Some(existing) => {
            let mut paths = vec![dir.clone()];
            paths.extend(std::env::split_paths(&existing));
            // `join_paths` only fails if a path contains the platform
            // separator; fall back to our dir alone, the entry that
            // matters for finding the sibling library.
            std::env::join_paths(paths).unwrap_or_else(|_| dir.into_os_string())
        }
        None => dir.into_os_string(),
    };
    cmd.env(var, value);
}

/// The operator's explicit `STUDIO_WORKER_SD_CLI` override, when it names a file.
/// Excluded from coverage: reads the process environment.
#[cfg_attr(coverage_nightly, coverage(off))]
fn env_sd_cli() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var("STUDIO_WORKER_SD_CLI").ok()?);
    path.is_file().then_some(path)
}

/// An implicitly installed `sd-cli`: `~/.local/bin`, then `$PATH`.  Excluded
/// from coverage: touches host paths, and CI doesn't ship `sd-cli`.
#[cfg_attr(coverage_nightly, coverage(off))]
fn implicit_sd_cli() -> Option<PathBuf> {
    let bin = sd_provision::binary_name();
    if let Some(home) = std::env::var_os("HOME") {
        let candidate = PathBuf::from(home).join(".local/bin").join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    which(bin)
}

/// `$PATH` lookup for a bare binary name.  Excluded from coverage
/// for the same reason as `implicit_sd_cli`.
#[cfg_attr(coverage_nightly, coverage(off))]
fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for entry in std::env::split_paths(&path) {
        let candidate = entry.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ModelCliDefaults, ModelEngine, ModelFile, ModelFileRole};
    use tempfile::tempdir;

    fn fake_source(files: Vec<ModelFile>) -> ModelSource {
        ModelSource {
            engine: ModelEngine::SdCpp,
            files,
            cli_defaults: ModelCliDefaults {
                cfg_scale: 1.0,
                steps: 8,
                width: 1024,
                height: 1024,
                sampling_method: Some("euler".to_string()),
                ..Default::default()
            },
        }
    }

    #[test]
    fn flux1_roles_read_their_wire_names_and_load_with_clip_l_and_t5xxl() {
        // docs/runtime/model-source.md: `text-encoder-clip-l` is `--clip_l`, `text-encoder-t5xxl`
        // is `--t5xxl`.
        let roles: Vec<ModelFileRole> =
            serde_json::from_str(r#"["text-encoder-clip-l", "text-encoder-t5xxl"]"#).unwrap();
        assert_eq!(
            roles,
            vec![
                ModelFileRole::TextEncoderClipL,
                ModelFileRole::TextEncoderT5xxl
            ]
        );
        assert_eq!(
            serde_json::to_string(&ModelFileRole::TextEncoderT5xxl).unwrap(),
            "\"text-encoder-t5xxl\""
        );
        let files = vec![
            (ModelFileRole::TextEncoderT5xxl, PathBuf::from("/t5.gguf")),
            (ModelFileRole::DiffusionModel, PathBuf::from("/flux1.gguf")),
            (
                ModelFileRole::TextEncoderClipL,
                PathBuf::from("/clip_l.safetensors"),
            ),
            (ModelFileRole::Vae, PathBuf::from("/ae.safetensors")),
        ];
        let model_files = ImageModelFiles::from_files(&files).unwrap();
        assert_eq!(model_files.clip_l, Some(Path::new("/clip_l.safetensors")));
        assert_eq!(model_files.t5xxl, Some(Path::new("/t5.gguf")));
        assert!(!model_files.full_checkpoint);
        assert_eq!(
            args_to_strings(&model_file_args(&model_files)),
            [
                "--diffusion-model",
                "/flux1.gguf",
                "--vae",
                "/ae.safetensors",
                "--clip_l",
                "/clip_l.safetensors",
                "--t5xxl",
                "/t5.gguf",
            ]
        );
    }

    #[test]
    fn model_files_fall_back_to_a_full_checkpoint_and_need_one_of_the_two() {
        let files = vec![(ModelFileRole::Model, PathBuf::from("/sdxl.safetensors"))];
        let model_files = ImageModelFiles::from_files(&files).unwrap();
        assert!(model_files.full_checkpoint);
        assert_eq!(model_files.diffusion_model, Path::new("/sdxl.safetensors"));
        let none = vec![(ModelFileRole::Vae, PathBuf::from("/vae.safetensors"))];
        assert!(ImageModelFiles::from_files(&none).is_err());
    }

    #[test]
    fn file_for_role_picks_matching_file() {
        let files = vec![
            (ModelFileRole::DiffusionModel, PathBuf::from("/d.gguf")),
            (ModelFileRole::Vae, PathBuf::from("/v.safetensors")),
        ];
        assert_eq!(
            file_for_role(&files, ModelFileRole::DiffusionModel),
            Some(Path::new("/d.gguf"))
        );
        assert_eq!(
            file_for_role(&files, ModelFileRole::Vae),
            Some(Path::new("/v.safetensors"))
        );
        assert!(file_for_role(&files, ModelFileRole::TextEncoder).is_none());
    }

    #[test]
    fn ensure_files_skips_already_present() {
        let dir = tempdir().unwrap();
        let cached = dir.path().join("cached.gguf");
        std::fs::write(&cached, b"already here").unwrap();
        let engine = SdCppEngine::with_paths(PathBuf::from("/usr/bin/true"), dir.path().into());
        let source = fake_source(vec![ModelFile {
            role: ModelFileRole::DiffusionModel,
            url: "https://example.invalid/cached.gguf".into(),
            filename: "cached.gguf".into(),
            approx_bytes: None,
            sha256: None,
        }]);
        // The file sits in the legacy flat cache; ensure_files must
        // reuse it in place (no per-model-dir re-download).
        let resolved = engine
            .ensure_files("z-image-turbo", &source)
            .expect("cached file used");
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].0, ModelFileRole::DiffusionModel);
        assert_eq!(resolved[0].1, cached);
        // Untouched on disk — our "download" never ran.
        assert_eq!(std::fs::read(&cached).unwrap(), b"already here");
    }

    #[test]
    fn dispatch_rejects_non_image_tasks() {
        use crate::types::AudioTtsParams;
        let dir = tempdir().unwrap();
        let engine = SdCppEngine::with_paths(PathBuf::from("/usr/bin/true"), dir.path().into());
        let task = Task::AudioTts(AudioTtsParams {
            text: "hi".into(),
            voice: "v".into(),
            ext: "wav".into(),
            ..Default::default()
        });
        let source = fake_source(vec![]);
        let err = engine
            .dispatch_with_source("anything", task, &source)
            .unwrap_err();
        assert!(err.to_string().contains("cannot serve audio_tts"));
    }

    #[cfg(unix)]
    fn sd_cli(script: &str) -> Command {
        let mut command = crate::process::command("sh");
        command.args(["-c", script]);
        command
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_picture_says_how_sd_cli_ended_and_its_last_error() {
        let failure = |script: &str| {
            run_sd_cli(sd_cli(script), "flux", RUN_TIMEOUT)
                .unwrap_err()
                .to_string()
        };
        assert!(run_sd_cli(sd_cli("echo done"), "flux", RUN_TIMEOUT).is_ok());
        assert_eq!(
            failure("echo sampling; echo 'out of device memory' >&2; exit 1"),
            "sd-cli failed (exit 1): out of device memory"
        );
        assert_eq!(
            failure("echo loading the weights; kill -9 $$"),
            "sd-cli failed (killed by signal 9): loading the weights"
        );
        assert_eq!(failure("exit 2"), "sd-cli failed (exit 2): it said nothing");
    }

    #[cfg(unix)]
    #[test]
    fn a_picture_that_never_ends_is_given_up() {
        let started = Instant::now();
        let hung = sd_cli("echo 'step 3 of 20'; exec sleep 30");
        let why = run_sd_cli(hung, "flux", Duration::from_millis(300)).unwrap_err();
        assert_eq!(
            why.to_string(),
            "sd-cli failed (no picture after 0 min, killed): step 3 of 20"
        );
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_missing_sd_cli_is_named() {
        let missing = crate::process::command("/no/such/sd-cli");
        let why = run_sd_cli(missing, "flux", RUN_TIMEOUT).unwrap_err();
        assert_eq!(why.to_string(), "running /no/such/sd-cli");
    }

    // The legacy `dispatch_requires_model_source` test is gone: the
    // trait signature now takes `&ModelSource` so the compiler enforces
    // it at every call site.  No runtime fallback to police.

    // -----------------------------------------------------------------
    // Warm server (docs/engines/sdcpp.md#warm-server)
    // -----------------------------------------------------------------

    fn warm_source(seconds: Option<u32>) -> ModelSource {
        let mut source = fake_source(vec![]);
        source.cli_defaults.keep_warm_seconds = seconds;
        source.cli_defaults.mmap = Some(true);
        source
    }

    fn plain_params() -> ImageParams {
        ImageParams {
            prompt: "a lighthouse".into(),
            ext: "webp".into(),
            ..Default::default()
        }
    }

    #[test]
    fn warm_keep_needs_keep_warm_seconds_above_zero() {
        let params = plain_params();
        assert_eq!(
            warm_keep(
                &params,
                &warm_source(Some(300)),
                false,
                &SdOptions::default()
            ),
            Some(std::time::Duration::from_secs(300))
        );
        assert_eq!(
            warm_keep(&params, &warm_source(Some(0)), false, &SdOptions::default()),
            None
        );
        assert_eq!(
            warm_keep(&params, &warm_source(None), false, &SdOptions::default()),
            None
        );
    }

    #[test]
    fn warm_keep_takes_edits_and_refuses_loras_and_formats_sd_server_cannot_encode() {
        let source = warm_source(Some(300));
        let with = |edit: fn(&mut ImageParams)| {
            let mut params = plain_params();
            edit(&mut params);
            warm_keep(&params, &source, false, &SdOptions::default())
        };
        assert!(with(|p| p.init_image_url = Some(PICTURE.into())).is_some());
        assert!(with(|p| p.ref_image_url = Some(PICTURE.into())).is_some());
        assert!(with(|p| p.mask_url = Some(PICTURE.into())).is_some());
        assert!(with(|p| p.ext = "jpg".into()).is_some());
        assert_eq!(with(|p| p.ext = "bmp".into()), None);
        assert_eq!(
            warm_keep(&plain_params(), &source, true, &SdOptions::default()),
            None
        );
    }

    /// Inline pictures, of the bytes 1 2 3 and 4 5 6.
    const PICTURE: &str = "data:image/png;base64,AQID";
    const MASK: &str = "data:image/png;base64,BAUG";

    fn warm_edit_of(edit: fn(&mut ImageParams)) -> Option<WarmEdit> {
        let mut params = plain_params();
        edit(&mut params);
        warm_edit(&params).unwrap()
    }

    #[test]
    fn a_warm_edit_starts_from_the_reference_before_the_init_picture_like_sd_cli() {
        assert_eq!(
            warm_edit_of(|p| {
                p.ref_image_url = Some(PICTURE.into());
                p.init_image_url = Some(MASK.into());
                p.mask_url = Some(MASK.into());
            }),
            Some(WarmEdit {
                base: EditBase::Reference(vec![1, 2, 3]),
                mask: Some(vec![4, 5, 6]),
            })
        );
    }

    #[test]
    fn a_warm_init_picture_takes_the_jobs_strength_or_sd_clis_own() {
        let strength = |edit: fn(&mut ImageParams)| match warm_edit_of(edit).unwrap().base {
            EditBase::Init { strength, .. } => strength,
            EditBase::Reference(_) => panic!("an init picture became a reference"),
        };
        assert_eq!(strength(|p| p.init_image_url = Some(PICTURE.into())), 0.75);
        assert_eq!(
            strength(|p| {
                p.init_image_url = Some(PICTURE.into());
                p.denoise = Some(0.4);
            }),
            0.4
        );
    }

    #[test]
    fn a_mask_without_a_picture_and_empty_addresses_make_no_warm_edit() {
        assert_eq!(warm_edit_of(|_| {}), None);
        assert_eq!(warm_edit_of(|p| p.mask_url = Some(MASK.into())), None);
        assert_eq!(
            warm_edit_of(|p| {
                p.init_image_url = Some(String::new());
                p.ref_image_url = Some(String::new());
            }),
            None
        );
    }

    #[test]
    fn a_warm_edit_names_the_picture_it_cannot_read() {
        let mut params = plain_params();
        params.ref_image_url = Some(PICTURE.into());
        params.mask_url = Some("data:image/png;base64,%%%".into());
        let error = format!("{:#}", warm_edit(&params).unwrap_err());
        assert!(error.contains("the mask image cannot be used"), "{error}");
    }

    #[test]
    fn warm_start_args_are_the_load_args_then_the_model_defaults() {
        let source = warm_source(Some(300));
        let mut load = model_file_args(&ImageModelFiles {
            vae: Some(Path::new("/vae.safetensors")),
            text_encoder: Some(Path::new("/qwen3.gguf")),
            ..ImageModelFiles::of(Path::new("/flux.gguf"))
        });
        load.extend(model_flag_args(&source));
        let args = args_to_strings(&warm_start_args(&load, &source));
        assert_eq!(&args[..load.len()], &args_to_strings(&load)[..]);
        assert_eq!(
            args[idx_after(&args, "--diffusion-model").unwrap()],
            "/flux.gguf"
        );
        assert_eq!(args[idx_after(&args, "--llm").unwrap()], "/qwen3.gguf");
        assert!(args.contains(&"--mmap".to_string()));
        assert!(args.contains(&"--diffusion-fa".to_string()));
        assert_eq!(args[idx_after(&args, "--steps").unwrap()], "8");
        assert_eq!(args[idx_after(&args, "-W").unwrap()], "1024");
        assert_eq!(
            args[idx_after(&args, "--sampling-method").unwrap()],
            "euler"
        );
        assert!(!args.contains(&"-p".to_string()));
        assert!(!args.contains(&"-o".to_string()));
    }

    #[test]
    fn a_warm_server_searches_no_folder_for_loras() {
        let args = args_to_strings(&warm_start_args(&[], &warm_source(Some(300))));
        assert_eq!(
            idx_after(&args, "--lora-model-dir").map(|at| args[at].as_str()),
            Some("")
        );
    }

    #[test]
    fn the_sd_cli_argv_is_the_file_args_then_the_job_then_the_flag_args() {
        let source = warm_source(Some(300));
        let params = plain_params();
        let files = model_file_args(&ImageModelFiles::of(Path::new("/flux.gguf")));
        let flags = model_flag_args(&source);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/flux.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        assert_eq!(&args[..files.len()], &files[..]);
        assert_eq!(&args[args.len() - flags.len()..], &flags[..]);
    }

    #[test]
    fn a_warm_request_resolves_like_sd_cli() {
        let source = warm_source(Some(300));
        let mut params = plain_params();
        params.seed = Some(42);
        params.negative_prompt = Some(String::new());
        params.ext = "jpg".into();
        params.ref_image_url = Some(PICTURE.into());
        let request = warm_request(&params, &source, &SdOptions::default()).unwrap();
        let argv = args_to_strings(&build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/flux.gguf")),
            Path::new("/tmp/out.jpg"),
            None,
            None,
            None,
            &[],
            &SdOptions::default(),
        ));
        assert_eq!(
            request.steps.to_string(),
            argv[idx_after(&argv, "--steps").unwrap()]
        );
        assert_eq!(
            request.width.to_string(),
            argv[idx_after(&argv, "-W").unwrap()]
        );
        assert_eq!(
            request.height.to_string(),
            argv[idx_after(&argv, "-H").unwrap()]
        );
        assert_eq!(
            request.cfg_scale.to_string(),
            argv[idx_after(&argv, "--cfg-scale").unwrap()]
        );
        assert_eq!(request.seed, Some(42));
        assert_eq!(request.negative_prompt, None);
        assert_eq!(request.output_format, "jpeg");
        assert_eq!(request.prompt, "a lighthouse");
        assert_eq!(request.edit, warm_edit(&params).unwrap());
    }

    // -----------------------------------------------------------------
    // Model options (docs/engines/sdcpp.md#model-options)
    // -----------------------------------------------------------------

    fn options(value: serde_json::Value) -> crate::engine::options::ModelOptions {
        serde_json::from_value(value).unwrap()
    }

    fn parsed(value: serde_json::Value) -> SdOptions {
        SdOptions::parse(&options(value)).unwrap()
    }

    fn argv_with(options: &SdOptions) -> Vec<String> {
        args_to_strings(&build_sdcli_args(
            &plain_params(),
            &fake_source(vec![]),
            &ImageModelFiles::of(Path::new("/flux.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &[],
            options,
        ))
    }

    #[test]
    fn each_option_becomes_its_sd_cli_flag() {
        let argv = argv_with(&parsed(serde_json::json!({
            "scheduler": "karras", "clip_skip": 2, "guidance": 3.5, "eta": 0.5,
            "img_cfg_scale": 1.5, "slg_scale": 2.5, "skip_layer_start": 0.01,
            "skip_layer_end": 0.2, "rng": "cpu", "sampler_rng": "cuda", "timestep_shift": 250
        })));
        for (flag, value) in [
            ("--scheduler", "karras"),
            ("--clip-skip", "2"),
            ("--guidance", "3.5"),
            ("--eta", "0.5"),
            ("--img-cfg-scale", "1.5"),
            ("--slg-scale", "2.5"),
            ("--skip-layer-start", "0.01"),
            ("--skip-layer-end", "0.2"),
            ("--rng", "cpu"),
            ("--sampler-rng", "cuda"),
            ("--timestep-shift", "250"),
        ] {
            assert_eq!(argv[idx_after(&argv, flag).unwrap()], value, "{flag}");
        }
    }

    #[test]
    fn every_key_on_the_allowlist_has_a_flag_or_a_typed_field() {
        for key in crate::engine::options::SD_CPP_KEYS {
            let value = match key {
                "scheduler" | "rng" | "sampler_rng" | "sampling_method" => {
                    serde_json::json!("euler")
                }
                _ => serde_json::json!(2),
            };
            let one = SdOptions::parse(&options(serde_json::json!({ key: value })));
            assert!(one.is_ok(), "{key}: {one:?}");
        }
    }

    #[test]
    fn steps_guidance_and_sampler_options_override_the_job_and_the_model() {
        let mut params = plain_params();
        params.steps = 30;
        params.cfg_scale = Some(7.0);
        params.sampling_method = Some("euler_a".into());
        let opts = parsed(serde_json::json!({
            "steps": 20, "cfg_scale": 4.5, "sampling_method": "dpm++2m"
        }));
        let resolved = resolve_image_args(&params, &fake_source(vec![]), &opts);
        assert_eq!(resolved.steps, 20);
        assert_eq!(resolved.cfg_scale, 4.5);
        assert_eq!(resolved.sampling_method.as_deref(), Some("dpm++2m"));
        assert!(opts.flags.is_empty());
    }

    #[test]
    fn an_option_of_the_wrong_shape_is_refused_by_name() {
        for (value, needle) in [
            (
                serde_json::json!({ "clip_skip": "two" }),
                "clip_skip must be a whole number",
            ),
            (
                serde_json::json!({ "steps": 0 }),
                "steps must be a whole number from 1",
            ),
            (
                serde_json::json!({ "steps": 2.5 }),
                "steps must be a whole number from 1",
            ),
            (serde_json::json!({ "eta": "x" }), "eta must be a number"),
            (
                serde_json::json!({ "scheduler": "--output" }),
                "scheduler must be a word",
            ),
            (
                serde_json::json!({ "scheduler": 3 }),
                "scheduler must be a word",
            ),
            (serde_json::json!({ "made_up": 1 }), "made_up"),
        ] {
            let refusal = SdOptions::parse(&options(value)).unwrap_err();
            assert!(refusal.0.contains(needle), "{refusal} lacks {needle}");
        }
    }

    #[test]
    fn a_job_with_flag_options_skips_the_warm_server_and_one_with_overrides_keeps_it() {
        let source = warm_source(Some(300));
        let flags = parsed(serde_json::json!({ "scheduler": "karras" }));
        assert_eq!(warm_keep(&plain_params(), &source, false, &flags), None);
        let overrides = parsed(serde_json::json!({ "steps": 12, "cfg_scale": 2.0 }));
        assert!(warm_keep(&plain_params(), &source, false, &overrides).is_some());
        let request = warm_request(&plain_params(), &source, &overrides).unwrap();
        assert_eq!((request.steps, request.cfg_scale), (12, 2.0));
    }

    // -----------------------------------------------------------------
    // Pure arg-builder tests — lock down the sd-cli invocation contract
    // without needing the binary on the box.
    // -----------------------------------------------------------------

    fn args_to_strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect()
    }

    fn idx_after(args: &[String], flag: &str) -> Option<usize> {
        args.iter().position(|a| a == flag).map(|i| i + 1)
    }

    #[test]
    fn build_sdcli_args_includes_required_flags() {
        let params = ImageParams {
            prompt: "hello".into(),
            width: 768,
            height: 512,
            steps: 20, // "caller didn't pick" → source default wins
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles {
                vae: Some(Path::new("/v.safetensors")),
                text_encoder: Some(Path::new("/llm.gguf")),
                ..ImageModelFiles::of(Path::new("/d.gguf"))
            },
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(s[idx_after(&s, "--diffusion-model").unwrap()], "/d.gguf");
        assert_eq!(s[idx_after(&s, "--vae").unwrap()], "/v.safetensors");
        assert_eq!(s[idx_after(&s, "--llm").unwrap()], "/llm.gguf");
        assert_eq!(s[idx_after(&s, "-p").unwrap()], "hello");
        assert_eq!(s[idx_after(&s, "-W").unwrap()], "768");
        assert_eq!(s[idx_after(&s, "-H").unwrap()], "512");
        // source default cfg_scale=1.0
        assert_eq!(s[idx_after(&s, "--cfg-scale").unwrap()], "1");
        // source default steps=8 wins (param.steps==20 treated as default)
        assert_eq!(s[idx_after(&s, "--steps").unwrap()], "8");
        assert_eq!(s[idx_after(&s, "--sampling-method").unwrap()], "euler");
        assert_eq!(s[idx_after(&s, "-o").unwrap()], "/tmp/out.webp");
        assert!(s.contains(&"--diffusion-fa".to_string()));
        // Never includes init-only flags when no init image present.
        assert!(!s.contains(&"--init-img".to_string()));
        assert!(!s.contains(&"--strength".to_string()));
    }

    #[test]
    fn build_sdcli_args_includes_negative_prompt_when_set() {
        let params = ImageParams {
            prompt: "hi".into(),
            negative_prompt: Some("text, watermark, low quality".into()),
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(
            s[idx_after(&s, "--negative-prompt").unwrap()],
            "text, watermark, low quality"
        );
    }

    #[test]
    fn build_sdcli_args_omits_negative_prompt_when_empty_string() {
        let params = ImageParams {
            prompt: "hi".into(),
            negative_prompt: Some(String::new()),
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert!(!s.contains(&"--negative-prompt".to_string()));
    }

    #[test]
    fn build_sdcli_args_includes_init_image_and_strength() {
        let params = ImageParams {
            prompt: "hi".into(),
            denoise: Some(0.55),
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            Some(Path::new("/tmp/init.webp")),
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(s[idx_after(&s, "--init-img").unwrap()], "/tmp/init.webp");
        assert_eq!(s[idx_after(&s, "--strength").unwrap()], "0.55");
        // No mask supplied → no inpaint flag.
        assert!(!s.contains(&"--mask".to_string()));
    }

    #[test]
    fn build_sdcli_args_includes_mask_for_inpaint() {
        let params = ImageParams {
            prompt: "remove the tree".into(),
            denoise: Some(0.8),
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            Some(Path::new("/tmp/init.webp")),
            Some(Path::new("/tmp/mask.png")),
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(s[idx_after(&s, "--init-img").unwrap()], "/tmp/init.webp");
        assert_eq!(s[idx_after(&s, "--mask").unwrap()], "/tmp/mask.png");
        assert_eq!(s[idx_after(&s, "--strength").unwrap()], "0.8");
    }

    #[test]
    fn build_sdcli_args_uses_model_flag_for_full_checkpoint() {
        let params = ImageParams {
            prompt: "hi".into(),
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles {
                vae: Some(Path::new("/v.safetensors")),
                full_checkpoint: true,
                ..ImageModelFiles::of(Path::new("/checkpoint.safetensors"))
            },
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        // A full checkpoint loads via -m/--model, not --diffusion-model.
        assert_eq!(
            s[idx_after(&s, "--model").unwrap()],
            "/checkpoint.safetensors"
        );
        assert!(!s.contains(&"--diffusion-model".to_string()));
    }

    #[test]
    fn build_sdcli_args_defaults_denoise_when_init_image_present_but_denoise_none() {
        let params = ImageParams {
            prompt: "hi".into(),
            denoise: None,
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            Some(Path::new("/tmp/init.webp")),
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(s[idx_after(&s, "--strength").unwrap()], "0.75");
    }

    #[test]
    fn build_sdcli_args_per_job_cfg_scale_overrides_model_default() {
        let params = ImageParams {
            prompt: "hi".into(),
            cfg_scale: Some(7.5),
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(s[idx_after(&s, "--cfg-scale").unwrap()], "7.5");
    }

    #[test]
    fn build_sdcli_args_per_job_sampling_method_overrides_model_default() {
        let params = ImageParams {
            prompt: "hi".into(),
            sampling_method: Some("dpm++2m".into()),
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(s[idx_after(&s, "--sampling-method").unwrap()], "dpm++2m");
    }

    #[test]
    fn build_sdcli_args_per_job_steps_overrides_when_non_default() {
        let params = ImageParams {
            prompt: "hi".into(),
            steps: 30, // != 20 → treat as caller override
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(s[idx_after(&s, "--steps").unwrap()], "30");
    }

    #[test]
    fn build_sdcli_args_seed_included_when_set() {
        let params = ImageParams {
            prompt: "hi".into(),
            seed: Some(42),
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(s[idx_after(&s, "--seed").unwrap()], "42");
    }

    /// A model source carrying the Qwen-Image-Edit flow flags.
    fn qwen_edit_source() -> ModelSource {
        ModelSource {
            engine: ModelEngine::SdCpp,
            files: vec![],
            cli_defaults: ModelCliDefaults {
                cfg_scale: 4.0,
                steps: 20,
                width: 1024,
                height: 1024,
                sampling_method: Some("euler".to_string()),
                flow_shift: Some(3.0),
                zero_cond_t: Some(true),
                offload_to_cpu: Some(true),
                ..Default::default()
            },
        }
    }

    #[test]
    fn build_sdcli_args_reference_mode_for_instruction_edit() {
        let params = ImageParams {
            prompt: "add a red beach ball".into(),
            denoise: Some(0.9),
            ..Default::default()
        };
        let source = qwen_edit_source();
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles {
                vae: Some(Path::new("/vae.safetensors")),
                text_encoder: Some(Path::new("/llm.gguf")),
                text_encoder_vision: Some(Path::new("/mmproj.gguf")),
                ..ImageModelFiles::of(Path::new("/qwen.gguf"))
            },
            Path::new("/tmp/out.webp"),
            None,
            Some(Path::new("/tmp/mask.png")),
            Some(Path::new("/tmp/ref.webp")),
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        // Reference mode: `-r` set, a `--mask` constrains the edit region, and the img2img-only
        // `--init-img` / `--strength` flags are suppressed.
        assert_eq!(s[idx_after(&s, "-r").unwrap()], "/tmp/ref.webp");
        assert_eq!(s[idx_after(&s, "--mask").unwrap()], "/tmp/mask.png");
        assert!(!s.contains(&"--init-img".to_string()));
        assert!(!s.contains(&"--strength".to_string()));
        // Vision encoder + Qwen flow flags emitted.
        assert_eq!(s[idx_after(&s, "--llm_vision").unwrap()], "/mmproj.gguf");
        assert_eq!(s[idx_after(&s, "--flow-shift").unwrap()], "3");
        // sd.cpp master-9xx dropped --qwen-image-zero-cond-t for a model arg.
        assert!(!s.contains(&"--qwen-image-zero-cond-t".to_string()));
        assert_eq!(
            s[idx_after(&s, "--model-args").unwrap()],
            "qwen_image_zero_cond_t=true"
        );
        assert!(s.contains(&"--offload-to-cpu".to_string()));
    }

    #[test]
    fn build_sdcli_args_emits_memory_budget_flags_from_the_registry() {
        let params = ImageParams {
            prompt: "Remove the red rowing boat".into(),
            ..Default::default()
        };
        let mut source = qwen_edit_source();
        source.cli_defaults.mmap = Some(true);
        source.cli_defaults.max_vram_gib = Some(12.0);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles {
                vae: Some(Path::new("/vae.safetensors")),
                text_encoder: Some(Path::new("/llm.gguf")),
                text_encoder_vision: Some(Path::new("/mmproj.gguf")),
                ..ImageModelFiles::of(Path::new("/qwen21.gguf"))
            },
            Path::new("/tmp/out.webp"),
            None,
            None,
            Some(Path::new("/tmp/ref.webp")),
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert!(s.contains(&"--mmap".to_string()));
        assert_eq!(s[idx_after(&s, "--max-vram").unwrap()], "12");
        // Mask-free reference edit: no --mask without a mask path.
        assert!(!s.contains(&"--mask".to_string()));
    }

    #[test]
    fn build_sdcli_args_omits_qwen_flags_for_plain_model() {
        let params = ImageParams {
            prompt: "hi".into(),
            ..Default::default()
        };
        // fake_source has no flow_shift / zero_cond_t / offload_to_cpu.
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert!(!s.contains(&"--flow-shift".to_string()));
        assert!(!s.contains(&"--qwen-image-zero-cond-t".to_string()));
        assert!(!s.contains(&"--offload-to-cpu".to_string()));
        assert!(!s.contains(&"--model-args".to_string()));
        assert!(!s.contains(&"--mmap".to_string()));
        assert!(!s.contains(&"--max-vram".to_string()));
        assert!(!s.contains(&"--llm_vision".to_string()));
        assert!(!s.contains(&"-r".to_string()));
    }

    #[test]
    fn build_sdcli_args_adds_lora_model_dir_and_prompt_tag() {
        let params = ImageParams {
            prompt: "a cat".into(),
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let loras = [Path::new("/models/marblesh.safetensors")];
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &loras,
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(s[idx_after(&s, "--lora-model-dir").unwrap()], "/models");
        assert_eq!(s[idx_after(&s, "-p").unwrap()], "a cat <lora:marblesh:1>");
    }

    #[test]
    fn build_sdcli_args_appends_lora_tags_in_source_order() {
        let params = ImageParams {
            prompt: "a cat".into(),
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let loras = [
            Path::new("/models/lightning.safetensors"),
            Path::new("/models/detail.ckpt"),
        ];
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &loras,
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(s[idx_after(&s, "--lora-model-dir").unwrap()], "/models");
        assert_eq!(
            s[idx_after(&s, "-p").unwrap()],
            "a cat <lora:lightning:1> <lora:detail:1>"
        );
    }

    #[test]
    fn build_sdcli_args_honours_explicit_lora_weight() {
        let params = ImageParams {
            prompt: "a cat".into(),
            ..Default::default()
        };
        let mut source = fake_source(vec![]);
        source.cli_defaults.lora_weight = Some(0.65);
        let loras = [Path::new("/models/qwen_edit_lightning.safetensors")];
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &loras,
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(
            s[idx_after(&s, "-p").unwrap()],
            "a cat <lora:qwen_edit_lightning:0.65>"
        );
    }

    #[test]
    fn build_sdcli_args_omits_lora_flags_without_lora_files() {
        let params = ImageParams {
            prompt: "a cat".into(),
            ..Default::default()
        };
        let source = fake_source(vec![]);
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &[],
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert!(!s.contains(&"--lora-model-dir".to_string()));
        assert_eq!(s[idx_after(&s, "-p").unwrap()], "a cat");
    }

    #[test]
    fn build_sdcli_args_skips_loras_without_a_known_stem() {
        let params = ImageParams {
            prompt: "a cat".into(),
            ..Default::default()
        };
        let source = fake_source(vec![]);
        // `.bin` and no-extension names can't be addressed as `<lora:stem:…>`; `.gguf` can.
        let loras = [
            Path::new("/models/opaque.bin"),
            Path::new("/models/noext"),
            Path::new("/models/turbo.gguf"),
        ];
        let args = build_sdcli_args(
            &params,
            &source,
            &ImageModelFiles::of(Path::new("/d.gguf")),
            Path::new("/tmp/out.webp"),
            None,
            None,
            None,
            &loras,
            &SdOptions::default(),
        );
        let s = args_to_strings(&args);
        assert_eq!(s[idx_after(&s, "-p").unwrap()], "a cat <lora:turbo:1>");
    }

    #[test]
    fn model_cli_defaults_parses_camel_case_lora_weight() {
        let defaults: ModelCliDefaults = serde_json::from_value(serde_json::json!({
            "cfgScale": 1.0,
            "steps": 8,
            "width": 1024,
            "height": 1024,
            "loraWeight": 0.75,
        }))
        .unwrap();
        assert_eq!(defaults.lora_weight, Some(0.75));
    }

    #[test]
    fn capabilities_advertises_only_image_kind() {
        let dir = tempdir().unwrap();
        let engine = SdCppEngine::with_paths(PathBuf::from("/usr/bin/true"), dir.path().into());
        let caps = engine.capabilities();
        assert!(caps
            .supported_models_per_kind
            .contains_key(&TaskKind::Image));
        assert_eq!(caps.supported_models_per_kind.len(), 1);
    }

    #[test]
    fn normalize_output_ext_honours_known_and_defaults_webp() {
        assert_eq!(normalize_output_ext("png"), "png");
        assert_eq!(normalize_output_ext("PNG"), "png");
        assert_eq!(normalize_output_ext("jpg"), "jpg");
        assert_eq!(normalize_output_ext("jpeg"), "jpg");
        assert_eq!(normalize_output_ext("bmp"), "bmp");
        assert_eq!(normalize_output_ext("webp"), "webp");
        assert_eq!(normalize_output_ext(""), "webp");
        assert_eq!(normalize_output_ext("gif"), "webp");
    }
}
