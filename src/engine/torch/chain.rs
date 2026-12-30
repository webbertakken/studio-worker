//! What a job runs: one run of the runner, or a chain of them, each a stage in its own
//! environment (`docs/engines/torch.md`, "Chains").
//!
//! `trellis2_ultrashape` is the one chain: TRELLIS.2 makes the shape, UltraShape refines it,
//! TRELLIS.2 textures the result.  A job's options set each stage and switch the refine stage off.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::recipe::{self, Recipe};
use super::runner::Report;
use super::{Pipeline, Settings, TorchError, TRACE_TARGET};
use crate::engine::options::{ModelOptions, OptionRefusal};
use crate::job_progress::{self, JobStage};

/// The stages of a chain, as a job reports them.
pub const SHAPE: &str = "shape";
pub const REFINE: &str = "refine";
pub const TEXTURE: &str = "texture";

/// Sampling steps of the refine stage when a job sets none: upstream's default (12 is its
/// faster setting).  Safe range 1..=100.
pub const REFINE_STEPS: u32 = 50;
/// Guidance of the refine stage when a job sets none: upstream's.  Safe range 0..=20.
pub const REFINE_GUIDANCE: f32 = 5.0;
/// The marching-cubes grid of the refine stage when a job sets none: upstream's.
/// Safe range 256..=1536; device memory grows with it.
pub const REFINE_RESOLUTION: u32 = 1024;
/// Voxel tokens of the refine stage when a job sets none: half of upstream's 32768, which needs
/// more than 13 GiB in the denoiser; 16384 peaks at 9.8 GiB (measured, RTX 4090).
/// Safe range 4096..=32768.
pub const REFINE_LATENTS: u32 = 16384;
/// The grid the texture stage samples on when a job sets none.  TRELLIS.2 has a model for 512
/// and for 1024.
pub const TEXTURE_RESOLUTION: u32 = 512;

const SHAPE_RESOLUTIONS: [u32; 3] = [512, 1024, 1536];
const TEXTURE_RESOLUTIONS: [u32; 2] = [512, 1024];

/// One run of the runner: a module of `python/pipelines/` in its environment, and what it is asked.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// The stage the job enters with this step; none for a pipeline without stages.
    pub stage: Option<&'static str>,
    pub module: &'static str,
    pub recipe: &'static Recipe,
    pub steps: u32,
    pub guidance: f32,
    pub resolution: Option<u32>,
    /// Voxel tokens of a refine step.
    pub latents: Option<u32>,
    /// Stop at the shape, and keep the picture with its background removed for the steps after.
    pub shape_only: bool,
    /// Work on the mesh the step before wrote, with the picture that step cut out.
    pub takes_mesh: bool,
    pub decimation_target: u32,
    pub texture_size: u32,
}

impl Step {
    /// A run of `module` in `recipe`'s environment, as the model's `cliDefaults` set it.
    fn of(settings: &Settings, module: &'static str, recipe: &'static Recipe) -> Self {
        Self {
            stage: None,
            module,
            recipe,
            steps: settings.steps,
            guidance: settings.guidance,
            resolution: settings.resolution,
            latents: None,
            shape_only: false,
            takes_mesh: false,
            decimation_target: settings.decimation_target,
            texture_size: settings.texture_size,
        }
    }
}

/// The steps of the job `settings` and `options` describe, in order.  A pipeline that is one run
/// takes no options; the chain checks each of its own.
pub fn steps(settings: &Settings, options: &ModelOptions) -> Result<Vec<Step>, OptionRefusal> {
    if let Some(recipe) = settings.pipeline.recipe() {
        if let Some(key) = options.keys().next() {
            return Err(OptionRefusal(format!(
                "the {} pipeline takes no options (it was given {key})",
                settings.pipeline.name()
            )));
        }
        return Ok(vec![Step::of(settings, settings.pipeline.name(), recipe)]);
    }
    let asked = Asked(options);
    let shape = Step {
        stage: Some(SHAPE),
        steps: asked
            .whole("shape_steps", 1..=50)?
            .unwrap_or(settings.steps),
        guidance: asked
            .number("shape_guidance", 0.0..=20.0)?
            .unwrap_or(settings.guidance),
        resolution: asked
            .one_of("shape_resolution", &SHAPE_RESOLUTIONS)?
            .or(settings.resolution),
        shape_only: true,
        ..Step::of(settings, Pipeline::Trellis2.name(), &recipe::TRELLIS)
    };
    let refine = Step {
        stage: Some(REFINE),
        steps: asked
            .whole("refine_steps", 1..=100)?
            .unwrap_or(REFINE_STEPS),
        guidance: asked
            .number("refine_guidance", 0.0..=20.0)?
            .unwrap_or(REFINE_GUIDANCE),
        resolution: Some(
            asked
                .whole("refine_resolution", 256..=1536)?
                .unwrap_or(REFINE_RESOLUTION),
        ),
        latents: Some(
            asked
                .whole("refine_latents", 4096..=32768)?
                .unwrap_or(REFINE_LATENTS),
        ),
        takes_mesh: true,
        ..Step::of(settings, "ultrashape", &recipe::ULTRASHAPE)
    };
    let texture = Step {
        stage: Some(TEXTURE),
        steps: asked
            .whole("texture_steps", 1..=50)?
            .unwrap_or(settings.steps),
        resolution: Some(
            asked
                .one_of("texture_resolution", &TEXTURE_RESOLUTIONS)?
                .unwrap_or(TEXTURE_RESOLUTION),
        ),
        takes_mesh: true,
        decimation_target: asked
            .whole("triangles", 10_000..=1_000_000)?
            .unwrap_or(settings.decimation_target),
        texture_size: asked
            .whole("texture_size", 512..=4096)?
            .unwrap_or(settings.texture_size),
        ..Step::of(settings, "trellis2_texture", &recipe::TRELLIS)
    };
    Ok(if asked.switch("refine")?.unwrap_or(true) {
        vec![shape, refine, texture]
    } else {
        vec![shape, texture]
    })
}

/// What a step reads and writes in the job's directory.
#[derive(Debug, Clone, PartialEq)]
pub struct StepFiles {
    /// The job's picture; for a step that takes a mesh, the picture the shape step cut out.
    pub image: Option<PathBuf>,
    /// The mesh the step before wrote, for a step that takes one.
    pub mesh: Option<PathBuf>,
    /// Where a shape step keeps the picture with its background removed.
    pub cutout: Option<PathBuf>,
    pub output: PathBuf,
}

/// Run `steps` in order with `run_step`, in the job's directory `work`: each step is handed the
/// files it reads and writes, a stage is said as it starts (in the log, and to whoever runs the
/// job), and the last step writes `output`.  Answers the report of the whole job; the first step
/// that fails ends it.
pub fn run(
    steps: &[Step],
    work: &Path,
    picture: Option<&Path>,
    output: &Path,
    mut run_step: impl FnMut(&Step, StepFiles) -> Result<Report, TorchError>,
) -> Result<Report, TorchError> {
    let cutout = work.join("cutout.png");
    let mut handed_on: Option<PathBuf> = None;
    let mut whole: Option<Report> = None;
    for (index, step) in steps.iter().enumerate() {
        let step_output = match step.stage {
            Some(stage) if index + 1 < steps.len() => work.join(format!("{stage}.glb")),
            _ => output.to_path_buf(),
        };
        if let Some(stage) = step.stage {
            tracing::info!(
                target: TRACE_TARGET,
                op = "stage",
                stage,
                step = index + 1,
                steps = steps.len(),
                "stage started"
            );
            job_progress::report(JobStage {
                name: stage.to_string(),
                step: index as u32 + 1,
                steps: steps.len() as u32,
            });
        }
        let files = StepFiles {
            image: if step.takes_mesh {
                Some(cutout.clone())
            } else {
                picture.map(Path::to_path_buf)
            },
            mesh: handed_on.take().filter(|_| step.takes_mesh),
            cutout: step.shape_only.then(|| cutout.clone()),
            output: step_output.clone(),
        };
        let report = run_step(step, files)?;
        if let Some(stage) = step.stage {
            tracing::info!(
                target: TRACE_TARGET,
                op = "stage",
                stage,
                seconds = report.seconds,
                triangles = report.triangles,
                bytes = report.bytes,
                vram_peak_gib = report.vram_peak_gib,
                "stage finished"
            );
        }
        whole = Some(match whole {
            Some(before) => before.then(report),
            None => report,
        });
        handed_on = Some(step_output);
    }
    Ok(whole.expect("a job has at least one step"))
}

/// A job's options, read one key at a time; a value of the wrong shape or outside its range is
/// refused by name.
struct Asked<'a>(&'a ModelOptions);

impl Asked<'_> {
    fn number(
        &self,
        key: &str,
        range: std::ops::RangeInclusive<f64>,
    ) -> Result<Option<f32>, OptionRefusal> {
        let Some(value) = self.0.get(key) else {
            return Ok(None);
        };
        match value.as_f64().filter(|number| range.contains(number)) {
            Some(number) => Ok(Some(number as f32)),
            None => Err(refusal(
                key,
                &format!("a number from {} to {}", range.start(), range.end()),
                value,
            )),
        }
    }

    fn whole(
        &self,
        key: &str,
        range: std::ops::RangeInclusive<u32>,
    ) -> Result<Option<u32>, OptionRefusal> {
        let Some(value) = self.0.get(key) else {
            return Ok(None);
        };
        let whole = value
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .filter(|number| range.contains(number));
        match whole {
            Some(number) => Ok(Some(number)),
            None => Err(refusal(
                key,
                &format!("a whole number from {} to {}", range.start(), range.end()),
                value,
            )),
        }
    }

    fn one_of(&self, key: &str, choices: &[u32]) -> Result<Option<u32>, OptionRefusal> {
        let Some(value) = self.0.get(key) else {
            return Ok(None);
        };
        let choice = value
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .filter(|number| choices.contains(number));
        match choice {
            Some(number) => Ok(Some(number)),
            None => {
                let named: Vec<String> = choices.iter().map(u32::to_string).collect();
                Err(refusal(key, &format!("one of {}", named.join(", ")), value))
            }
        }
    }

    fn switch(&self, key: &str) -> Result<Option<bool>, OptionRefusal> {
        match self.0.get(key) {
            None => Ok(None),
            Some(Value::Bool(on)) => Ok(Some(*on)),
            Some(value) => Err(refusal(key, "true or false", value)),
        }
    }
}

fn refusal(key: &str, what: &str, value: &Value) -> OptionRefusal {
    OptionRefusal(format!("the option {key} must be {what}, not {value}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(pipeline: Pipeline) -> Settings {
        Settings {
            pipeline,
            budget_gib: 13.0,
            steps: 12,
            guidance: 7.5,
            resolution: Some(512),
            low_vram: true,
            decimation_target: 40_000,
            texture_size: 1024,
            keep_warm: None,
        }
    }

    fn options(pairs: &[(&str, Value)]) -> ModelOptions {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect()
    }

    fn chain(pairs: &[(&str, Value)]) -> Result<Vec<Step>, OptionRefusal> {
        steps(&settings(Pipeline::Trellis2Ultrashape), &options(pairs))
    }

    #[test]
    fn a_pipeline_that_is_one_run_is_one_step_without_a_stage() {
        let job = steps(&settings(Pipeline::Pixal3d), &ModelOptions::new()).unwrap();
        assert_eq!(job.len(), 1);
        let step = &job[0];
        assert_eq!((step.stage, step.module), (None, "pixal3d"));
        assert_eq!(step.recipe.name, "trellis");
        assert_eq!((step.steps, step.guidance), (12, 7.5));
        assert_eq!((step.decimation_target, step.texture_size), (40_000, 1024));
        assert!(!step.shape_only && !step.takes_mesh);
    }

    #[test]
    fn a_pipeline_that_is_one_run_takes_no_options() {
        let refused = steps(
            &settings(Pipeline::Trellis2),
            &options(&[("refine", json!(false))]),
        )
        .unwrap_err();
        assert_eq!(
            refused.0,
            "the trellis2 pipeline takes no options (it was given refine)"
        );
    }

    #[test]
    fn the_chain_shapes_refines_and_textures_with_its_defaults() {
        let job = chain(&[]).unwrap();
        let stages: Vec<_> = job.iter().map(|step| step.stage.unwrap()).collect();
        assert_eq!(stages, [SHAPE, REFINE, TEXTURE]);
        let modules: Vec<_> = job.iter().map(|step| step.module).collect();
        assert_eq!(modules, ["trellis2", "ultrashape", "trellis2_texture"]);
        let environments: Vec<_> = job.iter().map(|step| step.recipe.name).collect();
        assert_eq!(environments, ["trellis", "ultrashape", "trellis"]);
        let (shape, refine, texture) = (&job[0], &job[1], &job[2]);
        assert!(shape.shape_only && !shape.takes_mesh);
        assert_eq!(
            (shape.steps, shape.guidance, shape.resolution),
            (12, 7.5, Some(512))
        );
        assert!(refine.takes_mesh && !refine.shape_only);
        assert_eq!(
            (
                refine.steps,
                refine.guidance,
                refine.resolution,
                refine.latents
            ),
            (
                REFINE_STEPS,
                REFINE_GUIDANCE,
                Some(REFINE_RESOLUTION),
                Some(REFINE_LATENTS)
            )
        );
        assert!(texture.takes_mesh);
        assert_eq!(
            (
                texture.steps,
                texture.resolution,
                texture.decimation_target,
                texture.texture_size
            ),
            (12, Some(TEXTURE_RESOLUTION), 40_000, 1024)
        );
    }

    #[test]
    fn the_refine_stage_is_switched_off_by_its_option() {
        let job = chain(&[("refine", json!(false))]).unwrap();
        let stages: Vec<_> = job.iter().map(|step| step.stage.unwrap()).collect();
        assert_eq!(stages, [SHAPE, TEXTURE]);
        assert!(job[0].shape_only && job[1].takes_mesh);
    }

    #[test]
    fn options_set_each_stage() {
        let job = chain(&[
            ("shape_steps", json!(20)),
            ("shape_guidance", json!(6)),
            ("shape_resolution", json!(1024)),
            ("refine", json!(true)),
            ("refine_steps", json!(30)),
            ("refine_guidance", json!(4.5)),
            ("refine_resolution", json!(768)),
            ("refine_latents", json!(8192)),
            ("texture_steps", json!(16)),
            ("texture_resolution", json!(1024)),
            ("texture_size", json!(2048)),
            ("triangles", json!(200_000)),
        ])
        .unwrap();
        let (shape, refine, texture) = (&job[0], &job[1], &job[2]);
        assert_eq!(
            (shape.steps, shape.guidance, shape.resolution),
            (20, 6.0, Some(1024))
        );
        assert_eq!(
            (
                refine.steps,
                refine.guidance,
                refine.resolution,
                refine.latents
            ),
            (30, 4.5, Some(768), Some(8192))
        );
        assert_eq!(
            (
                texture.steps,
                texture.resolution,
                texture.texture_size,
                texture.decimation_target
            ),
            (16, Some(1024), 2048, 200_000)
        );
    }

    fn report(triangles: u64, vram_peak_gib: f32, seconds: f32) -> Report {
        Report {
            takes: None,
            triangles: Some(triangles),
            tokens: None,
            pixels: None,
            bytes: triangles * 10,
            vram_peak_gib,
            seconds,
        }
    }

    #[test]
    fn a_chain_hands_each_step_what_the_one_before_wrote_and_says_its_stages() {
        let work = Path::new("/job");
        let job = chain(&[]).unwrap();
        let mut asked = Vec::new();
        let heard = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let whole = job_progress::listen(
            {
                let heard = heard.clone();
                move |stage: JobStage| {
                    heard
                        .borrow_mut()
                        .push((stage.name, stage.step, stage.steps))
                }
            },
            || {
                run(
                    &job,
                    work,
                    Some(Path::new("/job/input.png")),
                    Path::new("/job/output.glb"),
                    |step, files| {
                        asked.push((step.module, files));
                        Ok(match step.module {
                            "trellis2" => report(500_000, 4.0, 60.0),
                            "ultrashape" => report(2_000_000, 12.5, 90.0),
                            _ => report(200_000, 6.0, 45.5),
                        })
                    },
                )
            },
        )
        .unwrap();
        let path = |name: &str| Some(PathBuf::from(name));
        assert_eq!(
            asked,
            [
                (
                    "trellis2",
                    StepFiles {
                        image: path("/job/input.png"),
                        mesh: None,
                        cutout: path("/job/cutout.png"),
                        output: "/job/shape.glb".into(),
                    }
                ),
                (
                    "ultrashape",
                    StepFiles {
                        image: path("/job/cutout.png"),
                        mesh: path("/job/shape.glb"),
                        cutout: None,
                        output: "/job/refine.glb".into(),
                    }
                ),
                (
                    "trellis2_texture",
                    StepFiles {
                        image: path("/job/cutout.png"),
                        mesh: path("/job/refine.glb"),
                        cutout: None,
                        output: "/job/output.glb".into(),
                    }
                ),
            ]
        );
        assert_eq!(
            *heard.borrow(),
            [
                ("shape".to_string(), 1, 3),
                ("refine".to_string(), 2, 3),
                ("texture".to_string(), 3, 3)
            ]
        );
        assert_eq!((whole.triangles, whole.bytes), (Some(200_000), 2_000_000));
        assert_eq!((whole.vram_peak_gib, whole.seconds), (12.5, 195.5));
    }

    #[test]
    fn without_the_refine_stage_the_texture_step_takes_the_shape() {
        let job = chain(&[("refine", json!(false))]).unwrap();
        let mut meshes = Vec::new();
        run(
            &job,
            Path::new("/job"),
            None,
            Path::new("/job/output.glb"),
            |_, files| {
                meshes.push((files.mesh, files.output));
                Ok(report(1, 1.0, 1.0))
            },
        )
        .unwrap();
        assert_eq!(
            meshes,
            [
                (None, PathBuf::from("/job/shape.glb")),
                (
                    Some(PathBuf::from("/job/shape.glb")),
                    PathBuf::from("/job/output.glb")
                ),
            ]
        );
    }

    #[test]
    fn a_pipeline_that_is_one_run_reads_the_picture_writes_the_output_and_says_no_stage() {
        let job = steps(&settings(Pipeline::Hunyuan3d), &ModelOptions::new()).unwrap();
        let heard = std::rc::Rc::new(std::cell::RefCell::new(0));
        let whole = job_progress::listen(
            {
                let heard = heard.clone();
                move |_| *heard.borrow_mut() += 1
            },
            || {
                run(
                    &job,
                    Path::new("/job"),
                    Some(Path::new("/job/input.png")),
                    Path::new("/job/output.glb"),
                    |_, files| {
                        assert_eq!(files.image, Some(PathBuf::from("/job/input.png")));
                        assert_eq!((files.mesh, files.cutout), (None, None));
                        assert_eq!(files.output, PathBuf::from("/job/output.glb"));
                        Ok(report(40_000, 13.0, 120.0))
                    },
                )
            },
        )
        .unwrap();
        assert_eq!(*heard.borrow(), 0);
        assert_eq!(whole, report(40_000, 13.0, 120.0));
    }

    #[test]
    fn the_first_step_that_fails_ends_the_job() {
        let job = chain(&[]).unwrap();
        let mut ran = 0;
        let failed = run(
            &job,
            Path::new("/job"),
            None,
            Path::new("/job/output.glb"),
            |step, _| {
                ran += 1;
                if step.module == "ultrashape" {
                    return Err(TorchError::BadInput("the mesh has no triangles".into()));
                }
                Ok(report(1, 1.0, 1.0))
            },
        )
        .unwrap_err();
        assert_eq!(ran, 2);
        assert!(failed.to_string().contains("the mesh has no triangles"));
    }

    #[test]
    fn every_key_on_the_engines_allowlist_is_one_the_chain_reads() {
        for key in crate::engine::options::TORCH_MESH_KEYS {
            let value = if key == "refine" {
                json!("yes")
            } else {
                json!(-1)
            };
            let refused = chain(&[(key, value)]).unwrap_err();
            assert!(refused.0.starts_with(&format!("the option {key} must be")));
        }
    }

    #[test]
    fn a_value_of_the_wrong_shape_or_out_of_range_is_refused_by_name() {
        let refused = |key: &str, value: Value| chain(&[(key, value)]).unwrap_err().0;
        assert_eq!(
            refused("refine", json!(1)),
            "the option refine must be true or false, not 1"
        );
        assert_eq!(
            refused("refine_steps", json!(101)),
            "the option refine_steps must be a whole number from 1 to 100, not 101"
        );
        assert_eq!(
            refused("refine_steps", json!(12.5)),
            "the option refine_steps must be a whole number from 1 to 100, not 12.5"
        );
        assert_eq!(
            refused("shape_guidance", json!("high")),
            "the option shape_guidance must be a number from 0 to 20, not \"high\""
        );
        assert_eq!(
            refused("shape_resolution", json!(768)),
            "the option shape_resolution must be one of 512, 1024, 1536, not 768"
        );
        assert_eq!(
            refused("texture_resolution", json!(2048)),
            "the option texture_resolution must be one of 512, 1024, not 2048"
        );
        assert_eq!(
            refused("triangles", json!(5_000_000)),
            "the option triangles must be a whole number from 10000 to 1000000, not 5000000"
        );
    }
}
