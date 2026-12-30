//! The torch engine: PyTorch models with custom CUDA extensions, a child process per run
//! (`docs/engines/torch.md`).  It serves the `mesh` kind (a picture in, a GLB out, with Pixal3D,
//! TRELLIS.2, Hunyuan3D 2.1, and TRELLIS.2 refined by UltraShape as a chain), the `svg` kind (a picture in, a drawing out, with
//! Unlimited-SVG), the `image` kind (words and a reference picture in, a picture out, with
//! Ideogram 4.6 dev) and the `audio_judge` kind (takes of a sound or a song in, what a judge says of
//! each out).
//!
//! It provisions everything it runs under `models_root` (`uv`, CUDA, an environment per recipe,
//! the weights), caps each run at the model's device-memory budget and never unloads a model it
//! did not load: admission happens before a job reaches it, as for every transient job.

pub mod chain;
pub mod cuda;
pub mod error;
pub mod layout;
pub mod platform;
pub mod provision;
pub mod recipe;
pub mod runner;
pub mod stream;
pub mod warm;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};

pub use error::TorchError;

use super::options::ModelOptions;
use super::{Engine, EngineCapabilities, UnsupportedTask};
use crate::audio_judge::{self, Hearing};
use crate::types::{
    AudioJudgeParams, ImageParams, MeshParams, ModelEngine, ModelSource, SvgParams, Task, TaskKind,
    TaskResult,
};
use layout::Layout;
use platform::Platform;
use provision::{CudaSource, Provisioner, UvSource};
use recipe::Recipe;
use runner::{Report, RunRequest};

/// Tracing target of the torch engine.  Stable, so operators can filter
/// `RUST_LOG=studio_worker::engine::torch=debug`.
pub const TRACE_TARGET: &str = "studio_worker::engine::torch";

/// Triangles in a web-sized GLB (Webber, 2026-10-20: "40k triangles, 1024 px texture, about 3 to
/// 8 MB").  Used when a model's `cliDefaults` set no `decimationTarget`.
/// Safe range 10 000..=1 000 000.
pub const WEB_GLB_TRIANGLES: u32 = 40_000;
/// Texture pixels per side in a web-sized GLB (Webber, 2026-10-20).  Used when a model's
/// `cliDefaults` set no `textureSize`.  Safe range 512..=4096.
pub const WEB_GLB_TEXTURE_PX: u32 = 1024;
/// The hottest sampling an svg job may ask: upstream advises at most 0.8, for photos.
/// Safe range 0..=2.
pub const MAX_SVG_TEMPERATURE: f32 = 1.0;
/// The longest a run may take before it is stopped: a Pixal3D run is about 3 minutes, Hunyuan3D
/// with CPU offload is slower, a photo's drawing about 3 minutes.  Provisioning has its own limit
/// per step.  Safe range 10..=55 min.
pub const RUN_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// The model id the engine advertises for its kinds: it serves whatever the studio's registry
/// names, by pipeline.
pub const MODEL_SENTINEL: &str = "torch:*";
/// The kinds the engine serves where it can run.
const KINDS: [TaskKind; 4] = [
    TaskKind::Mesh,
    TaskKind::Svg,
    TaskKind::Image,
    TaskKind::AudioJudge,
];
/// The judges, each a pipeline of its own; the studio's registry knows one by its ending.
pub const JUDGES: [&str; 1] = ["counting_judge"];

/// Main memory a judge takes, in GiB: 5.2 measured with 20 songs of three minutes at once.
const JUDGE_HOST_GIB: f32 = 5.5;

/// Main memory a judge takes, for admission; `None` for every other model.
pub fn judge_host_gib(source: &ModelSource) -> Option<f32> {
    if source.engine != ModelEngine::Torch {
        return None;
    }
    match Pipeline::parse(source.cli_defaults.pipeline.as_deref()?).ok()? {
        Pipeline::Judge(_) => Some(JUDGE_HOST_GIB),
        _ => None,
    }
}

/// How a model runs: its adapter in `python/pipelines/`, or a chain of them ([`chain`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pipeline {
    Pixal3d,
    Trellis2,
    Hunyuan3d,
    /// TRELLIS.2's shape, refined by UltraShape, textured by TRELLIS.2.
    Trellis2Ultrashape,
    UnlimitedSvg,
    Ideogram46,
    /// One of [`JUDGES`].
    Judge(&'static str),
}

impl Pipeline {
    pub fn parse(name: &str) -> Result<Self, TorchError> {
        match name {
            "pixal3d" => Ok(Pipeline::Pixal3d),
            "trellis2" => Ok(Pipeline::Trellis2),
            "hunyuan3d" => Ok(Pipeline::Hunyuan3d),
            "trellis2_ultrashape" => Ok(Pipeline::Trellis2Ultrashape),
            "unlimited_svg" => Ok(Pipeline::UnlimitedSvg),
            "ideogram46" => Ok(Pipeline::Ideogram46),
            other => JUDGES
                .into_iter()
                .find(|judge| *judge == other)
                .map(Pipeline::Judge)
                .ok_or_else(|| TorchError::UnknownPipeline(other.to_string())),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Pipeline::Pixal3d => "pixal3d",
            Pipeline::Trellis2 => "trellis2",
            Pipeline::Hunyuan3d => "hunyuan3d",
            Pipeline::Trellis2Ultrashape => "trellis2_ultrashape",
            Pipeline::UnlimitedSvg => "unlimited_svg",
            Pipeline::Ideogram46 => "ideogram46",
            Pipeline::Judge(judge) => judge,
        }
    }

    /// The kind of job it makes.
    pub fn kind(self) -> TaskKind {
        match self {
            Pipeline::Pixal3d
            | Pipeline::Trellis2
            | Pipeline::Hunyuan3d
            | Pipeline::Trellis2Ultrashape => TaskKind::Mesh,
            Pipeline::UnlimitedSvg => TaskKind::Svg,
            Pipeline::Ideogram46 => TaskKind::Image,
            Pipeline::Judge(_) => TaskKind::AudioJudge,
        }
    }

    /// The environment it runs in; none for a chain, whose steps each run in their own.
    pub fn recipe(self) -> Option<&'static Recipe> {
        match self {
            Pipeline::Pixal3d | Pipeline::Trellis2 => Some(&recipe::TRELLIS),
            Pipeline::Hunyuan3d => Some(&recipe::HUNYUAN3D),
            Pipeline::Trellis2Ultrashape => None,
            Pipeline::UnlimitedSvg => Some(&recipe::UNLIMITED_SVG),
            Pipeline::Ideogram46 => Some(&recipe::IDEOGRAM46),
            Pipeline::Judge(_) => Some(&recipe::LISTEN),
        }
    }
}

/// How a model runs, read from its `cliDefaults`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub pipeline: Pipeline,
    pub budget_gib: f32,
    pub steps: u32,
    pub guidance: f32,
    pub resolution: Option<u32>,
    pub low_vram: bool,
    pub decimation_target: u32,
    pub texture_size: u32,
    /// How long a judge stays loaded after a hearing ([`warm`]); none loads it for each.
    pub keep_warm: Option<Duration>,
}

impl Settings {
    pub fn of(source: &ModelSource) -> Result<Self, TorchError> {
        let defaults = &source.cli_defaults;
        let pipeline = defaults
            .pipeline
            .as_deref()
            .ok_or(TorchError::MissingDefault { field: "pipeline" })
            .and_then(Pipeline::parse)?;
        let budget_gib =
            defaults
                .max_vram_gib
                .filter(|gib| *gib > 0.0)
                .ok_or(TorchError::MissingDefault {
                    field: "maxVramGib",
                })?;
        Ok(Self {
            pipeline,
            budget_gib,
            steps: defaults.steps,
            guidance: defaults.cfg_scale,
            resolution: defaults.resolution,
            low_vram: defaults.low_vram.unwrap_or(false),
            decimation_target: defaults.decimation_target.unwrap_or(WEB_GLB_TRIANGLES),
            texture_size: defaults.texture_size.unwrap_or(WEB_GLB_TEXTURE_PX),
            keep_warm: defaults
                .keep_warm_seconds
                .filter(|seconds| *seconds > 0 && matches!(pipeline, Pipeline::Judge(_)))
                .map(|seconds| Duration::from_secs(seconds.into())),
        })
    }
}

pub struct TorchEngine {
    platform: Platform,
    layout: Layout,
    uv: UvSource,
    cuda: CudaSource,
    run_timeout: Duration,
}

impl TorchEngine {
    /// The engine for this machine: probes the GPU once.
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub fn new(models_root: &Path) -> Self {
        Self::with_platform(models_root, platform::probe())
    }

    /// The engine for a known platform, with the pinned `uv` and CUDA sources.
    pub fn with_platform(models_root: &Path, platform: Platform) -> Self {
        Self {
            platform,
            layout: Layout::new(models_root),
            uv: UvSource::from_env(),
            cuda: CudaSource::default(),
            run_timeout: RUN_TIMEOUT,
        }
    }

    /// Replace where `uv` and CUDA come from, and the run limit (tests).
    pub fn with_sources(mut self, uv: UvSource, cuda: CudaSource, run_timeout: Duration) -> Self {
        self.uv = uv;
        self.cuda = cuda;
        self.run_timeout = run_timeout;
        self
    }

    /// Settings of a model that makes `kind` jobs.
    fn settings_for(source: &ModelSource, kind: TaskKind) -> Result<Settings, TorchError> {
        let settings = Settings::of(source)?;
        let makes = settings.pipeline.kind();
        if makes != kind {
            return Err(TorchError::WrongPipeline {
                pipeline: settings.pipeline.name(),
                makes: makes.as_str(),
                asked: kind.as_str(),
            });
        }
        Ok(settings)
    }

    /// Run `settings`' pipeline on `inputs`: fetch and check the job's picture when it has one,
    /// then provision and run each of its steps, a step working on what the one before it wrote.
    /// Answers the last step's output and the report of the whole job.
    fn run_job(
        &self,
        model: &str,
        kind: TaskKind,
        settings: &Settings,
        inputs: JobInputs<'_>,
    ) -> Result<(Vec<u8>, Report)> {
        let steps = chain::steps(settings, inputs.options)?;
        let Some(capability) = self.platform.capability() else {
            return Err(UnsupportedTask::new("torch", kind).into());
        };
        let work = tempfile::Builder::new()
            .prefix(&format!("studio-worker-{kind}-"))
            .tempdir()
            .context("creating the job's temporary directory")?;
        let image = inputs
            .picture_url
            .map(|url| write_picture(url, work.path()))
            .transpose()?;
        let hearing = inputs
            .hearing
            .map(|params| write_hearing(params, work.path()))
            .transpose()?;
        tracing::info!(
            target: TRACE_TARGET,
            op = "run",
            kind = kind.as_str(),
            model,
            pipeline = settings.pipeline.name(),
            seed = inputs.seed,
            temperature = inputs.temperature,
            picture = image.is_some(),
            budget_gib = settings.budget_gib,
            steps = steps.len(),
            "job started"
        );
        let provisioner = Provisioner {
            layout: self.layout.clone(),
            capability: Some(capability),
            uv: self.uv.clone(),
            cuda: self.cuda.clone(),
            stop: settings
                .keep_warm
                .map(|_| warm::warm_runner().closing())
                .unwrap_or_default(),
        };
        let output = work.path().join(format!("output.{}", inputs.output_ext));
        let report = chain::run(
            &steps,
            work.path(),
            image.as_deref(),
            &output,
            |step, files| {
                let environment = provisioner.ensure(step.recipe)?;
                let request = RunRequest {
                    pipeline: step.module.into(),
                    image: files.image,
                    mesh: files.mesh,
                    cutout: files.cutout,
                    shape_only: step.shape_only,
                    prompt: inputs.prompt.map(str::to_string),
                    hearing: hearing.clone(),
                    width: inputs.size.map(|(width, _)| width),
                    height: inputs.size.map(|(_, height)| height),
                    output: files.output,
                    work_dir: work.path().to_path_buf(),
                    seed: inputs.seed,
                    steps: step.steps,
                    guidance: step.guidance,
                    resolution: step.resolution,
                    latents: step.latents,
                    low_vram: settings.low_vram,
                    decimation_target: step.decimation_target,
                    texture_size: step.texture_size,
                    temperature: inputs.temperature,
                    budget_gib: settings.budget_gib,
                    sources: environment
                        .sources
                        .iter()
                        .cloned()
                        .collect::<BTreeMap<_, _>>(),
                    pipelines_dir: self.layout.pipelines(),
                };
                match settings.keep_warm {
                    Some(keep) => warm::warm_runner().run(
                        warm::Launch {
                            model,
                            provisioner: &provisioner,
                            environment: &environment,
                        },
                        &request,
                        self.run_timeout,
                        keep,
                    ),
                    None => runner::run(&provisioner, &environment, &request, self.run_timeout),
                }
            },
        )?;
        let bytes = std::fs::read(&output)
            .with_context(|| format!("reading the runner's output {}", output.display()))?;
        Ok((bytes, report))
    }

    fn mesh(&self, model: &str, params: MeshParams, source: &ModelSource) -> Result<TaskResult> {
        let started = Instant::now();
        let settings = Self::settings_for(source, TaskKind::Mesh)?;
        let seed = params.seed.unwrap_or_else(random_seed);
        let (bytes, report) = self
            .run_job(
                model,
                TaskKind::Mesh,
                &settings,
                JobInputs {
                    options: &params.options,
                    ..JobInputs::picture(&params.image_url, seed, None, "glb")
                },
            )
            .and_then(|(bytes, report)| {
                crate::glb::check(&bytes).map_err(|e| TorchError::InvalidGlb(e.to_string()))?;
                Ok((bytes, report))
            })
            .inspect_err(|e| failed(model, TaskKind::Mesh, &settings, started, e))?;
        finished(
            model,
            TaskKind::Mesh,
            &settings,
            started,
            &report,
            bytes.len(),
        );
        Ok(TaskResult::Mesh {
            bytes,
            ext: "glb".into(),
        })
    }

    fn svg(&self, model: &str, params: SvgParams, source: &ModelSource) -> Result<TaskResult> {
        let started = Instant::now();
        let settings = Self::settings_for(source, TaskKind::Svg)?;
        let temperature = params.temperature.unwrap_or(0.0);
        if !(0.0..=MAX_SVG_TEMPERATURE).contains(&temperature) {
            return Err(TorchError::BadInput(format!(
                "temperature {temperature} is outside 0 to {MAX_SVG_TEMPERATURE}"
            ))
            .into());
        }
        // Greedy decoding uses no seed; sampling takes the runner's own.
        let (bytes, report) = self
            .run_job(
                model,
                TaskKind::Svg,
                &settings,
                JobInputs::picture(&params.image_url, 0, Some(temperature), "svg"),
            )
            .and_then(|(bytes, report)| {
                crate::svg::check(&bytes).map_err(|e| TorchError::InvalidSvg(e.to_string()))?;
                Ok((bytes, report))
            })
            .inspect_err(|e| failed(model, TaskKind::Svg, &settings, started, e))?;
        finished(
            model,
            TaskKind::Svg,
            &settings,
            started,
            &report,
            bytes.len(),
        );
        Ok(TaskResult::Svg {
            bytes,
            ext: "svg".into(),
        })
    }

    /// What a judge says of a hearing's takes.
    fn judge(
        &self,
        model: &str,
        params: AudioJudgeParams,
        source: &ModelSource,
    ) -> Result<TaskResult> {
        let started = Instant::now();
        let settings = Self::settings_for(source, TaskKind::AudioJudge)?;
        audio_judge::check(&params)?;
        let (json, report, bytes) = self
            .run_job(
                model,
                TaskKind::AudioJudge,
                &settings,
                JobInputs::hearing(&params),
            )
            .and_then(|(bytes, report)| {
                let hearing: Hearing = serde_json::from_slice(&bytes)
                    .map_err(|e| TorchError::InvalidHearing(e.to_string()))?;
                audio_judge::check_hearing(&hearing, &params)
                    .map_err(TorchError::InvalidHearing)?;
                Ok((serde_json::to_value(hearing)?, report, bytes.len()))
            })
            .inspect_err(|e| failed(model, TaskKind::AudioJudge, &settings, started, e))?;
        finished(
            model,
            TaskKind::AudioJudge,
            &settings,
            started,
            &report,
            bytes,
        );
        Ok(TaskResult::AudioJudge { json })
    }

    /// A picture from words, or an edit of the reference picture (`refImageUrl`) by them, at the
    /// task's size.  The model's own steps; no guidance, mask or init picture.
    fn image(&self, model: &str, params: ImageParams, source: &ModelSource) -> Result<TaskResult> {
        let started = Instant::now();
        let settings = Self::settings_for(source, TaskKind::Image)?;
        refuse_unsupported_image_inputs(&params)?;
        let seed = params.seed.unwrap_or_else(random_seed);
        let ext = image_extension(&params.ext);
        let size = (params.width, params.height);
        let (bytes, report) = self
            .run_job(
                model,
                TaskKind::Image,
                &settings,
                JobInputs {
                    hearing: None,
                    picture_url: params.ref_image_url.as_deref(),
                    prompt: Some(&params.prompt),
                    size: Some(size),
                    seed,
                    temperature: None,
                    output_ext: ext,
                    options: &NO_OPTIONS,
                },
            )
            .and_then(|(bytes, report)| {
                check_picture(&bytes, size).map_err(TorchError::InvalidImage)?;
                Ok((bytes, report))
            })
            .inspect_err(|e| failed(model, TaskKind::Image, &settings, started, e))?;
        finished(
            model,
            TaskKind::Image,
            &settings,
            started,
            &report,
            bytes.len(),
        );
        Ok(TaskResult::Image {
            bytes,
            ext: ext.into(),
        })
    }
}

/// What one job hands its pipeline besides the model's settings.
struct JobInputs<'a> {
    /// The job's picture: what a mesh or a drawing is made from, an image job's reference.
    picture_url: Option<&'a str>,
    /// What a judge hears.
    hearing: Option<&'a AudioJudgeParams>,
    prompt: Option<&'a str>,
    /// The size of an image job's picture.
    size: Option<(u32, u32)>,
    seed: u64,
    temperature: Option<f32>,
    /// The extension of the file the pipeline writes.
    output_ext: &'a str,
    /// The job's model options: a chain's stages ([`chain::steps`]).
    options: &'a ModelOptions,
}

/// The options of a job that carries none.
static NO_OPTIONS: ModelOptions = ModelOptions::new();

impl<'a> JobInputs<'a> {
    /// A job made from one picture (a mesh, a drawing).
    fn picture(url: &'a str, seed: u64, temperature: Option<f32>, output_ext: &'a str) -> Self {
        Self {
            picture_url: Some(url),
            hearing: None,
            prompt: None,
            size: None,
            seed,
            temperature,
            output_ext,
            options: &NO_OPTIONS,
        }
    }

    fn hearing(params: &'a AudioJudgeParams) -> Self {
        Self {
            picture_url: None,
            hearing: Some(params),
            prompt: None,
            size: None,
            // A judge answers from odds and speaks greedily: nothing is drawn by chance.
            seed: 0,
            temperature: None,
            output_ext: "json",
            options: &NO_OPTIONS,
        }
    }
}

fn random_seed() -> u64 {
    u64::from(getrandom::u32().unwrap_or(42))
}

/// Check that the job's inline picture is one, and write it into `dir`.  A picture that cannot be used fails the job for good.
fn write_picture(url: &str, dir: &Path) -> Result<std::path::PathBuf> {
    let picture =
        crate::vision::picture_bytes(url).map_err(|e| TorchError::BadInput(format!("{e:#}")))?;
    let extension = crate::engine::download::sniff_image_extension(&picture)
        .ok_or_else(|| TorchError::BadInput("not a PNG, JPEG or WebP picture".into()))?;
    image::load_from_memory(&picture)
        .map_err(|e| TorchError::BadInput(format!("the picture cannot be decoded: {e}")))?;
    let path = dir.join(format!("input.{extension}"));
    std::fs::write(&path, &picture).context("writing the picture")?;
    Ok(path)
}

/// Write a hearing into `dir` as the runner reads it: the task, each take named by its file, or by why
/// it was not read.  A hearing with no take to hear is refused for good.
fn write_hearing(params: &AudioJudgeParams, dir: &Path) -> Result<std::path::PathBuf> {
    let mut takes = Vec::with_capacity(params.takes.len());
    let mut refused = Vec::new();
    for (index, take) in params.takes.iter().enumerate() {
        takes.push(match audio_judge::read_take(take) {
            Ok((bytes, extension)) => {
                let path = dir.join(format!("take-{index:02}.{extension}"));
                std::fs::write(&path, bytes).context("writing a take")?;
                serde_json::json!({ "id": take.id, "path": path })
            }
            Err(why) => {
                refused.push(audio_judge::Verdict::Failed {
                    id: take.id.clone(),
                    failed: why.clone(),
                });
                serde_json::json!({ "id": take.id, "failed": why })
            }
        });
    }
    if refused.len() == takes.len() {
        audio_judge::refuse_deaf(&refused)?;
    }
    let task = serde_json::json!({
        "subject": params.subject,
        "brief": params.brief,
        "questions": params.questions,
        "captions": params.captions,
        "takes": takes,
        "notes": params.notes,
    });
    let path = dir.join("hearing.json");
    std::fs::write(&path, serde_json::to_vec(&task)?).context("writing the hearing")?;
    Ok(path)
}

/// An image job asks only what an instruction model can do: words, and a reference picture to edit.
fn refuse_unsupported_image_inputs(params: &ImageParams) -> Result<(), TorchError> {
    if params.prompt.trim().is_empty() {
        return Err(TorchError::BadInput("the prompt is empty".into()));
    }
    if params.mask_url.is_some() {
        return Err(TorchError::BadInput(
            "a torch image model edits by its words: it takes no mask".into(),
        ));
    }
    if params.init_image_url.is_some() {
        return Err(TorchError::BadInput(
            "a torch image model edits a reference picture (refImageUrl), not an init picture"
                .into(),
        ));
    }
    Ok(())
}

/// The picture format an image job writes: PNG, JPEG or WebP (the default).
fn image_extension(ext: &str) -> &'static str {
    match ext.trim().to_ascii_lowercase().as_str() {
        "png" => "png",
        "jpg" | "jpeg" => "jpg",
        _ => "webp",
    }
}

/// The runner's picture decodes and has the size the task asked.
fn check_picture(bytes: &[u8], (width, height): (u32, u32)) -> Result<(), String> {
    let picture = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    if (picture.width(), picture.height()) != (width, height) {
        return Err(format!(
            "{}x{}, not the {width}x{height} asked",
            picture.width(),
            picture.height()
        ));
    }
    Ok(())
}
fn failed(model: &str, kind: TaskKind, settings: &Settings, started: Instant, e: &anyhow::Error) {
    let permanent = e
        .downcast_ref::<TorchError>()
        .is_some_and(TorchError::is_permanent);
    tracing::warn!(
        target: TRACE_TARGET,
        op = "run",
        kind = kind.as_str(),
        model,
        pipeline = settings.pipeline.name(),
        seconds = started.elapsed().as_secs_f32(),
        permanent,
        error = %e,
        "job failed"
    );
}

fn finished(
    model: &str,
    kind: TaskKind,
    settings: &Settings,
    started: Instant,
    report: &Report,
    bytes: usize,
) {
    tracing::info!(
        target: TRACE_TARGET,
        op = "run",
        kind = kind.as_str(),
        model,
        pipeline = settings.pipeline.name(),
        seconds = started.elapsed().as_secs_f32(),
        run_seconds = report.seconds,
        triangles = report.triangles,
        tokens = report.tokens,
        pixels = report.pixels,
        takes = report.takes,
        bytes,
        vram_peak_gib = report.vram_peak_gib,
        "job finished"
    );
}

impl Engine for TorchEngine {
    fn name(&self) -> &'static str {
        "torch"
    }

    /// Offers of `torch` models route here only where they can run.
    fn model_engines(&self) -> Vec<ModelEngine> {
        match self.platform {
            Platform::Supported(_) => vec![ModelEngine::Torch],
            Platform::Unsupported(_) => Vec::new(),
        }
    }

    fn capabilities(&self) -> EngineCapabilities {
        let mut capabilities = EngineCapabilities::default();
        if let Platform::Supported(_) = self.platform {
            for kind in KINDS {
                capabilities
                    .supported_models_per_kind
                    .insert(kind, vec![MODEL_SENTINEL.to_string()]);
            }
        }
        capabilities
    }

    fn dispatch(&self, model: &str, _task: Task) -> Result<TaskResult> {
        bail!("the torch engine requires a ModelSource on the offer (model `{model}`)")
    }

    fn dispatch_with_source(
        &self,
        model: &str,
        task: Task,
        source: &ModelSource,
    ) -> Result<TaskResult> {
        match task {
            Task::Mesh(params) => self.mesh(model, params, source),
            Task::Svg(params) => self.svg(model, params, source),
            Task::Image(params) => self.image(model, params, source),
            Task::AudioJudge(params) => self.judge(model, params, source),
            other => Err(UnsupportedTask::new("torch", other.kind()).into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ModelCliDefaults, ModelEngine};
    use platform::ComputeCapability;

    const ADA: Platform = Platform::Supported(ComputeCapability { major: 8, minor: 9 });

    fn source(pipeline: Option<&str>, budget: Option<f32>) -> ModelSource {
        ModelSource {
            engine: ModelEngine::Torch,
            files: vec![],
            cli_defaults: ModelCliDefaults {
                cfg_scale: 7.5,
                steps: 12,
                width: 1024,
                height: 1024,
                pipeline: pipeline.map(str::to_string),
                max_vram_gib: budget,
                ..Default::default()
            },
        }
    }

    fn mesh_task(url: &str) -> Task {
        Task::Mesh(MeshParams {
            image_url: url.into(),
            seed: Some(1),
            ext: "glb".into(),
            ..Default::default()
        })
    }

    #[test]
    fn settings_read_the_cli_defaults_with_web_sized_defaults() {
        let settings = Settings::of(&source(Some("pixal3d"), Some(16.5))).unwrap();
        assert_eq!(settings.pipeline, Pipeline::Pixal3d);
        assert_eq!(settings.budget_gib, 16.5);
        assert_eq!(settings.decimation_target, WEB_GLB_TRIANGLES);
        assert_eq!(settings.texture_size, WEB_GLB_TEXTURE_PX);
        assert_eq!((settings.steps, settings.guidance), (12, 7.5));
        assert!(!settings.low_vram);
        let mut own = source(Some("hunyuan3d"), Some(16.0));
        own.cli_defaults.decimation_target = Some(100_000);
        own.cli_defaults.texture_size = Some(2048);
        own.cli_defaults.low_vram = Some(true);
        own.cli_defaults.resolution = Some(512);
        let settings = Settings::of(&own).unwrap();
        assert_eq!(
            (
                settings.decimation_target,
                settings.texture_size,
                settings.low_vram,
                settings.resolution
            ),
            (100_000, 2048, true, Some(512))
        );
        assert_eq!(settings.pipeline.recipe().unwrap().name, "hunyuan3d");
    }

    #[test]
    fn every_judge_ends_as_the_studio_knows_one_and_makes_hearings() {
        for name in JUDGES {
            assert!(name.ends_with("_judge"), "{name}");
            let judge = Pipeline::parse(name).unwrap();
            assert_eq!(judge.name(), name);
            assert_eq!(judge.kind(), TaskKind::AudioJudge);
            assert_eq!(judge.recipe().unwrap().name, "listen");
            assert!(runner::FILES
                .iter()
                .any(|(file, _)| *file == format!("pipelines/{name}.py")));
        }
    }

    #[test]
    fn only_a_judge_is_kept_warm() {
        let keep = |pipeline: &str, seconds: u32| {
            let mut own = source(Some(pipeline), Some(13.0));
            own.cli_defaults.keep_warm_seconds = Some(seconds);
            Settings::of(&own).unwrap().keep_warm
        };
        assert_eq!(keep(JUDGES[0], 120), Some(Duration::from_secs(120)));
        assert_eq!(keep(JUDGES[0], 0), None);
        assert_eq!(keep("trellis2", 120), None);
    }

    fn hearing(takes: &[&str]) -> AudioJudgeParams {
        serde_json::from_value(serde_json::json!({
            "subject": "sound",
            "brief": "a knock",
            "questions": [{ "id": "dry", "ask": "Is it dry?", "wants": "yes" }],
            "takes": takes
                .iter()
                .enumerate()
                .map(|(index, url)| serde_json::json!({ "id": format!("t{index}"), "url": url }))
                .collect::<Vec<_>>(),
        }))
        .unwrap()
    }

    #[test]
    fn a_hearing_is_written_with_each_take_by_its_file_or_its_failure() {
        let dir = tempfile::tempdir().unwrap();
        // "OggS" and "plain".
        let params = hearing(&[
            "data:audio/ogg;base64,T2dnUw==",
            "data:audio/wav;base64,cGxhaW4=",
        ]);
        let path = write_hearing(&params, dir.path()).unwrap();
        let task: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let file = task["takes"][0]["path"].as_str().unwrap();
        assert!(file.ends_with("take-00.ogg"));
        assert_eq!(std::fs::read(file).unwrap(), b"OggS");
        assert_eq!(
            task["takes"][1],
            serde_json::json!({ "id": "t1", "failed": "not a WAV, FLAC, MP3 or OGG file" })
        );
        assert_eq!(task["questions"][0]["wants"], "yes");
    }

    #[test]
    fn a_hearing_with_nothing_to_hear_is_refused_for_good() {
        let dir = tempfile::tempdir().unwrap();
        let params = hearing(&["data:audio/wav;base64,cGxhaW4="]);
        let error = write_hearing(&params, dir.path()).unwrap_err();
        assert!(crate::runtime::is_permanent_failure(&error), "{error}");
    }

    #[test]
    fn a_model_without_pipeline_or_budget_is_refused_for_good() {
        let missing = |s: ModelSource| Settings::of(&s).unwrap_err();
        assert!(matches!(
            missing(source(None, Some(16.0))),
            TorchError::MissingDefault { field: "pipeline" }
        ));
        assert!(matches!(
            missing(source(Some("pixal3d"), None)),
            TorchError::MissingDefault {
                field: "maxVramGib"
            }
        ));
        assert!(matches!(
            missing(source(Some("pixal3d"), Some(0.0))),
            TorchError::MissingDefault {
                field: "maxVramGib"
            }
        ));
        let unknown = missing(source(Some("sf3d"), Some(8.0)));
        assert!(unknown.is_permanent());
        assert!(unknown.to_string().contains("sf3d"));
    }

    fn svg_task(url: &str, temperature: Option<f32>) -> Task {
        Task::Svg(SvgParams {
            image_url: url.into(),
            temperature,
            ext: "svg".into(),
        })
    }

    #[test]
    fn each_pipeline_names_its_environment_and_the_kind_it_makes() {
        for (name, environment, kind) in [
            ("pixal3d", "trellis", TaskKind::Mesh),
            ("trellis2", "trellis", TaskKind::Mesh),
            ("hunyuan3d", "hunyuan3d", TaskKind::Mesh),
            ("unlimited_svg", "unlimited-svg", TaskKind::Svg),
            ("ideogram46", "ideogram46", TaskKind::Image),
        ] {
            let pipeline = Pipeline::parse(name).unwrap();
            assert_eq!(pipeline.name(), name);
            assert_eq!(pipeline.recipe().unwrap().name, environment);
            assert_eq!(pipeline.kind(), kind);
        }
    }

    #[test]
    fn the_chain_makes_meshes_and_has_no_environment_of_its_own() {
        let chain = Pipeline::parse("trellis2_ultrashape").unwrap();
        assert_eq!(chain.name(), "trellis2_ultrashape");
        assert_eq!(chain.kind(), TaskKind::Mesh);
        assert!(chain.recipe().is_none());
    }

    #[test]
    fn options_a_pipeline_does_not_take_are_refused_for_good_before_provisioning() {
        let dir = tempfile::tempdir().unwrap();
        let engine = TorchEngine::with_platform(dir.path(), ADA);
        let picture = {
            use base64::Engine as _;
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbImage::from_pixel(64, 64, image::Rgb([9, 9, 9]))
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(png.into_inner())
            )
        };
        let asked = |pipeline: &str, key: &str, value: serde_json::Value| {
            let task = Task::Mesh(MeshParams {
                image_url: picture.clone(),
                options: [(key.to_string(), value)].into(),
                ..Default::default()
            });
            engine
                .dispatch_with_source("x", task, &source(Some(pipeline), Some(13.0)))
                .unwrap_err()
        };
        let on_one_run = asked("trellis2", "refine", serde_json::json!(false));
        assert!(crate::runtime::is_permanent_failure(&on_one_run));
        assert_eq!(
            on_one_run.to_string(),
            "the trellis2 pipeline takes no options (it was given refine)"
        );
        let out_of_range = asked("trellis2_ultrashape", "refine_steps", serde_json::json!(0));
        assert!(crate::runtime::is_permanent_failure(&out_of_range));
        assert!(out_of_range.to_string().contains("refine_steps"));
        assert!(
            !dir.path().join("torch").exists(),
            "nothing was provisioned"
        );
    }

    #[test]
    fn a_pipeline_that_makes_another_kind_is_refused_for_good_before_provisioning() {
        let dir = tempfile::tempdir().unwrap();
        let engine = TorchEngine::with_platform(dir.path(), ADA);
        let drawing_on_a_mesh_model = engine
            .dispatch_with_source(
                "pixal3d",
                svg_task("data:,", None),
                &source(Some("pixal3d"), Some(16.0)),
            )
            .unwrap_err();
        assert!(crate::runtime::is_permanent_failure(
            &drawing_on_a_mesh_model
        ));
        assert_eq!(
            drawing_on_a_mesh_model.to_string(),
            "the torch pipeline `pixal3d` makes mesh jobs, not svg"
        );
        let mesh_on_a_drawing_model = engine
            .dispatch_with_source(
                "unlimited-svg",
                mesh_task("data:,"),
                &source(Some("unlimited_svg"), Some(13.5)),
            )
            .unwrap_err();
        assert!(crate::runtime::is_permanent_failure(
            &mesh_on_a_drawing_model
        ));
        assert!(
            !dir.path().join("torch").exists(),
            "nothing was provisioned"
        );
    }

    #[test]
    fn a_temperature_outside_its_range_is_refused_for_good_before_provisioning() {
        let dir = tempfile::tempdir().unwrap();
        let engine = TorchEngine::with_platform(dir.path(), ADA);
        for temperature in [-0.1, MAX_SVG_TEMPERATURE + 0.1, f32::NAN] {
            let err = engine
                .dispatch_with_source(
                    "unlimited-svg",
                    svg_task("data:,", Some(temperature)),
                    &source(Some("unlimited_svg"), Some(13.5)),
                )
                .unwrap_err();
            assert!(crate::runtime::is_permanent_failure(&err), "{err:#}");
            assert!(err.to_string().contains("temperature"), "{err:#}");
        }
        assert!(
            !dir.path().join("torch").exists(),
            "nothing was provisioned"
        );
    }

    #[test]
    fn a_machine_that_cannot_run_torch_is_offered_no_hearing_and_downloads_nothing() {
        let root = tempfile::tempdir().unwrap();
        let worker_on = |platform: Platform| {
            crate::engine::multi::MultiEngine::new(vec![
                Box::new(TorchEngine::with_platform(root.path(), platform)),
                Box::new(crate::engine::SyntheticEngine::new()),
            ])
        };
        let judge = crate::catalog::Catalog::seed()
            .get("counting-judge")
            .unwrap()
            .source
            .clone();
        // The studio offers a job only to a worker that names the engine of its model.
        assert!(worker_on(ADA).model_engines().contains(&judge.engine));
        for reason in ["Windows", "an older card", "no card"] {
            let worker = worker_on(Platform::Unsupported(reason.into()));
            assert!(!worker.model_engines().contains(&judge.engine), "{reason}");
            let hearing = Task::AudioJudge(hearing(&["data:audio/ogg;base64,T2dnUw=="]));
            let error = worker
                .dispatch_with_source("counting-judge", hearing, &judge)
                .unwrap_err();
            assert!(crate::runtime::is_permanent_failure(&error), "{error}");
        }
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn mesh_and_svg_are_advertised_only_where_they_can_run() {
        let dir = tempfile::tempdir().unwrap();
        let here = TorchEngine::with_platform(dir.path(), ADA);
        assert!(here.capabilities().supports(TaskKind::Mesh, MODEL_SENTINEL));
        assert!(here.capabilities().supports(TaskKind::Svg, MODEL_SENTINEL));
        assert!(here
            .capabilities()
            .supports(TaskKind::Image, MODEL_SENTINEL));
        assert_eq!(here.model_engines(), vec![ModelEngine::Torch]);
        let elsewhere =
            TorchEngine::with_platform(dir.path(), Platform::Unsupported("no GPU".into()));
        assert!(elsewhere
            .capabilities()
            .supported_models_per_kind
            .is_empty());
        assert!(elsewhere.model_engines().is_empty());
        let err = elsewhere
            .dispatch_with_source(
                "pixal3d",
                mesh_task("data:,"),
                &source(Some("pixal3d"), Some(16.0)),
            )
            .unwrap_err();
        assert!(crate::runtime::is_permanent_failure(&err), "{err}");
    }

    #[test]
    fn other_kinds_and_sourceless_jobs_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let engine = TorchEngine::with_platform(dir.path(), ADA);
        let image = Task::Image(Default::default());
        let err = engine
            .dispatch_with_source("x", image.clone(), &source(Some("pixal3d"), Some(16.0)))
            .unwrap_err();
        assert!(crate::runtime::is_permanent_failure(&err), "{err}");
        assert!(engine
            .dispatch("x", image)
            .unwrap_err()
            .to_string()
            .contains("ModelSource"));
        let speech = Task::AudioTts(Default::default());
        let err = engine
            .dispatch_with_source("x", speech, &source(Some("ideogram46"), Some(13.0)))
            .unwrap_err();
        assert!(crate::runtime::is_permanent_failure(&err), "{err}");
    }

    fn image_task(edit: impl FnOnce(&mut ImageParams)) -> Task {
        let mut params = ImageParams {
            prompt: "remove the blue mug".into(),
            ref_image_url: Some("data:,".into()),
            width: 1024,
            height: 768,
            seed: Some(7),
            ext: "webp".into(),
            ..Default::default()
        };
        edit(&mut params);
        Task::Image(params)
    }

    #[test]
    fn an_image_job_an_instruction_model_cannot_do_is_refused_for_good_before_provisioning() {
        let dir = tempfile::tempdir().unwrap();
        let engine = TorchEngine::with_platform(dir.path(), ADA);
        let ideogram = source(Some("ideogram46"), Some(13.0));
        for (task, why) in [
            (
                image_task(|p| p.prompt = "  ".into()),
                "the prompt is empty",
            ),
            (
                image_task(|p| p.mask_url = Some("https://studio/mask.png".into())),
                "takes no mask",
            ),
            (
                image_task(|p| p.init_image_url = Some("https://studio/base.png".into())),
                "not an init picture",
            ),
            (
                image_task(|p| p.ref_image_url = Some("data:image/png;base64,AAAA".into())),
                "picture",
            ),
        ] {
            let err = engine
                .dispatch_with_source("ideogram-4.6-dev", task, &ideogram)
                .unwrap_err();
            assert!(crate::runtime::is_permanent_failure(&err), "{err:#}");
            assert!(err.to_string().contains(why), "{err:#}");
        }
        let image_on_a_mesh_model = engine
            .dispatch_with_source(
                "pixal3d",
                image_task(|_| {}),
                &source(Some("pixal3d"), Some(16.0)),
            )
            .unwrap_err();
        assert_eq!(
            image_on_a_mesh_model.to_string(),
            "the torch pipeline `pixal3d` makes mesh jobs, not image"
        );
        assert!(
            !dir.path().join("torch").exists(),
            "nothing was provisioned"
        );
    }

    #[test]
    fn an_image_job_writes_png_jpeg_or_webp() {
        assert_eq!(image_extension("PNG"), "png");
        assert_eq!(image_extension("jpeg"), "jpg");
        assert_eq!(image_extension("jpg"), "jpg");
        assert_eq!(image_extension("webp"), "webp");
        assert_eq!(image_extension("bmp"), "webp");
    }

    #[test]
    fn the_picture_must_decode_at_the_size_asked() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(32, 24)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        assert_eq!(check_picture(&png, (32, 24)), Ok(()));
        assert_eq!(
            check_picture(&png, (64, 48)),
            Err("32x24, not the 64x48 asked".into())
        );
        assert!(check_picture(b"not a picture", (32, 24)).is_err());
    }

    #[test]
    fn a_picture_that_cannot_be_read_fails_for_good_before_provisioning() {
        let dir = tempfile::tempdir().unwrap();
        let engine = TorchEngine::with_platform(dir.path(), ADA);
        for url in [
            "data:image/png;base64,AAAA",
            "data:image/png;base64,aGVsbG8gd29ybGQ=",
        ] {
            let err = engine
                .dispatch_with_source(
                    "pixal3d",
                    mesh_task(url),
                    &source(Some("pixal3d"), Some(16.0)),
                )
                .unwrap_err();
            assert!(crate::runtime::is_permanent_failure(&err), "{err:#}");
            assert!(err.to_string().contains("picture"), "{err:#}");
            let err = engine
                .dispatch_with_source(
                    "unlimited-svg",
                    svg_task(url, None),
                    &source(Some("unlimited_svg"), Some(13.5)),
                )
                .unwrap_err();
            assert!(crate::runtime::is_permanent_failure(&err), "{err:#}");
            assert!(err.to_string().contains("picture"), "{err:#}");
        }
        assert!(
            !dir.path().join("torch").exists(),
            "nothing was provisioned"
        );
    }
}
