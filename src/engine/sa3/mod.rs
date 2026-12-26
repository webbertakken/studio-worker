//! The `sa3` engine: sound effects from words, by sa3.cpp's `sa3-generate` run once per job
//! (`docs/engines/sa3.md`).  The model's files come from the job's `ModelSource`; the engine
//! names no model, file or address.
//!
//! Two seams keep it testable without a GPU: [`ToolSource`] finds `sa3-generate` (provisioned in
//! production) and [`Runner`] runs it (a child process in production, a fake writing a WAV in
//! tests).

pub mod args;
pub mod provision;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use parking_lot::Mutex;
use tracing::{info, warn};

use crate::engine::{download, Engine, EngineCapabilities, UnsupportedTask};
use crate::sound::{self, Sound};
use crate::types::{
    ModelEngine, ModelFileRole, ModelSource, SoundParams, Task, TaskKind, TaskResult,
    DEFAULT_SOUND_DENOISE,
};

use self::args::{Components, Generation, Start};

const TRACE_TARGET: &str = "studio_worker::engine::sa3";

/// The longest one run may take before it is killed.  A minute's sound takes seconds on a GPU and
/// a few minutes on a CPU.  Safe range 1..=44 minutes.
pub const RUN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Finds `sa3-generate`.
pub trait ToolSource: Send + Sync {
    fn tool(&self) -> Result<PathBuf>;
}

/// Runs `sa3-generate` with `args`; `Ok` once it exited 0.
pub trait Runner: Send + Sync {
    fn run(&self, tool: &Path, args: &[OsString], timeout: Duration) -> Result<()>;
}

/// The production tool: [`provision::resolve`] under the models root.
struct Provisioned {
    models_root: PathBuf,
}

impl ToolSource for Provisioned {
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn tool(&self) -> Result<PathBuf> {
        provision::resolve(&self.models_root)
    }
}

/// The production run: a child process with no console, the tool's folder on the library path,
/// its output in the job log, killed past the time limit.
struct Process;

impl Runner for Process {
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn run(&self, tool: &Path, args: &[OsString], timeout: Duration) -> Result<()> {
        use crate::engine::torch::stream::{self, Ended};
        let mut command = crate::process::command(tool);
        command.args(args);
        if let Some(dir) = tool.parent() {
            let var = if cfg!(target_os = "macos") {
                Some("DYLD_LIBRARY_PATH")
            } else if cfg!(windows) {
                None
            } else {
                Some("LD_LIBRARY_PATH")
            };
            if let Some(var) = var {
                let mut paths = vec![dir.to_path_buf()];
                paths.extend(std::env::var_os(var).iter().flat_map(std::env::split_paths));
                command.env(var, std::env::join_paths(paths)?);
            }
        }
        let ended = stream::run(command, timeout, |_, line| {
            info!(target: TRACE_TARGET, op = "generate", "{line}");
        })
        .with_context(|| format!("starting {}", tool.display()))?;
        match ended {
            Ended::Exited { status, .. } if status.success() => Ok(()),
            Ended::Exited { status, tail } => {
                anyhow::bail!(args::failure(&stream::describe(&status), &tail))
            }
            Ended::TimedOut { tail } | Ended::Stopped { tail } => anyhow::bail!(args::failure(
                &format!("no end after {} s, killed", timeout.as_secs()),
                &tail
            )),
        }
    }
}

pub struct Sa3Engine {
    models_root: PathBuf,
    tools: Box<dyn ToolSource>,
    runner: Box<dyn Runner>,
    run_timeout: Duration,
    /// `sa3-generate` once found, for the worker's lifetime.
    tool: Mutex<Option<PathBuf>>,
}

impl Sa3Engine {
    pub fn new(models_root: &Path) -> Self {
        Self::with_parts(
            models_root,
            Box::new(Provisioned {
                models_root: models_root.to_path_buf(),
            }),
            Box::new(Process),
        )
    }

    pub fn with_parts(
        models_root: &Path,
        tools: Box<dyn ToolSource>,
        runner: Box<dyn Runner>,
    ) -> Self {
        Self {
            models_root: models_root.to_path_buf(),
            tools,
            runner,
            run_timeout: RUN_TIMEOUT,
            tool: Mutex::new(None),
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

    /// Every file of `source` on disk, by role.
    fn files(&self, model: &str, source: &ModelSource) -> Result<Vec<(ModelFileRole, PathBuf)>> {
        source
            .files
            .iter()
            .map(|file| {
                download::ensure_file_for_model(&self.models_root, model, file)
                    .map(|path| (file.role, path))
                    .with_context(|| format!("fetching {}", file.filename))
            })
            .collect()
    }

    fn make(&self, model: &str, params: SoundParams, source: &ModelSource) -> Result<TaskResult> {
        sound::check(&params, source.cli_defaults.max_seconds)?;
        let start = sound::start_of(&params)?;
        let components = Components::from_files(&self.files(model, source)?)?;
        let tool = self.tool()?;
        let seed = params.seed.unwrap_or_else(args::random_seed);
        let scratch = tempfile::Builder::new()
            .prefix("studio-worker-sa3-")
            .tempdir()
            .context("creating the job's scratch folder")?;
        let out = scratch.path().join("sound.wav");
        let to_make = sound::seconds_to_make(&params);
        let denoise = params.denoise.unwrap_or(DEFAULT_SOUND_DENOISE);
        let start = start
            .map(|sound| {
                let seconds = args::start_seconds(to_make);
                write_start(sound, seconds, scratch.path().join("start.wav"))
            })
            .transpose()?;
        let generation = Generation {
            prompt: &params.prompt,
            seconds: args::whole_seconds(to_make),
            seed,
            out: &out,
            start: start.as_deref().map(|wav| Start { wav, denoise }),
        };
        info!(
            target: TRACE_TARGET,
            op = "generate",
            model,
            seed,
            seconds = params.seconds,
            r#loop = params.looped,
            varied = start.is_some(),
            denoise = start.is_some().then_some(denoise),
            "making a sound"
        );
        let started = Instant::now();
        let ran = self.runner.run(
            &tool,
            &args::generate_args(&components, &generation, &source.cli_defaults),
            self.run_timeout,
        );
        let elapsed_ms = started.elapsed().as_millis() as u64;
        if let Err(e) = &ran {
            warn!(target: TRACE_TARGET, op = "generate", model, elapsed_ms, error = %format!("{e:#}"), "sa3-generate failed");
        }
        ran?;
        let made = std::fs::read(&out).context("sa3-generate wrote no sound")?;
        let shaped = sound::shape(
            Sound::read(&made).context("reading what sa3-generate wrote")?,
            &params,
        )?;
        info!(
            target: TRACE_TARGET,
            op = "sound",
            model,
            elapsed_ms,
            seconds = shaped.seconds(),
            sample_rate = shaped.spec.sample_rate,
            channels = shaped.spec.channels,
            peak_dbfs = shaped.peak_dbfs(),
            quietest_tenth_dbfs = shaped.quietest_dbfs(0.1),
            "sound made"
        );
        Ok(TaskResult::Sound {
            bytes: shaped.to_wav()?,
            ext: "wav".into(),
        })
    }
}

/// `start` written to `to` at exactly `seconds`: silence after it, as a training clip was padded to
/// its length, or a cut.
fn write_start(start: Sound, seconds: f32, to: PathBuf) -> Result<PathBuf> {
    let frames = start.frames_in(seconds);
    let file = std::fs::File::create(&to).context("creating the start sound")?;
    start
        .pcm16()
        .write_lasting(frames, std::io::BufWriter::new(file))
        .context("writing the start sound")?;
    Ok(to)
}

impl Engine for Sa3Engine {
    fn name(&self) -> &'static str {
        ModelEngine::Sa3Cpp.backend()
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            supported_models_per_kind: BTreeMap::from([(
                TaskKind::Sound,
                vec!["sa3-cpp:*".to_string()],
            )]),
        }
    }

    fn dispatch(&self, _model: &str, _task: Task) -> Result<TaskResult> {
        anyhow::bail!("the sa3 engine needs the model's source: its files and defaults")
    }

    fn dispatch_with_source(
        &self,
        model: &str,
        task: Task,
        source: &ModelSource,
    ) -> Result<TaskResult> {
        match task {
            Task::Sound(params) => self.make(model, params, source),
            other => Err(UnsupportedTask::new("sa3", other.kind()).into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ModelCliDefaults, ModelFile};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    const MODEL: &str = "stable-audio-3-small-sfx";

    /// A tool that is any existing file, counting how often it is looked for.
    struct FakeTool {
        path: PathBuf,
        asked: Arc<AtomicUsize>,
    }

    impl ToolSource for FakeTool {
        fn tool(&self) -> Result<PathBuf> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            Ok(self.path.clone())
        }
    }

    /// What the fake run does.
    #[derive(Clone, Copy)]
    enum Behaviour {
        /// Writes a 16-bit stereo 44.1 kHz WAV as long as `--duration` asks.
        Writes,
        /// Exits 0 and writes nothing.
        WritesNothing,
        /// Writes half of what was asked.
        WritesShort,
        Fails,
        /// Like Stable Audio 3 (`docs/engines/sa3.md#whole-seconds`): a knock and then silence for a
        /// whole `--duration`, steady noise for a fractional one. Of a start it is told the length and
        /// half a second more, as the tool does.
        LikeTheModel,
    }

    struct FakeRunner {
        behaviour: Behaviour,
        calls: Arc<Mutex<Vec<Vec<String>>>>,
        /// The start sound the last run was given.
        start: Arc<Mutex<Option<Sound>>>,
    }

    fn value_of<'a>(args: &'a [String], flag: &str) -> &'a str {
        let at = args.iter().position(|a| a == flag).unwrap();
        &args[at + 1]
    }

    impl Runner for FakeRunner {
        fn run(&self, _tool: &Path, args: &[OsString], timeout: Duration) -> Result<()> {
            assert_eq!(timeout, RUN_TIMEOUT);
            let args: Vec<String> = args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            self.calls.lock().push(args.clone());
            let is_varied = args.iter().any(|a| a == "--init");
            let seconds: f32 = if is_varied {
                assert!(
                    !args.iter().any(|a| a == "--duration"),
                    "the tool refuses both"
                );
                let start = std::fs::read(value_of(&args, "--init")).unwrap();
                *self.start.lock() = Some(Sound::read(&start).unwrap());
                Sound::read(&start).unwrap().seconds()
            } else {
                value_of(&args, "--duration").parse().unwrap()
            };
            if let Behaviour::LikeTheModel = self.behaviour {
                let frames = (seconds * 44_100.0).round() as usize;
                let told = seconds + if is_varied { 0.5 } else { 0.0 };
                let whole = told.fract() == 0.0;
                let samples = (0..frames * 2)
                    .map(|i| {
                        let n = i / 2;
                        if whole {
                            // A 50 ms knock, then silence.
                            if n < 2_205 {
                                0.5 * (n as f32 * 0.3).sin()
                            } else {
                                0.0
                            }
                        } else {
                            // Hiss: a cheap pseudo-random sequence at about -12 dBFS.
                            let h = (n as u32).wrapping_mul(2_654_435_761) >> 16;
                            (h as f32 / 65_535.0 - 0.5) * 0.5
                        }
                    })
                    .collect();
                let sound = Sound {
                    spec: hound::WavSpec {
                        channels: 2,
                        sample_rate: 44_100,
                        bits_per_sample: 16,
                        sample_format: hound::SampleFormat::Int,
                    },
                    samples,
                };
                std::fs::write(value_of(&args, "--out"), sound.to_wav()?)?;
                return Ok(());
            }
            let frames = match self.behaviour {
                Behaviour::Writes => (seconds * 44_100.0).round() as usize,
                Behaviour::WritesShort => (seconds * 22_050.0) as usize,
                Behaviour::WritesNothing => return Ok(()),
                Behaviour::Fails => anyhow::bail!(args::failure("exit 1", "error: out of memory")),
                Behaviour::LikeTheModel => unreachable!("handled above"),
            };
            let sound = Sound {
                spec: hound::WavSpec {
                    channels: 2,
                    sample_rate: 44_100,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
                samples: (0..frames * 2)
                    .map(|i| ((i % 200) as f32 / 400.0) - 0.25)
                    .collect(),
            };
            std::fs::write(value_of(&args, "--out"), sound.to_wav()?)?;
            Ok(())
        }
    }

    struct Rig {
        root: tempfile::TempDir,
        engine: Sa3Engine,
        tool_asked: Arc<AtomicUsize>,
        calls: Arc<Mutex<Vec<Vec<String>>>>,
        start: Arc<Mutex<Option<Sound>>>,
    }

    fn rig(behaviour: Behaviour) -> Rig {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(MODEL);
        std::fs::create_dir_all(&dir).unwrap();
        for (_, name) in FILES {
            std::fs::write(dir.join(name), b"gguf").unwrap();
        }
        let tool = root.path().join("sa3-generate");
        std::fs::write(&tool, b"").unwrap();
        let tool_asked = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let start = Arc::new(Mutex::new(None));
        let engine = Sa3Engine::with_parts(
            root.path(),
            Box::new(FakeTool {
                path: tool,
                asked: tool_asked.clone(),
            }),
            Box::new(FakeRunner {
                behaviour,
                calls: calls.clone(),
                start: start.clone(),
            }),
        );
        Rig {
            root,
            engine,
            tool_asked,
            calls,
            start,
        }
    }

    const FILES: [(ModelFileRole, &str); 5] = [
        (ModelFileRole::Tokenizer, "vocab.gguf"),
        (ModelFileRole::TextEncoder, "t5.gguf"),
        (ModelFileRole::Conditioner, "cond.gguf"),
        (ModelFileRole::DiffusionModel, "dit.gguf"),
        (ModelFileRole::Vae, "same.gguf"),
    ];

    fn source(max_seconds: Option<f32>) -> ModelSource {
        ModelSource {
            engine: ModelEngine::Sa3Cpp,
            files: FILES
                .iter()
                .map(|(role, name)| ModelFile {
                    role: *role,
                    url: format!("https://unreachable.invalid/{name}"),
                    filename: (*name).into(),
                    approx_bytes: None,
                    sha256: None,
                })
                .collect(),
            cli_defaults: ModelCliDefaults {
                steps: 8,
                cfg_scale: 1.0,
                max_seconds,
                ..Default::default()
            },
        }
    }

    fn task(seconds: f32, seed: Option<u64>, looped: bool) -> Task {
        Task::Sound(SoundParams {
            prompt: "a diesel truck engine idling".into(),
            seconds,
            seed,
            looped,
            ext: "wav".into(),
            init_audio_url: None,
            denoise: None,
        })
    }

    /// A start sound of `frames` frames at half scale, inline.
    fn start_of(frames: usize) -> String {
        use base64::Engine as _;
        let sound = Sound {
            spec: hound::WavSpec {
                channels: 2,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
            samples: vec![0.5; frames * 2],
        };
        let bytes = base64::engine::general_purpose::STANDARD.encode(sound.to_wav().unwrap());
        format!("data:audio/unknown;base64,{bytes}")
    }

    fn varied(seconds: f32, url: String, denoise: Option<f32>, looped: bool) -> Task {
        Task::Sound(SoundParams {
            prompt: "a knock".into(),
            seconds,
            seed: Some(7),
            looped,
            ext: "wav".into(),
            init_audio_url: Some(url),
            denoise,
        })
    }

    fn sound_of(result: TaskResult) -> Sound {
        let TaskResult::Sound { bytes, ext } = result else {
            panic!("expected a sound")
        };
        assert_eq!(ext, "wav");
        Sound::read(&bytes).unwrap()
    }

    #[test]
    fn it_serves_sounds_only_under_its_backend_name() {
        let rig = rig(Behaviour::Writes);
        assert_eq!(rig.engine.name(), "sa3");
        let caps = rig.engine.capabilities();
        assert_eq!(caps.kinds(), vec![TaskKind::Sound]);
        let image = Task::Image(Default::default());
        let err = rig
            .engine
            .dispatch_with_source(MODEL, image, &source(None))
            .unwrap_err();
        assert!(err.to_string().contains("cannot serve image"), "{err}");
        assert!(rig.engine.dispatch(MODEL, task(5.0, None, false)).is_err());
    }

    #[test]
    fn a_sound_is_made_from_the_sources_files_at_the_asked_length() {
        let rig = rig(Behaviour::Writes);
        let made = rig
            .engine
            .dispatch_with_source(MODEL, task(5.0, Some(42), false), &source(Some(60.0)))
            .unwrap();
        let sound = sound_of(made);
        assert_eq!(sound.frames(), 220_500);
        assert_eq!(sound.spec.sample_rate, 44_100);
        assert_eq!(sound.spec.channels, 2);

        let calls = rig.calls.lock();
        let args = &calls[0];
        let dir = rig.root.path().join(MODEL);
        for (flag, name) in [
            ("--tok", "vocab.gguf"),
            ("--t5", "t5.gguf"),
            ("--cond", "cond.gguf"),
            ("--dit", "dit.gguf"),
            ("--same", "same.gguf"),
        ] {
            assert_eq!(value_of(args, flag), dir.join(name).to_string_lossy());
        }
        assert_eq!(value_of(args, "--prompt"), "a diesel truck engine idling");
        assert_eq!(value_of(args, "--duration"), "5");
        assert_eq!(value_of(args, "--seed"), "42");
        assert_eq!(value_of(args, "--steps"), "8");
    }

    #[test]
    fn a_loop_is_made_with_its_overlap_and_comes_back_at_the_asked_length() {
        let rig = rig(Behaviour::Writes);
        let made = rig
            .engine
            .dispatch_with_source(MODEL, task(2.0, Some(1), true), &source(None))
            .unwrap();
        assert_eq!(sound_of(made).frames(), 88_200);
        // 2 s plus a 0.5 s overlap, asked as whole seconds.
        assert_eq!(value_of(&rig.calls.lock()[0], "--duration"), "3");
    }

    #[test]
    fn a_varied_sound_starts_from_the_given_one_with_silence_up_to_a_whole_second() {
        let rig = rig(Behaviour::Writes);
        let task = varied(0.35, start_of(13_230), Some(0.1), false);
        let made = rig
            .engine
            .dispatch_with_source(MODEL, task, &source(None))
            .unwrap();
        assert_eq!(sound_of(made).frames(), 15_435);

        let calls = rig.calls.lock();
        assert_eq!(value_of(&calls[0], "--init-noise-level"), "0.1");
        assert_eq!(value_of(&calls[0], "--prompt"), "a knock");
        assert_eq!(value_of(&calls[0], "--seed"), "7");
        let start = rig.start.lock().take().unwrap();
        assert_eq!(start.frames(), 22_050);
        assert!((start.samples[13_229 * 2] - 0.5).abs() < 0.001);
        assert_eq!(start.samples[13_230 * 2], 0.0);
    }

    #[test]
    fn a_varied_sound_goes_halfway_when_nobody_says_how_far_and_a_longer_start_is_cut() {
        let rig = rig(Behaviour::Writes);
        let task = varied(1.0, start_of(88_200), None, true);
        let made = rig
            .engine
            .dispatch_with_source(MODEL, task, &source(None))
            .unwrap();
        assert_eq!(sound_of(made).frames(), 44_100);
        assert_eq!(value_of(&rig.calls.lock()[0], "--init-noise-level"), "0.5");
        // 1 s plus a 0.25 s overlap, and on to the next half second.
        assert_eq!(rig.start.lock().take().unwrap().frames(), 66_150);
    }

    #[test]
    fn a_start_that_is_no_wav_is_refused_for_good_before_anything_runs() {
        let rig = rig(Behaviour::Writes);
        for url in [
            "data:audio/mpeg;base64,SUQzBAAAAAAA",
            "https://studio.invalid/a.wav",
        ] {
            let err = rig
                .engine
                .dispatch_with_source(MODEL, varied(1.0, url.into(), None, false), &source(None))
                .unwrap_err();
            assert!(err.to_string().contains("not a WAV"), "{err}");
            assert!(crate::runtime::is_permanent_failure(&err), "{err}");
        }
        assert!(rig.calls.lock().is_empty());
    }

    #[test]
    fn an_unseeded_sound_gets_a_seed_of_its_own() {
        let rig = rig(Behaviour::Writes);
        let calls = rig.calls.clone();
        let logs = crate::test_support::capture(move || {
            rig.engine
                .dispatch_with_source(MODEL, task(1.0, None, false), &source(None))
                .unwrap();
        });
        let seed = value_of(&calls.lock()[0], "--seed").to_string();
        assert!(seed.parse::<u64>().is_ok(), "{seed}");
        assert!(logs.contains(&format!("seed={seed}")), "{logs}");
        assert!(logs.contains("sound made"), "{logs}");
    }

    #[test]
    fn the_tool_is_found_once_for_every_job() {
        let rig = rig(Behaviour::Writes);
        for _ in 0..3 {
            rig.engine
                .dispatch_with_source(MODEL, task(1.0, Some(1), false), &source(None))
                .unwrap();
        }
        assert_eq!(rig.tool_asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn what_cannot_be_made_is_refused_before_anything_runs() {
        let rig = rig(Behaviour::Writes);
        let too_long = rig
            .engine
            .dispatch_with_source(MODEL, task(61.0, None, false), &source(Some(60.0)))
            .unwrap_err();
        assert!(too_long.to_string().contains("at most 60"), "{too_long}");
        let mut no_tokenizer = source(None);
        no_tokenizer
            .files
            .retain(|f| f.role != ModelFileRole::Tokenizer);
        let missing = rig
            .engine
            .dispatch_with_source(MODEL, task(1.0, None, false), &no_tokenizer)
            .unwrap_err();
        assert!(missing.to_string().contains("tokenizer"), "{missing}");
        assert!(rig.calls.lock().is_empty());
        assert_eq!(rig.tool_asked.load(Ordering::SeqCst), 0);
    }

    /// Stable Audio 3 was trained with `seconds_total` a whole number (the clip's length rounded
    /// up); a fractional one makes steady noise.  The engine asks for whole seconds and cuts to the
    /// asked length, so no length makes noise.
    #[test]
    fn a_fractional_length_never_makes_noise() {
        for (seconds, looped) in [
            (1.5, false),
            (2.2, false),
            (0.5, false),
            (2.0, true),
            (1.3, true),
        ] {
            let rig = rig(Behaviour::LikeTheModel);
            let made = rig
                .engine
                .dispatch_with_source(MODEL, task(seconds, Some(1), looped), &source(None))
                .unwrap();
            let sound = sound_of(made);
            assert_eq!(sound.frames(), sound.frames_in(seconds), "{seconds} s");
            let quietest = sound.quietest_dbfs(0.1);
            assert!(
                quietest < -60.0,
                "{seconds} s (loop {looped}): quietest tenth {quietest} dBFS is noise"
            );
            let asked: f32 = value_of(&rig.calls.lock()[0], "--duration")
                .parse()
                .unwrap();
            assert_eq!(
                asked.fract(),
                0.0,
                "{seconds} s asked the model for {asked} s"
            );
        }
    }

    /// The tool tells the model the length of a start and half a second more, so a start is laid out
    /// to what makes that whole.
    #[test]
    fn a_varied_sound_never_makes_noise() {
        for (seconds, looped, laid_out) in [
            (1.0, false, 1.5),
            (0.35, false, 0.5),
            (1.5, false, 1.5),
            (1.6, false, 2.5),
            (4.0, true, 5.5),
        ] {
            let rig = rig(Behaviour::LikeTheModel);
            let task = varied(seconds, start_of(13_230), Some(0.1), looped);
            let made = rig
                .engine
                .dispatch_with_source(MODEL, task, &source(None))
                .unwrap();
            let sound = sound_of(made);
            assert_eq!(sound.frames(), sound.frames_in(seconds), "{seconds} s");
            let quietest = sound.quietest_dbfs(0.1);
            assert!(
                quietest < -60.0,
                "{seconds} s (loop {looped}): quietest tenth {quietest} dBFS is noise"
            );
            let start = rig.start.lock().take().unwrap();
            assert_eq!(start.frames(), start.frames_in(laid_out), "{seconds} s");
        }
    }

    /// A request the engine can never make fails `retryable: false`, so the studio does not queue it
    /// again; a failed run may succeed on another try or another worker.
    #[test]
    fn what_can_never_be_made_is_a_permanent_failure_and_a_failed_run_is_not() {
        let writes = rig(Behaviour::Writes);
        let too_long = writes
            .engine
            .dispatch_with_source(MODEL, task(61.0, None, false), &source(Some(60.0)))
            .unwrap_err();
        assert!(
            crate::runtime::is_permanent_failure(&too_long),
            "{too_long}"
        );
        let mut no_vae = source(None);
        no_vae.files.retain(|f| f.role != ModelFileRole::Vae);
        let missing = writes
            .engine
            .dispatch_with_source(MODEL, task(1.0, None, false), &no_vae)
            .unwrap_err();
        assert!(crate::runtime::is_permanent_failure(&missing), "{missing}");
        let blank = Task::Sound(SoundParams {
            prompt: " ".into(),
            seconds: 1.0,
            seed: None,
            looped: false,
            ext: "wav".into(),
            init_audio_url: None,
            denoise: None,
        });
        let blank = writes
            .engine
            .dispatch_with_source(MODEL, blank, &source(None))
            .unwrap_err();
        assert!(crate::runtime::is_permanent_failure(&blank), "{blank}");

        let failed = rig(Behaviour::Fails)
            .engine
            .dispatch_with_source(MODEL, task(1.0, None, false), &source(None))
            .unwrap_err();
        assert!(!crate::runtime::is_permanent_failure(&failed), "{failed}");
    }

    #[test]
    fn a_failed_run_says_what_the_tool_said() {
        let rig = rig(Behaviour::Fails);
        let err = rig
            .engine
            .dispatch_with_source(MODEL, task(1.0, None, false), &source(None))
            .unwrap_err();
        assert!(err.to_string().contains("error: out of memory"), "{err}");
    }

    #[test]
    fn a_run_that_writes_nothing_or_too_little_fails() {
        let nothing = rig(Behaviour::WritesNothing)
            .engine
            .dispatch_with_source(MODEL, task(1.0, None, false), &source(None))
            .unwrap_err();
        assert!(
            format!("{nothing:#}").contains("wrote no sound"),
            "{nothing:#}"
        );
        let short = rig(Behaviour::WritesShort)
            .engine
            .dispatch_with_source(MODEL, task(2.0, None, false), &source(None))
            .unwrap_err();
        assert!(short.to_string().contains("shorter than asked"), "{short}");
    }
}
