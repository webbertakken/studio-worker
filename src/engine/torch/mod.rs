//! The torch engine: PyTorch models with custom CUDA extensions, one child process per job
//! (`docs/engines/torch.md`).  It serves the `mesh` kind (a picture in, a GLB out, with Pixal3D,
//! TRELLIS.2 and Hunyuan3D 2.1) and the `svg` kind (a picture in, a drawing out, with
//! Unlimited-SVG).
//!
//! It provisions everything it runs under `models_root` (`uv`, CUDA, an environment per recipe,
//! the weights), caps each run at the model's device-memory budget and never unloads a model it
//! did not load: admission happens before a job reaches it, as for every transient job.

pub mod cuda;
pub mod error;
pub mod layout;
pub mod platform;
pub mod provision;
pub mod recipe;
pub mod runner;
pub mod stream;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};

pub use error::TorchError;

use super::{Engine, EngineCapabilities, UnsupportedTask};
use crate::types::{MeshParams, ModelEngine, ModelSource, SvgParams, Task, TaskKind, TaskResult};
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
const KINDS: [TaskKind; 2] = [TaskKind::Mesh, TaskKind::Svg];

/// A model's adapter in `python/pipelines/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pipeline {
    Pixal3d,
    Trellis2,
    Hunyuan3d,
    UnlimitedSvg,
}

impl Pipeline {
    pub fn parse(name: &str) -> Result<Self, TorchError> {
        match name {
            "pixal3d" => Ok(Pipeline::Pixal3d),
            "trellis2" => Ok(Pipeline::Trellis2),
            "hunyuan3d" => Ok(Pipeline::Hunyuan3d),
            "unlimited_svg" => Ok(Pipeline::UnlimitedSvg),
            other => Err(TorchError::UnknownPipeline(other.to_string())),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Pipeline::Pixal3d => "pixal3d",
            Pipeline::Trellis2 => "trellis2",
            Pipeline::Hunyuan3d => "hunyuan3d",
            Pipeline::UnlimitedSvg => "unlimited_svg",
        }
    }

    /// The kind of job it makes.
    pub fn kind(self) -> TaskKind {
        match self {
            Pipeline::Pixal3d | Pipeline::Trellis2 | Pipeline::Hunyuan3d => TaskKind::Mesh,
            Pipeline::UnlimitedSvg => TaskKind::Svg,
        }
    }

    /// The environment it runs in.
    pub fn recipe(self) -> &'static Recipe {
        match self {
            Pipeline::Pixal3d | Pipeline::Trellis2 => &recipe::TRELLIS,
            Pipeline::Hunyuan3d => &recipe::HUNYUAN3D,
            Pipeline::UnlimitedSvg => &recipe::UNLIMITED_SVG,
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

    /// Run `settings`' pipeline on the picture at `image_url`: fetch and check the picture,
    /// provision, run.  Answers the output's bytes and the runner's report.
    fn run_picture_job(
        &self,
        model: &str,
        kind: TaskKind,
        settings: &Settings,
        image_url: &str,
        seed: u64,
        temperature: Option<f32>,
    ) -> Result<(Vec<u8>, Report)> {
        let Some(capability) = self.platform.capability() else {
            return Err(UnsupportedTask::new("torch", kind).into());
        };
        let work = tempfile::Builder::new()
            .prefix(&format!("studio-worker-{kind}-"))
            .tempdir()
            .context("creating the job's temporary directory")?;
        let picture =
            crate::vision::fetch(image_url).map_err(|e| TorchError::BadInput(format!("{e:#}")))?;
        let extension = crate::engine::download::sniff_image_extension(&picture)
            .ok_or_else(|| TorchError::BadInput("not a PNG, JPEG or WebP picture".into()))?;
        image::load_from_memory(&picture)
            .map_err(|e| TorchError::BadInput(format!("the picture cannot be decoded: {e}")))?;
        let image = work.path().join(format!("input.{extension}"));
        std::fs::write(&image, &picture).context("writing the picture")?;
        tracing::info!(
            target: TRACE_TARGET,
            op = "run",
            kind = kind.as_str(),
            model,
            pipeline = settings.pipeline.name(),
            seed,
            temperature,
            budget_gib = settings.budget_gib,
            "job started"
        );
        let provisioner = Provisioner {
            layout: self.layout.clone(),
            capability: Some(capability),
            uv: self.uv.clone(),
            cuda: self.cuda.clone(),
        };
        let environment = provisioner.ensure(settings.pipeline.recipe())?;
        let output = work
            .path()
            .join(format!("output.{}", output_extension(kind)));
        let request = RunRequest {
            pipeline: settings.pipeline.name().into(),
            image,
            output: output.clone(),
            work_dir: work.path().to_path_buf(),
            seed,
            steps: settings.steps,
            guidance: settings.guidance,
            resolution: settings.resolution,
            low_vram: settings.low_vram,
            decimation_target: settings.decimation_target,
            texture_size: settings.texture_size,
            temperature,
            budget_gib: settings.budget_gib,
            sources: environment
                .sources
                .iter()
                .cloned()
                .collect::<BTreeMap<_, _>>(),
            pipelines_dir: self.layout.pipelines(),
        };
        let report = runner::run(&provisioner, &environment, &request, self.run_timeout)?;
        let bytes = std::fs::read(&output)
            .with_context(|| format!("reading the runner's output {}", output.display()))?;
        Ok((bytes, report))
    }

    fn mesh(&self, model: &str, params: MeshParams, source: &ModelSource) -> Result<TaskResult> {
        let started = Instant::now();
        let settings = Self::settings_for(source, TaskKind::Mesh)?;
        let seed = params
            .seed
            .unwrap_or_else(|| u64::from(getrandom::u32().unwrap_or(42)));
        let (bytes, report) = self
            .run_picture_job(
                model,
                TaskKind::Mesh,
                &settings,
                &params.image_url,
                seed,
                None,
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
            .run_picture_job(
                model,
                TaskKind::Svg,
                &settings,
                &params.image_url,
                0,
                Some(temperature),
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
}

/// The file a kind's pipeline writes.
fn output_extension(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Svg => "svg",
        _ => "glb",
    }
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
        assert_eq!(settings.pipeline.recipe().name, "hunyuan3d");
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
        ] {
            let pipeline = Pipeline::parse(name).unwrap();
            assert_eq!(pipeline.name(), name);
            assert_eq!(pipeline.recipe().name, environment);
            assert_eq!(pipeline.kind(), kind);
        }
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
    fn mesh_and_svg_are_advertised_only_where_they_can_run() {
        let dir = tempfile::tempdir().unwrap();
        let here = TorchEngine::with_platform(dir.path(), ADA);
        assert!(here.capabilities().supports(TaskKind::Mesh, MODEL_SENTINEL));
        assert!(here.capabilities().supports(TaskKind::Svg, MODEL_SENTINEL));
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
