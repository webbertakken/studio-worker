//! The engine on fakes: a program that is any file, commands that answer as `acemusic` does, a
//! device with memory to say, and a service that makes a song from its events.

use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use super::service::{EnvChanges, ServiceClient, ServiceLauncher, ServiceProcess, Timings};
use super::*;
use crate::admission::NoAnswer;
use crate::types::ModelCliDefaults;

const MODEL: &str = "ace-music-v1-flash";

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

#[derive(Default)]
struct Ran {
    commands: Mutex<Vec<(Vec<String>, EnvChanges)>>,
    download_fails: std::sync::atomic::AtomicBool,
}

struct FakeCommands(Arc<Ran>);

impl Commands for FakeCommands {
    fn run(
        &self,
        _tool: &Path,
        args: &[OsString],
        env: &[(OsString, Option<OsString>)],
        _timeout: Duration,
    ) -> Result<String> {
        let args: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        self.0.commands.lock().push((args.clone(), env.to_vec()));
        match args[0].as_str() {
            "download" if self.0.download_fails.load(Ordering::SeqCst) => {
                bail!("Hugging Face did not answer")
            }
            "download" => Ok(
                json!({ "folders": ["lm", "dit", "decoder"], "bytes": 10, "downloaded": false })
                    .to_string(),
            ),
            "setup" => Ok("Python environment is ready".into()),
            "hardware" => Ok(json!({ "recommended": {
                "tier": "12 GB", "precision": "int8", "staged": false, "gpu_memory_utilization": 0.4
            } })
            .to_string()),
            other => bail!("unexpected command {other}"),
        }
    }
}

struct Memory {
    free: Result<Option<f32>, NoAnswer>,
    total: Option<f32>,
}

impl MemoryProbe for Memory {
    fn free_gib(&self) -> Result<Option<f32>, NoAnswer> {
        self.free
    }
    fn total_gib(&self) -> Option<f32> {
        self.total
    }
    fn host_available_gib(&self) -> Option<f32> {
        None
    }
}

#[derive(Default)]
struct Service {
    launches: Mutex<Vec<Launch>>,
    bodies: Mutex<Vec<Value>>,
    load_fails: std::sync::atomic::AtomicBool,
}

struct Process;

impl ServiceProcess for Process {
    fn exited(&mut self) -> Option<String> {
        None
    }
    fn output_tail(&self) -> String {
        String::new()
    }
    fn kill_takes_all(&self) -> bool {
        true
    }
    fn kill(&mut self) {}
}

struct Launcher(Arc<Service>);

impl ServiceLauncher for Launcher {
    fn free_port(&self) -> Result<u16> {
        Ok(41_000)
    }
    fn spawn(&self, _tool: &Path, launch: &Launch) -> Result<Box<dyn ServiceProcess>> {
        self.0.launches.lock().push(launch.clone());
        Ok(Box::new(Process))
    }
}

struct Client(Arc<Service>);

impl ServiceClient for Client {
    fn readiness(&self, _port: u16) -> Option<String> {
        let failed = self.0.load_fails.load(Ordering::SeqCst);
        Some(if failed { "failed" } else { "ready" }.into())
    }
    fn create(&self, _port: u16, body: &Value) -> Result<String> {
        self.0.bodies.lock().push(body.clone());
        Ok("song".into())
    }
    fn events(&self, _port: u16, _id: &str, _since: u64) -> Result<Value> {
        Ok(json!({ "status": "complete", "events": [
            { "seq": 1, "event": "status", "status": "running", "seed": 31 },
            { "seq": 2, "event": "metadata", "metadata": { "bpm": 118, "keyscale": "A major" } },
            { "seq": 3, "event": "abc_final", "text": "X:1\nK:A\n" },
            { "seq": 4, "event": "status", "status": "complete", "samples": 1_440_000 }
        ] }))
    }
    fn audio(&self, _port: u16, _id: &str, ext: &str) -> Result<Vec<u8>> {
        if ext != "wav" {
            return Ok(format!("{ext} song").into_bytes());
        }
        // A WAV as long as the last song asked, at 8 000 frames a second.
        let seconds = self.0.bodies.lock().last().unwrap()["duration"]
            .as_f64()
            .unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 8_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let frames = (seconds * 8_000.0).round() as usize;
        let samples = (0..frames).map(|n| (n % 100) as f32 / 200.0).collect();
        crate::sound::Sound { spec, samples }.to_wav()
    }
    fn stop(&self, _port: u16, _id: &str) -> Result<()> {
        Ok(())
    }
    fn delete(&self, _port: u16, _id: &str) -> Result<()> {
        Ok(())
    }
    fn shutdown(&self, _port: u16) -> Result<()> {
        Ok(())
    }
}

struct Rig {
    root: tempfile::TempDir,
    engine: AceMusicEngine,
    tool_asked: Arc<AtomicUsize>,
    ran: Arc<Ran>,
    service: Arc<Service>,
}

fn rig_with(free: Option<f32>, platform: Option<String>) -> Rig {
    let root = tempfile::tempdir().unwrap();
    let tool = root.path().join("acemusic-program");
    std::fs::write(&tool, b"").unwrap();
    let tool_asked = Arc::new(AtomicUsize::new(0));
    let ran = Arc::new(Ran::default());
    let service = Arc::new(Service::default());
    let warm = Arc::new(WarmMusicService::new(
        Box::new(Launcher(Arc::clone(&service))),
        Box::new(Client(Arc::clone(&service))),
        Timings {
            start_timeout: Duration::from_millis(50),
            ready_poll: Duration::from_millis(1),
            song_timeout: Duration::from_millis(50),
            event_poll: Duration::from_millis(1),
            shutdown_grace: Duration::from_millis(1),
        },
    ));
    let engine = AceMusicEngine::with_parts(
        root.path(),
        Box::new(FakeTool {
            path: tool,
            asked: Arc::clone(&tool_asked),
        }),
        Box::new(FakeCommands(Arc::clone(&ran))),
        Box::new(Memory {
            free: Ok(free),
            total: Some(24.0),
        }),
        warm,
        platform,
    );
    Rig {
        root,
        engine,
        tool_asked,
        ran,
        service,
    }
}

fn rig() -> Rig {
    rig_with(Some(14.3), None)
}

fn source() -> ModelSource {
    ModelSource {
        engine: ModelEngine::AceMusic,
        files: vec![],
        cli_defaults: ModelCliDefaults {
            max_seconds: Some(600.0),
            keep_warm_seconds: Some(600),
            ..Default::default()
        },
    }
}

fn task(caption: &str) -> Task {
    Task::Music(MusicParams {
        caption: caption.into(),
        lyrics: "[Verse]\nneon on the water".into(),
        duration: Some(30.0),
        seed: Some(31),
        ext: "mp3".into(),
        ..Default::default()
    })
}

impl Rig {
    /// Weights as a finished download leaves them.
    fn with_weights(self) -> Self {
        for folder in ["lm", "dit", "decoder"] {
            let folder = self.weights().join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("model.safetensors"), folder.to_str().unwrap()).unwrap();
        }
        self
    }

    fn weights(&self) -> PathBuf {
        self.root.path().join(MODEL)
    }

    /// A song on a service that has to start, as after another job took the device memory.
    fn cold_song(&self) -> Result<TaskResult> {
        self.engine.service().evict("another job");
        self.engine
            .dispatch_with_source(MODEL, task("synth pop"), &source())
    }

    /// How often the weights were checked: every `acemusic download` hashes all of them.
    fn weight_checks(&self) -> usize {
        let commands = self.ran.commands.lock();
        commands.iter().filter(|(a, _)| a[0] == "download").count()
    }
}

fn env_value(env: &[(OsString, Option<OsString>)], key: &str) -> Option<Option<OsString>> {
    env.iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
}

#[test]
fn it_serves_music_only_where_ace_music_runs() {
    let here = rig();
    assert_eq!(here.engine.name(), "acemusic");
    assert_eq!(here.engine.capabilities().kinds(), vec![TaskKind::Music]);
    assert_eq!(here.engine.model_engines(), vec![ModelEngine::AceMusic]);
    let elsewhere = rig_with(Some(14.3), Some("no NVIDIA GPU".into()));
    assert!(elsewhere.engine.capabilities().kinds().is_empty());
    let err = elsewhere
        .engine
        .dispatch_with_source(MODEL, task("synth pop"), &source())
        .unwrap_err();
    assert!(err.to_string().contains("no NVIDIA GPU"), "{err}");
    assert_eq!(elsewhere.tool_asked.load(Ordering::SeqCst), 0);
}

#[test]
fn other_kinds_and_a_dispatch_without_a_source_are_refused() {
    let rig = rig();
    let err = rig
        .engine
        .dispatch_with_source(MODEL, Task::Image(Default::default()), &source())
        .unwrap_err();
    assert!(err.to_string().contains("cannot serve image"), "{err}");
    assert!(rig.engine.dispatch(MODEL, task("synth pop")).is_err());
}

#[test]
fn the_first_song_prepares_and_sizes_the_service_then_makes_the_song() {
    let rig = rig();
    let made = rig
        .engine
        .dispatch_with_source(MODEL, task("synth pop"), &source())
        .unwrap();
    let TaskResult::Music { bytes, ext, meta } = made else {
        panic!("expected a song")
    };
    assert_eq!(bytes, b"mp3 song");
    assert_eq!(ext, "mp3");
    assert_eq!(meta["seed"], 31);
    assert_eq!(meta["seconds"], 30.0);
    assert_eq!(meta["plan"]["keyscale"], "A major");
    assert_eq!(meta["score"], "X:1\nK:A\n");

    let commands = rig.ran.commands.lock();
    let names: Vec<&str> = commands.iter().map(|(a, _)| a[0].as_str()).collect();
    assert_eq!(names, ["download", "setup", "hardware"]);
    let weights = rig.root.path().join(MODEL);
    assert_eq!(commands[0].0[3], weights.to_string_lossy());
    let state = rig.root.path().join("acemusic");
    for (_, env) in commands.iter() {
        assert_eq!(
            env_value(env, "ACEMUSIC_RUNTIME_DIR"),
            Some(Some(state.join("runtime").into()))
        );
        assert_eq!(env_value(env, "VIRTUAL_ENV"), Some(None));
    }
    // 14.3 GiB free: the configuration of a 12 GiB card.
    assert_eq!(
        env_value(&commands[2].1, "ACEMUSIC_SIMULATE_VRAM_GIB"),
        Some(Some("12".into()))
    );
    assert_eq!(
        env_value(&commands[0].1, "ACEMUSIC_SIMULATE_VRAM_GIB"),
        Some(None)
    );

    let launches = rig.service.launches.lock();
    let args: Vec<String> = launches[0]
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args,
        [
            "serve".to_string(),
            "--port".into(),
            "41000".into(),
            "--models".into(),
            weights.to_string_lossy().into_owned(),
            "--out".into(),
            state.join("songs").to_string_lossy().into_owned(),
            "--gpu-memory-utilization".into(),
            // 0.4 of a 12 GiB card is 0.2 of the 24 GiB one.
            "0.20".into(),
        ]
    );
    assert_eq!(
        env_value(&launches[0].env, "ACEMUSIC_SIMULATE_VRAM_GIB"),
        Some(Some("12".into()))
    );
    assert!(state.join("songs").is_dir());
    assert_eq!(launches[0].logs, state.join("songs").join("logs"));
    let body = &rig.service.bodies.lock()[0];
    assert_eq!(body["caption"], "synth pop");
    assert_eq!(body["duration"], 30.0);
    assert_eq!(body["seed"], 31);
}

#[test]
fn a_warm_service_makes_the_next_song_without_preparing_again() {
    let rig = rig();
    for _ in 0..3 {
        rig.engine
            .dispatch_with_source(MODEL, task("synth pop"), &source())
            .unwrap();
    }
    assert_eq!(rig.ran.commands.lock().len(), 3, "prepared once");
    assert_eq!(rig.service.launches.lock().len(), 1);
    assert_eq!(rig.tool_asked.load(Ordering::SeqCst), 1);
    assert_eq!(rig.service.bodies.lock().len(), 3);
}

#[test]
fn a_later_start_does_not_check_unchanged_weights_again() {
    let rig = rig().with_weights();
    for _ in 0..3 {
        rig.cold_song().unwrap();
    }
    assert_eq!(rig.service.launches.lock().len(), 3);
    assert_eq!(rig.weight_checks(), 1);
}

#[test]
fn weights_that_changed_since_are_checked_again() {
    let rig = rig().with_weights();
    let file = rig.weights().join("dit").join("model.safetensors");
    rig.cold_song().unwrap();

    std::fs::write(&file, "cut short").unwrap();
    rig.cold_song().unwrap();
    assert_eq!(rig.weight_checks(), 2, "another size");

    let written = std::fs::metadata(&file).unwrap().modified().unwrap();
    let later = written + Duration::from_secs(2);
    let open = std::fs::File::options().write(true).open(&file).unwrap();
    open.set_modified(later).unwrap();
    rig.cold_song().unwrap();
    assert_eq!(rig.weight_checks(), 3, "the same size, written later");

    std::fs::remove_file(&file).unwrap();
    rig.cold_song().unwrap();
    assert_eq!(rig.weight_checks(), 4, "gone");
}

#[test]
fn after_a_failed_song_the_weights_are_checked_again() {
    let rig = rig().with_weights();
    rig.cold_song().unwrap();
    rig.service.load_fails.store(true, Ordering::SeqCst);
    rig.cold_song().unwrap_err();
    assert_eq!(rig.weight_checks(), 1);

    rig.service.load_fails.store(false, Ordering::SeqCst);
    rig.cold_song().unwrap();
    assert_eq!(rig.weight_checks(), 2);
}

#[test]
fn a_check_that_could_not_be_done_is_not_a_check() {
    let rig = rig().with_weights();
    rig.ran.download_fails.store(true, Ordering::SeqCst);
    rig.cold_song().unwrap();
    rig.ran.download_fails.store(false, Ordering::SeqCst);
    rig.cold_song().unwrap();
    rig.cold_song().unwrap();
    assert_eq!(rig.weight_checks(), 2);
}

#[test]
fn unknown_device_memory_lets_the_service_size_itself() {
    let rig = rig_with(None, None);
    rig.engine
        .dispatch_with_source(MODEL, task("synth pop"), &source())
        .unwrap();
    let names: Vec<String> = rig
        .ran
        .commands
        .lock()
        .iter()
        .map(|(a, _)| a[0].clone())
        .collect();
    assert_eq!(names, ["download", "setup"]);
    let launch = &rig.service.launches.lock()[0];
    assert!(!launch.args.iter().any(|a| a == "--gpu-memory-utilization"));
    assert_eq!(
        env_value(&launch.env, "ACEMUSIC_SIMULATE_VRAM_GIB"),
        Some(None)
    );
}

#[test]
fn the_models_cap_bounds_the_plan_on_a_free_card() {
    let rig = rig_with(Some(23.6), None);
    let mut capped = source();
    capped.cli_defaults.max_vram_gib = Some(12.0);
    rig.engine
        .dispatch_with_source(MODEL, task("synth pop"), &capped)
        .unwrap();
    let launch = &rig.service.launches.lock()[0];
    assert_eq!(
        env_value(&launch.env, "ACEMUSIC_SIMULATE_VRAM_GIB"),
        Some(Some("12".into()))
    );
}

#[test]
fn what_cannot_be_made_is_refused_for_good_before_anything_runs() {
    let rig = rig();
    let mut short = source();
    short.cli_defaults.max_seconds = Some(20.0);
    for (asked, from) in [(task(" "), source()), (task("synth pop"), short)] {
        let err = rig
            .engine
            .dispatch_with_source(MODEL, asked, &from)
            .unwrap_err();
        assert!(crate::runtime::is_permanent_failure(&err), "{err}");
    }
    assert_eq!(rig.tool_asked.load(Ordering::SeqCst), 0);
    assert!(rig.ran.commands.lock().is_empty());
}

#[test]
fn offline_with_the_weights_here_the_song_goes_on() {
    let rig = rig();
    rig.ran.download_fails.store(true, Ordering::SeqCst);
    let weights = rig.root.path().join(MODEL);
    for folder in ["lm", "dit", "decoder"] {
        std::fs::create_dir_all(weights.join(folder)).unwrap();
    }
    rig.engine
        .dispatch_with_source(MODEL, task("synth pop"), &source())
        .unwrap();
    assert_eq!(rig.service.launches.lock().len(), 1);
}

#[test]
fn offline_without_the_weights_the_song_fails_and_may_be_tried_again() {
    let rig = rig();
    rig.ran.download_fails.store(true, Ordering::SeqCst);
    let err = rig
        .engine
        .dispatch_with_source(MODEL, task("synth pop"), &source())
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("Hugging Face did not answer"),
        "{err:#}"
    );
    assert!(!crate::runtime::is_permanent_failure(&err));
    assert!(rig.service.launches.lock().is_empty());
}

#[test]
fn weights_count_as_here_only_with_every_folder() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!has_weights(dir.path()));
    std::fs::create_dir_all(dir.path().join("dit")).unwrap();
    std::fs::create_dir_all(dir.path().join("decoder")).unwrap();
    assert!(!has_weights(dir.path()));
    std::fs::create_dir_all(dir.path().join("lm-int8")).unwrap();
    assert!(has_weights(dir.path()));
}

#[test]
fn the_platforms_ace_music_runs_on() {
    assert_eq!(platform_refusal("linux", "x86_64", true), None);
    assert_eq!(platform_refusal("windows", "x86_64", true), None);
    assert_eq!(platform_refusal("macos", "aarch64", false), None);
    assert!(platform_refusal("linux", "x86_64", false)
        .unwrap()
        .contains("NVIDIA"));
    assert!(platform_refusal("macos", "x86_64", false)
        .unwrap()
        .contains("Apple silicon"));
    assert!(platform_refusal("linux", "aarch64", true).is_some());
}

#[test]
fn a_loop_is_asked_longer_and_comes_back_as_wav_of_whole_bars() {
    let rig = rig();
    let Task::Music(song) = task("dusty drums") else {
        unreachable!()
    };
    let looped = Task::Music(MusicParams {
        lyrics: String::new(),
        looped: true,
        ext: "wav".into(),
        ..song
    });
    let made = rig
        .engine
        .dispatch_with_source(MODEL, looped, &source())
        .unwrap();
    let TaskResult::Music { bytes, ext, meta } = made else {
        panic!("expected a song")
    };
    assert_eq!(ext, "wav");
    let body = &rig.service.bodies.lock()[0];
    assert_eq!(
        body["duration"], 33.0,
        "30 s, a 1 s overlap and a 2 s margin"
    );
    // 118 bpm in 4/4: 15 bars of 2.034 s.
    assert!(
        (meta["seconds"].as_f64().unwrap() - 30.508).abs() < 1e-3,
        "{meta}"
    );
    assert_eq!(
        body["caption"],
        format!("dusty drums, {}", crate::music::LOOP_WORDS)
    );
    assert_eq!(crate::sound::Sound::read(&bytes).unwrap().frames(), 244_068);
}
