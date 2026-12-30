//! The runner: one pipeline, one job, in a child process (`docs/engines/torch.md`, "Runner
//! protocol").  Its stdout carries JSON events, one per line; everything else it prints is log.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::error::TorchError;
use super::provision::{Environment, Provisioner};
use super::stream::{self, Ended, Pipe};
use super::TRACE_TARGET;

/// The runner's Python files, embedded so a worker carries the version it was built with.
pub const FILES: [(&str, &str); 29] = [
    ("runner.py", include_str!("../../../python/runner.py")),
    (
        "pipelines/__init__.py",
        include_str!("../../../python/pipelines/__init__.py"),
    ),
    (
        "pipelines/common.py",
        include_str!("../../../python/pipelines/common.py"),
    ),
    (
        "pipelines/device_memory.py",
        include_str!("../../../python/pipelines/device_memory.py"),
    ),
    (
        "pipelines/pixal3d.py",
        include_str!("../../../python/pipelines/pixal3d.py"),
    ),
    (
        "pipelines/trellis2.py",
        include_str!("../../../python/pipelines/trellis2.py"),
    ),
    (
        "pipelines/trellis2_texture.py",
        include_str!("../../../python/pipelines/trellis2_texture.py"),
    ),
    (
        "pipelines/ultrashape.py",
        include_str!("../../../python/pipelines/ultrashape.py"),
    ),
    (
        "pipelines/shape_volume.py",
        include_str!("../../../python/pipelines/shape_volume.py"),
    ),
    (
        "pipelines/hunyuan3d.py",
        include_str!("../../../python/pipelines/hunyuan3d.py"),
    ),
    (
        "pipelines/svg_drawing.py",
        include_str!("../../../python/pipelines/svg_drawing.py"),
    ),
    (
        "pipelines/unlimited_svg.py",
        include_str!("../../../python/pipelines/unlimited_svg.py"),
    ),
    (
        "pipelines/image_sizes.py",
        include_str!("../../../python/pipelines/image_sizes.py"),
    ),
    (
        "pipelines/magic_prompt.py",
        include_str!("../../../python/pipelines/magic_prompt.py"),
    ),
    (
        "pipelines/ideogram46.py",
        include_str!("../../../python/pipelines/ideogram46.py"),
    ),
    (
        "pipelines/asking.py",
        include_str!("../../../python/pipelines/asking.py"),
    ),
    (
        "pipelines/takes.py",
        include_str!("../../../python/pipelines/takes.py"),
    ),
    (
        "pipelines/measuring.py",
        include_str!("../../../python/pipelines/measuring.py"),
    ),
    (
        "pipelines/counting.py",
        include_str!("../../../python/pipelines/counting.py"),
    ),
    (
        "pipelines/ears.py",
        include_str!("../../../python/pipelines/ears.py"),
    ),
    (
        "pipelines/hearing.py",
        include_str!("../../../python/pipelines/hearing.py"),
    ),
    (
        "pipelines/qwen_omni.py",
        include_str!("../../../python/pipelines/qwen_omni.py"),
    ),
    (
        "pipelines/public_sounds.py",
        include_str!("../../../python/pipelines/public_sounds.py"),
    ),
    (
        "pipelines/counting_judge.py",
        include_str!("../../../python/pipelines/counting_judge.py"),
    ),
    (
        "pipelines/qwen25_omni_judge.py",
        include_str!("../../../python/pipelines/qwen25_omni_judge.py"),
    ),
    (
        "pipelines/anyaudio_judge.py",
        include_str!("../../../python/pipelines/anyaudio_judge.py"),
    ),
    (
        "pipelines/moss_ears.py",
        include_str!("../../../python/pipelines/moss_ears.py"),
    ),
    (
        "pipelines/moss_audio_judge.py",
        include_str!("../../../python/pipelines/moss_audio_judge.py"),
    ),
    (
        "pipelines/moss_music_judge.py",
        include_str!("../../../python/pipelines/moss_music_judge.py"),
    ),
];

/// Exit codes the runner ends with besides 0.
const EXIT_OUT_OF_MEMORY: i32 = 2;
const EXIT_BAD_INPUT: i32 = 3;
const EXIT_DEVICE_BUSY: i32 = 4;

/// What the runner is asked to do: `request.json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRequest {
    pub pipeline: String,
    /// The job's picture: what a mesh or a drawing is made from, an image job's reference; in a
    /// chain's later steps, the picture its first step cut out.
    pub image: Option<PathBuf>,
    /// The mesh a refine or texture step works on: what the step before it wrote.
    pub mesh: Option<PathBuf>,
    /// Where a chain's first step keeps the picture with its background removed.
    pub cutout: Option<PathBuf>,
    /// Stop at the shape: the output is the untextured mesh.
    pub shape_only: bool,
    /// What an image job draws, or how it edits its reference.
    pub prompt: Option<String>,
    /// The hearing a judge holds: its questions, and each take by its file.
    pub hearing: Option<PathBuf>,
    /// The size of an image job's picture.
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub output: PathBuf,
    pub work_dir: PathBuf,
    pub seed: u64,
    pub steps: u32,
    pub guidance: f32,
    pub resolution: Option<u32>,
    /// Voxel tokens of a refine step.
    pub latents: Option<u32>,
    pub low_vram: bool,
    pub decimation_target: u32,
    pub texture_size: u32,
    /// Sampling temperature of a drawing; greedy when absent.
    pub temperature: Option<f32>,
    pub budget_gib: f32,
    /// Every source of the environment: its name and checkout.
    pub sources: BTreeMap<String, PathBuf>,
    /// Where pipelines keep the model folders and files they write once.
    pub pipelines_dir: PathBuf,
}

/// Why the runner says it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    OutOfMemory,
    /// Out of device memory within the budget: other programs held the rest of the card.
    DeviceBusy,
    BadInput,
    Internal,
}

/// One line of the runner's stdout.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(
    tag = "event",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Event {
    Stage {
        name: String,
    },
    /// `triangles` from a mesh pipeline, `tokens` from a drawing one, `pixels` from an image one,
    /// `takes` from a judge.
    Done {
        #[serde(default)]
        triangles: Option<u64>,
        #[serde(default)]
        tokens: Option<u64>,
        #[serde(default)]
        pixels: Option<u64>,
        #[serde(default)]
        takes: Option<u64>,
        bytes: u64,
        vram_peak_gib: f32,
        seconds: f32,
    },
    Failed {
        class: FailureClass,
        message: String,
    },
}

/// What a finished run reports.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub triangles: Option<u64>,
    pub tokens: Option<u64>,
    pub pixels: Option<u64>,
    pub takes: Option<u64>,
    pub bytes: u64,
    pub vram_peak_gib: f32,
    pub seconds: f32,
}

impl Report {
    /// The report of this run and the `next` one of the same job: what the job made last, the
    /// most device memory it held, all its time.
    pub fn then(self, next: Report) -> Report {
        Report {
            vram_peak_gib: self.vram_peak_gib.max(next.vram_peak_gib),
            seconds: self.seconds + next.seconds,
            ..next
        }
    }
}

/// Whether a line is a progress bar's intermediate frame (`Sampling:  42%|████ | 5/12 [..., 3.6it/s]`):
/// only a bar's last frame reaches the log, so a sampler's dozens of frames do not crowd it out.
pub fn is_progress_frame(line: &str) -> bool {
    line.contains("%|") && !line.contains("100%|")
}

/// Write the runner's files into `dir`, rewriting only what differs.
pub fn install(dir: &Path) -> std::io::Result<()> {
    install_files(dir, &FILES)
}

/// Write embedded `files` (relative name, content) into `dir`, rewriting only what differs, each
/// through a partial file so a reader never sees half of one.
pub fn install_files(dir: &Path, files: &[(&str, &str)]) -> std::io::Result<()> {
    for (name, content) in files {
        let path = dir.join(name);
        if std::fs::read_to_string(&path).ok().as_deref() == Some(*content) {
            continue;
        }
        std::fs::create_dir_all(path.parent().expect("a runner file lives in a directory"))?;
        let partial = path.with_extension("partial");
        std::fs::write(&partial, content)?;
        std::fs::rename(&partial, &path)?;
    }
    Ok(())
}

/// The variables a run sees besides the provisioning ones.
pub fn run_env(provisioner: &Provisioner, runner_dir: &Path) -> Vec<(String, String)> {
    let cache = provisioner.layout.cache();
    let lossy = |p: PathBuf| p.to_string_lossy().into_owned();
    vec![
        ("PYTHONPATH".into(), lossy(runner_dir.to_path_buf())),
        ("PYTHONUNBUFFERED".into(), "1".into()),
        ("PYTHONNOUSERSITE".into(), "1".into()),
        ("TQDM_DISABLE".into(), "1".into()),
        ("HF_HUB_DISABLE_TELEMETRY".into(), "1".into()),
        ("HF_HUB_DISABLE_PROGRESS_BARS".into(), "1".into()),
        ("ATTN_BACKEND".into(), "sdpa".into()),
        (
            "PYTORCH_CUDA_ALLOC_CONF".into(),
            "expandable_segments:True".into(),
        ),
        ("OPENCV_IO_ENABLE_OPENEXR".into(), "1".into()),
        (
            "FLEX_GEMM_AUTOTUNE_CACHE_PATH".into(),
            lossy(cache.join("flex-gemm-autotune.json")),
        ),
        ("U2NET_HOME".into(), lossy(cache.join("u2net"))),
        // torch compiles some of its kernels as they are first used, and keeps them here.
        ("TRITON_CACHE_DIR".into(), lossy(cache.join("triton"))),
    ]
}

/// Turn the end of a run into its outcome.  `failure` is the runner's own `failed` event, if any.
pub fn outcome(
    ended: Ended,
    done: Option<Report>,
    failure: Option<(FailureClass, String)>,
    budget_gib: f32,
    timeout: Duration,
) -> Result<Report, TorchError> {
    let (status, tail) = match ended {
        Ended::TimedOut { .. } => return Err(TorchError::Timeout(timeout)),
        Ended::Stopped { tail } => {
            return Err(TorchError::Runner {
                status: "stopped".into(),
                message: "the run was stopped".into(),
                tail,
            })
        }
        Ended::Exited { status, tail } => (status, tail),
    };
    let message = failure
        .as_ref()
        .map(|(_, message)| message.clone())
        .unwrap_or_else(|| "the runner said nothing about why".into());
    match (status.code(), &failure, done) {
        (Some(0), _, Some(report)) => Ok(report),
        (Some(EXIT_DEVICE_BUSY), _, _) | (_, Some((FailureClass::DeviceBusy, _)), _) => {
            Err(TorchError::DeviceBusy {
                budget_gib,
                message,
            })
        }
        (Some(EXIT_OUT_OF_MEMORY), _, _) | (_, Some((FailureClass::OutOfMemory, _)), _) => {
            Err(TorchError::OutOfMemory {
                budget_gib,
                message,
            })
        }
        (Some(EXIT_BAD_INPUT), _, _) | (_, Some((FailureClass::BadInput, _)), _) => {
            Err(TorchError::BadInput(message))
        }
        (Some(0), _, None) => Err(TorchError::Runner {
            status: "exit 0".into(),
            message: "the runner ended without saying it was done".into(),
            tail,
        }),
        _ => Err(TorchError::Runner {
            status: stream::describe(&status),
            message,
            tail,
        }),
    }
}

/// What a runner has said of the job it runs.
#[derive(Debug, Default)]
pub struct Story {
    pub done: Option<Report>,
    pub failure: Option<(FailureClass, String)>,
}

impl Story {
    /// Take one line of the runner's output: an event, or its log.
    pub fn hear(&mut self, pipeline: &str, pipe: Pipe, line: &str) {
        match (pipe, serde_json::from_str::<Event>(line)) {
            (Pipe::Stdout, Ok(Event::Stage { name })) => tracing::info!(
                target: TRACE_TARGET,
                op = "run",
                pipeline,
                stage = %name,
                "stage"
            ),
            (
                Pipe::Stdout,
                Ok(Event::Done {
                    triangles,
                    tokens,
                    pixels,
                    takes,
                    bytes,
                    vram_peak_gib,
                    seconds,
                }),
            ) => {
                self.done = Some(Report {
                    triangles,
                    tokens,
                    pixels,
                    takes,
                    bytes,
                    vram_peak_gib,
                    seconds,
                })
            }
            (Pipe::Stdout, Ok(Event::Failed { class, message })) => {
                self.failure = Some((class, message))
            }
            _ if is_progress_frame(line) => {}
            _ => tracing::info!(target: TRACE_TARGET, op = "runner", "{line}"),
        }
    }
}

/// Why a runner could not be started, or spoken to.
pub(super) fn not_started(e: std::io::Error) -> TorchError {
    TorchError::Runner {
        status: "not started".into(),
        message: e.to_string(),
        tail: String::new(),
    }
}

/// Write `request` where the runner reads it: `request.json` in the job's directory.
pub(super) fn write_request(request: &RunRequest) -> Result<PathBuf, TorchError> {
    let path = request.work_dir.join("request.json");
    let json = serde_json::to_vec_pretty(request).expect("a request serialises");
    std::fs::write(&path, json).map_err(not_started)?;
    Ok(path)
}

/// The runner in `environment`, its files up to date, with everything but its argument.
pub(super) fn command(
    provisioner: &Provisioner,
    environment: &Environment,
) -> Result<std::process::Command, TorchError> {
    let runner_dir = provisioner.layout.runner();
    install(&runner_dir).map_err(not_started)?;
    std::fs::create_dir_all(provisioner.layout.cache()).map_err(not_started)?;
    let mut command = crate::process::command(&environment.python);
    command.arg("-u").arg(runner_dir.join("runner.py"));
    command.current_dir(&runner_dir);
    command.envs(provisioner.base_env());
    command.envs(provisioner.build_env(environment));
    command.envs(run_env(provisioner, &runner_dir));
    Ok(command)
}

/// Run `request` in `environment`, streaming its log, until it ends or `timeout` passes.
pub fn run(
    provisioner: &Provisioner,
    environment: &Environment,
    request: &RunRequest,
    timeout: Duration,
) -> Result<Report, TorchError> {
    let mut command = command(provisioner, environment)?;
    command
        .arg(write_request(request)?)
        .current_dir(&request.work_dir);
    let mut story = Story::default();
    let ended = stream::run(command, timeout, |pipe, line| {
        story.hear(&request.pipeline, pipe, line)
    })
    .map_err(not_started)?;
    outcome(
        ended,
        story.done,
        story.failure,
        request.budget_gib,
        timeout,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn exited(code: i32) -> Ended {
        use std::os::unix::process::ExitStatusExt as _;
        Ended::Exited {
            status: std::process::ExitStatus::from_raw(code << 8),
            tail: "last line".into(),
        }
    }

    fn report() -> Report {
        Report {
            takes: None,
            triangles: Some(40_000),
            tokens: None,
            pixels: None,
            bytes: 4_000_000,
            vram_peak_gib: 12.5,
            seconds: 90.0,
        }
    }

    #[test]
    fn events_read_the_runners_lines() {
        assert_eq!(
            serde_json::from_str::<Event>(r#"{"event":"stage","name":"generate"}"#).unwrap(),
            Event::Stage {
                name: "generate".into()
            }
        );
        assert_eq!(
            serde_json::from_str::<Event>(
                r#"{"event":"done","triangles":40000,"bytes":4000000,"vramPeakGib":12.5,"seconds":90}"#
            )
            .unwrap(),
            Event::Done {
                takes: None,
                triangles: Some(40_000),
                tokens: None,
                pixels: None,
                bytes: 4_000_000,
                vram_peak_gib: 12.5,
                seconds: 90.0
            }
        );
        assert_eq!(
            serde_json::from_str::<Event>(
                r#"{"event":"done","tokens":5270,"bytes":12117,"vramPeakGib":12.58,"seconds":45.2}"#
            )
            .unwrap(),
            Event::Done {
                takes: None,
                triangles: None,
                tokens: Some(5270),
                pixels: None,
                bytes: 12_117,
                vram_peak_gib: 12.58,
                seconds: 45.2
            }
        );
        assert_eq!(
            serde_json::from_str::<Event>(
                r#"{"event":"done","pixels":786432,"bytes":402113,"vramPeakGib":11.9,"seconds":71.5}"#
            )
            .unwrap(),
            Event::Done {
                takes: None,
                triangles: None,
                tokens: None,
                pixels: Some(786_432),
                bytes: 402_113,
                vram_peak_gib: 11.9,
                seconds: 71.5
            }
        );
        assert_eq!(
            serde_json::from_str::<Event>(
                r#"{"event":"failed","class":"out_of_memory","message":"CUDA out of memory"}"#
            )
            .unwrap(),
            Event::Failed {
                class: FailureClass::OutOfMemory,
                message: "CUDA out of memory".into()
            }
        );
        assert_eq!(
            serde_json::from_str::<Event>(
                r#"{"event":"failed","class":"device_busy","message":"CUDA out of memory"}"#
            )
            .unwrap(),
            Event::Failed {
                class: FailureClass::DeviceBusy,
                message: "CUDA out of memory".into()
            }
        );
        assert!(serde_json::from_str::<Event>("Loading weights").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn every_end_maps_to_its_outcome() {
        let t = Duration::from_secs(60);
        assert_eq!(
            outcome(exited(0), Some(report()), None, 16.0, t).unwrap(),
            report()
        );
        assert!(matches!(
            outcome(exited(2), None, None, 16.0, t),
            Err(TorchError::OutOfMemory { budget_gib, .. }) if budget_gib == 16.0
        ));
        assert!(matches!(
            outcome(
                exited(1),
                None,
                Some((FailureClass::OutOfMemory, "oom".into())),
                16.0,
                t
            ),
            Err(TorchError::OutOfMemory { .. })
        ));
        // Exit 4, the device-busy class: other programs held the memory, not the budget.
        assert!(matches!(
            outcome(
                exited(4),
                None,
                Some((FailureClass::DeviceBusy, "Tried to allocate 6.00 GiB".into())),
                13.5,
                t
            ),
            Err(TorchError::DeviceBusy { budget_gib, message })
                if budget_gib == 13.5 && message.contains("6.00 GiB")
        ));
        assert!(matches!(
            outcome(exited(4), None, None, 13.5, t),
            Err(TorchError::DeviceBusy { .. })
        ));
        assert!(matches!(
            outcome(exited(3), None, Some((FailureClass::BadInput, "empty".into())), 16.0, t),
            Err(TorchError::BadInput(m)) if m == "empty"
        ));
        assert!(matches!(
            outcome(exited(0), None, None, 16.0, t),
            Err(TorchError::Runner { message, .. }) if message.contains("without saying")
        ));
        let Err(TorchError::Runner {
            status,
            message,
            tail,
        }) = outcome(
            exited(1),
            None,
            Some((FailureClass::Internal, "boom".into())),
            16.0,
            t,
        )
        else {
            panic!("expected a runner failure")
        };
        assert_eq!(
            (status.as_str(), message.as_str(), tail.as_str()),
            ("exit 1", "boom", "last line")
        );
        assert!(matches!(
            outcome(Ended::TimedOut { tail: String::new() }, None, None, 16.0, t),
            Err(TorchError::Timeout(d)) if d == t
        ));
        assert!(matches!(
            outcome(Ended::Stopped { tail: "last".into() }, None, None, 16.0, t),
            Err(TorchError::Runner { status, .. }) if status == "stopped"
        ));
    }

    #[test]
    fn only_the_last_frame_of_a_progress_bar_is_logged() {
        assert!(is_progress_frame(
            "Sampling shape SLat (proj):  42%|████▏     | 5/12 [00:01<00:01,  4.03it/s]"
        ));
        assert!(!is_progress_frame(
            "Sampling shape SLat (proj): 100%|██████████| 12/12 [00:02<00:00,  4.38it/s]"
        ));
        assert!(!is_progress_frame("[Pipeline] Low-VRAM mode enabled."));
    }

    #[test]
    fn the_runner_files_are_written_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path()).unwrap();
        for (name, content) in FILES {
            assert_eq!(
                std::fs::read_to_string(dir.path().join(name)).unwrap(),
                content
            );
        }
        std::fs::write(dir.path().join("runner.py"), "stale").unwrap();
        install(dir.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("runner.py")).unwrap(),
            FILES[0].1
        );
    }

    #[cfg(unix)]
    fn fake_run(script_body: &str, timeout: Duration) -> Result<Report, TorchError> {
        use crate::engine::torch::layout::Layout;
        use crate::engine::torch::platform::ComputeCapability;
        use crate::engine::torch::provision::{CudaSource, UvSource};
        let dir = tempfile::tempdir().unwrap();
        let python = dir.path().join("python");
        crate::test_support::write_program(&python, &format!("#!/bin/sh\n{script_body}\n"));
        let provisioner = Provisioner {
            layout: Layout::new(dir.path().join("models")),
            capability: Some(ComputeCapability { major: 8, minor: 9 }),
            uv: UvSource::Binary("/nonexistent/uv".into()),
            cuda: CudaSource::default(),
        };
        let environment = Environment {
            dir: dir.path().join("env"),
            python,
            cuda_home: dir.path().join("env/cuda"),
            sources: vec![],
        };
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let request = RunRequest {
            hearing: None,
            pipeline: "fake".into(),
            image: Some(work.join("input.png")),
            mesh: None,
            cutout: None,
            shape_only: false,
            prompt: None,
            width: None,
            height: None,
            output: work.join("model.glb"),
            work_dir: work.clone(),
            seed: 1,
            steps: 1,
            guidance: 1.0,
            resolution: None,
            latents: None,
            low_vram: true,
            decimation_target: 40_000,
            texture_size: 1024,
            temperature: None,
            budget_gib: 8.0,
            sources: BTreeMap::new(),
            pipelines_dir: dir.path().join("models/torch/models"),
        };
        let result = run(&provisioner, &environment, &request, timeout);
        assert!(provisioner.layout.runner().join("runner.py").exists());
        assert!(work.join("request.json").exists());
        result
    }

    #[cfg(unix)]
    #[test]
    fn a_run_reports_what_the_runner_says() {
        let done = fake_run(
            r#"echo '{"event":"stage","name":"generate"}'
echo 'Sampling:  50%|█████     | 6/12 [00:01<00:01,  3.6it/s]' >&2
echo '{"event":"done","triangles":40000,"bytes":3000000,"vramPeakGib":12.5,"seconds":95.5}'"#,
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(done.triangles, Some(40_000));
        assert_eq!((done.tokens, done.pixels), (None, None));
        assert_eq!(done.seconds, 95.5);
        let bad = fake_run(
            r#"echo '{"event":"failed","class":"bad_input","message":"the picture is 10x10"}'
exit 3"#,
            Duration::from_secs(10),
        )
        .unwrap_err();
        assert!(matches!(bad, TorchError::BadInput(ref m) if m == "the picture is 10x10"));
        let crashed = fake_run(
            "echo 'Segmentation fault' >&2; exit 139",
            Duration::from_secs(10),
        )
        .unwrap_err();
        assert!(
            matches!(crashed, TorchError::Runner { ref tail, .. } if tail.contains("Segmentation fault"))
        );
        let slow = fake_run("sleep 30", Duration::from_millis(300)).unwrap_err();
        assert!(matches!(slow, TorchError::Timeout(_)));
    }

    #[cfg(unix)]
    #[test]
    fn the_run_log_keeps_messages_and_drops_progress_frames() {
        let logs = crate::test_support::capture(|| {
            let _ = fake_run(
                r#"echo '[Pipeline] Loading weights' >&2
echo 'Sampling:  50%|█████     | 6/12 [00:01<00:01,  3.6it/s]' >&2
echo '{"event":"stage","name":"export"}'"#,
                Duration::from_secs(10),
            );
        });
        assert!(logs.contains("[Pipeline] Loading weights"), "{logs}");
        assert!(logs.contains("stage=export"), "{logs}");
        assert!(!logs.contains("6/12"), "{logs}");
    }

    #[test]
    fn a_jobs_report_is_its_last_output_its_highest_peak_and_all_its_time() {
        let shape = Report {
            takes: None,
            triangles: Some(500_000),
            tokens: None,
            pixels: None,
            bytes: 9_000_000,
            vram_peak_gib: 4.0,
            seconds: 60.0,
        };
        let refine = Report {
            takes: None,
            triangles: Some(2_000_000),
            bytes: 80_000_000,
            vram_peak_gib: 12.5,
            seconds: 90.0,
            ..shape.clone()
        };
        let texture = Report {
            takes: None,
            triangles: Some(200_000),
            bytes: 12_000_000,
            vram_peak_gib: 6.0,
            seconds: 45.5,
            ..shape.clone()
        };
        let whole = shape.then(refine).then(texture);
        assert_eq!((whole.triangles, whole.bytes), (Some(200_000), 12_000_000));
        assert_eq!((whole.vram_peak_gib, whole.seconds), (12.5, 195.5));
    }

    #[test]
    fn a_request_is_camel_case_json() {
        let request = RunRequest {
            hearing: None,
            pipeline: "ultrashape".into(),
            image: Some("/w/cutout.png".into()),
            mesh: Some("/w/shape.glb".into()),
            cutout: Some("/w/cutout.png".into()),
            shape_only: true,
            prompt: Some("a red kite".into()),
            width: Some(1024),
            height: Some(768),
            output: "/w/model.glb".into(),
            work_dir: "/w".into(),
            seed: 42,
            steps: 12,
            guidance: 7.5,
            resolution: Some(1024),
            latents: Some(32768),
            low_vram: true,
            decimation_target: 40_000,
            texture_size: 1024,
            temperature: Some(0.6),
            budget_gib: 16.5,
            sources: BTreeMap::from([("Pixal3D".to_string(), PathBuf::from("/s/p"))]),
            pipelines_dir: "/m/torch/models".into(),
        };
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["decimationTarget"], 40_000);
        assert_eq!(json["lowVram"], true);
        assert_eq!(json["sources"]["Pixal3D"], "/s/p");
        assert_eq!(json["pipelinesDir"], "/m/torch/models");
        assert_eq!(json["temperature"].as_f64().map(|t| t as f32), Some(0.6));
        assert_eq!(json["image"], "/w/cutout.png");
        assert_eq!(json["mesh"], "/w/shape.glb");
        assert_eq!(json["cutout"], "/w/cutout.png");
        assert_eq!(json["shapeOnly"], true);
        assert_eq!(json["latents"], 32768);
        assert_eq!(json["prompt"], "a red kite");
        assert_eq!(
            (json["width"].as_u64(), json["height"].as_u64()),
            (Some(1024), Some(768))
        );
    }
}
