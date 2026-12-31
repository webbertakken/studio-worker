//! The pure parts of the acemusic engine: where everything lives under the models root, the
//! request a song is asked with, what its events add up to, and how the service is launched to
//! fit the device memory that is free (`docs/engines/acemusic.md`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::types::{MusicParams, StageSampling};

/// The sample rate of every song the service makes.
pub const SAMPLE_RATE: u64 = 48_000;

/// Where the engine keeps everything, under the worker's models root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    models_root: PathBuf,
}

impl Layout {
    pub fn new(models_root: &Path) -> Self {
        Self {
            models_root: models_root.to_path_buf(),
        }
    }

    /// The service's own state: its Python runtime, settings and songs.
    pub fn state(&self) -> PathBuf {
        self.models_root.join("acemusic")
    }

    /// `ACEMUSIC_RUNTIME_DIR`: uv and the Python environment `acemusic setup` prepares.
    pub fn runtime(&self) -> PathBuf {
        self.state().join("runtime")
    }

    /// `XDG_CONFIG_HOME`: `acemusic/settings.json` and `service.json`.
    pub fn config(&self) -> PathBuf {
        self.state().join("config")
    }

    /// `XDG_DATA_HOME`.
    pub fn data(&self) -> PathBuf {
        self.state().join("data")
    }

    /// `--out`: the service's song library; the engine deletes each song once fetched.
    pub fn songs(&self) -> PathBuf {
        self.state().join("songs")
    }

    /// Where the service's model processes write their logs (`lm.log`, `audio.log`).
    pub fn logs(&self) -> PathBuf {
        self.songs().join("logs")
    }

    /// The weights of `model` (`lm/`, `dit/`, `decoder/`), as `acemusic download` lays them out.
    pub fn weights(&self, model: &str) -> PathBuf {
        crate::engine::download::model_dir(&self.models_root, model)
    }

    /// The environment every `acemusic` command runs with: everything it keeps stays under
    /// [`Layout::state`], and no activated Python environment is taken for its own.
    pub fn env(&self) -> Vec<(OsString, Option<OsString>)> {
        vec![
            ("ACEMUSIC_RUNTIME_DIR".into(), Some(self.runtime().into())),
            ("XDG_CONFIG_HOME".into(), Some(self.config().into())),
            ("XDG_DATA_HOME".into(), Some(self.data().into())),
            ("VIRTUAL_ENV".into(), None),
            ("CONDA_PREFIX".into(), None),
            ("ACEMUSIC_HOST".into(), None),
            ("ACEMUSIC_SIMULATE_VRAM_GIB".into(), None),
        ]
    }
}

/// The `POST /api/sessions` body for `params`: only what is set, so the service's evaluated
/// defaults apply to the rest, then the job's options untouched over it (the service checks
/// them).  One song, rendered as it streams.
pub fn session_body(params: &MusicParams) -> Value {
    let mut body = Map::new();
    body.insert("caption".into(), json!(params.caption));
    body.insert("lyrics".into(), json!(params.lyrics));
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            body.insert(key.into(), value);
        }
    };
    put("duration", params.duration.map(|d| json!(d)));
    put("seed", params.seed.map(|s| json!(s)));
    put("abc", params.abc.then_some(Value::Bool(true)));
    put("score", params.score.as_ref().map(|s| json!(s)));
    put("bpm", params.bpm.map(|b| json!(b)));
    put("keyscale", params.keyscale.as_ref().map(|k| json!(k)));
    put("timesignature", params.timesignature.map(|t| json!(t)));
    put("sampler", params.sampler.as_ref().map(|s| json!(s)));
    put("steps", params.steps.map(|s| json!(s)));
    put("cfg_scale", params.cfg_scale.map(|c| json!(c)));
    if let Some(sampling) = &params.sampling {
        let stages: Map<String, Value> = [
            ("plan", &sampling.plan),
            ("abc", &sampling.abc),
            ("music", &sampling.music),
        ]
        .into_iter()
        .filter_map(|(name, stage)| Some((name.to_string(), stage_body(stage.as_ref()?))))
        .filter(|(_, stage)| stage.as_object().is_some_and(|o| !o.is_empty()))
        .collect();
        if !stages.is_empty() {
            body.insert("sampling".into(), Value::Object(stages));
        }
    }
    for (key, value) in &params.options {
        body.insert(key.clone(), value.clone());
    }
    body.insert("batch".into(), json!(1));
    Value::Object(body)
}

fn stage_body(stage: &StageSampling) -> Value {
    let mut out = Map::new();
    let fields = [
        ("temperature", stage.temperature.map(|v| json!(v))),
        ("top_k", stage.top_k.map(|v| json!(v))),
        ("top_p", stage.top_p.map(|v| json!(v))),
        ("penalty", stage.penalty.map(|v| json!(v))),
        ("window", stage.window.map(|v| json!(v))),
    ];
    for (key, value) in fields {
        if let Some(value) = value {
            out.insert(key.into(), value);
        }
    }
    Value::Object(out)
}

/// Where a song stands, from the events read so far.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Progress {
    /// The `seq` of the last event read: the next page asks `since` it.
    pub last_seq: u64,
    /// The song's status as the last page said it.
    pub status: String,
    /// The seed the service used (the first `status` event).
    pub seed: Option<u64>,
    /// The plan: tempo, key, metre, length, language and the model's own description.
    pub plan: Option<Value>,
    /// The score so far (`abc`), or finished (`abc_final`).
    pub score: Option<String>,
    /// The samples made, from the last `status` event.
    pub samples: Option<u64>,
    /// The last `error` event's message.
    pub error: Option<String>,
    /// The last language-model stage and its tokens, for the job log.
    pub stage: Option<(String, u64)>,
}

/// The statuses after which a song changes no more.
pub const FINAL_STATUSES: [&str; 4] = ["complete", "failed", "stopped", "paused"];

impl Progress {
    /// Read one page of `GET /api/sessions/{id}/events`.
    pub fn absorb(&mut self, page: &Value) {
        if let Some(status) = page.get("status").and_then(Value::as_str) {
            self.status = status.to_string();
        }
        for event in page
            .get("events")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(seq) = event.get("seq").and_then(Value::as_u64) {
                self.last_seq = self.last_seq.max(seq);
            }
            match event.get("event").and_then(Value::as_str) {
                Some("status") => {
                    if let Some(seed) = event.get("seed").and_then(Value::as_u64) {
                        self.seed = Some(seed);
                    }
                    if let Some(samples) = event.get("samples").and_then(Value::as_u64) {
                        self.samples = Some(samples);
                    }
                }
                Some("metadata") => self.plan = event.get("metadata").cloned(),
                Some("abc" | "abc_final") => {
                    if let Some(text) = event.get("text").and_then(Value::as_str) {
                        self.score = Some(text.to_string());
                    }
                }
                Some("lm_progress") => {
                    let stage = event.get("stage").and_then(Value::as_str);
                    let tokens = event.get("tokens").and_then(Value::as_u64);
                    if let (Some(stage), Some(tokens)) = (stage, tokens) {
                        self.stage = Some((stage.to_string(), tokens));
                    }
                }
                Some("error") => {
                    self.error = event
                        .get("message")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
                _ => {}
            }
        }
    }

    /// Whether the song changes no more.
    pub fn finished(&self) -> bool {
        FINAL_STATUSES.contains(&self.status.as_str())
    }

    /// The song's length in seconds, from its samples.
    pub fn seconds(&self) -> Option<f64> {
        self.samples.map(|s| s as f64 / SAMPLE_RATE as f64)
    }

    /// What the job reports beside the song (`generationMeta`): its seed, length, plan and score.
    pub fn meta(&self) -> Value {
        let plan = self.plan.as_ref().map(|plan| {
            let mut kept = Map::new();
            for key in [
                "bpm",
                "keyscale",
                "timesignature",
                "duration",
                "language",
                "caption",
            ] {
                if let Some(value) = plan.get(key).filter(|v| !v.is_null()) {
                    kept.insert(key.into(), value.clone());
                }
            }
            Value::Object(kept)
        });
        json!({
            "seed": self.seed,
            "seconds": self.seconds(),
            "plan": plan,
            "score": self.score,
        })
    }
}

/// How the service is launched on the device memory free now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LaunchPlan {
    /// `ACEMUSIC_SIMULATE_VRAM_GIB`: the service picks its configuration (precision, staged, low
    /// VRAM, KV cache) for a card of this size, one of [`TIERS_GIB`].  `None`: the device memory is
    /// unknown (Apple silicon's unified memory); the service picks for itself.
    pub simulate_vram_gib: Option<u32>,
    /// `--gpu-memory-utilization`: vLLM's share of the whole card, scaled from the share the
    /// configuration gives a card of the simulated size, so its start-up check fits what is free.
    pub gpu_memory_utilization: Option<f32>,
}

/// Device memory left to the rest of the machine when sizing the service, GiB.  Safe range 0.5..=3.
pub const LAUNCH_MARGIN_GIB: f32 = 1.0;

/// The card sizes ACE Music configures itself for (`acemusic hardware`'s tiers), GiB.  The plan is
/// always one of them: a configuration the service was laid out for, and the same one from one
/// start to the next, so vLLM's compiled graphs are reused (a new configuration compiles for about
/// three minutes).
pub const TIERS_GIB: [u32; 7] = [4, 6, 8, 10, 12, 16, 24];

impl LaunchPlan {
    /// The card size to plan for: the free memory less [`LAUNCH_MARGIN_GIB`], at most `cap_gib`
    /// (the model's `maxVramGib`), down to the tier below; the smallest tier when less is free.
    /// `None` when the memory is unknown.
    pub fn simulate(free_gib: Option<f32>, cap_gib: Option<f32>) -> Option<u32> {
        let budget = free_gib? - LAUNCH_MARGIN_GIB;
        let budget = cap_gib.map_or(budget, |cap| budget.min(cap));
        Some(
            TIERS_GIB
                .iter()
                .rev()
                .copied()
                .find(|tier| *tier as f32 <= budget)
                .unwrap_or(TIERS_GIB[0]),
        )
    }

    /// The plan: the simulated size, and vLLM's share of the whole card scaled from
    /// `tier_utilization`, the share the service recommends for a card of that size.
    pub fn new(
        simulate: Option<u32>,
        total_gib: Option<f32>,
        tier_utilization: Option<f32>,
    ) -> Self {
        let gpu_memory_utilization = match (simulate, total_gib, tier_utilization) {
            (Some(size), Some(total), Some(share)) if total > 0.0 => {
                Some(((share * size as f32 / total) * 100.0).floor() / 100.0)
            }
            _ => None,
        };
        Self {
            simulate_vram_gib: simulate,
            gpu_memory_utilization,
        }
    }

    /// The environment variables the plan sets.
    pub fn env(&self) -> Vec<(OsString, Option<OsString>)> {
        self.simulate_vram_gib
            .map(|gib| {
                vec![(
                    "ACEMUSIC_SIMULATE_VRAM_GIB".into(),
                    Some(gib.to_string().into()),
                )]
            })
            .unwrap_or_default()
    }

    /// The `serve` arguments the plan adds.
    pub fn args(&self) -> Vec<OsString> {
        self.gpu_memory_utilization
            .map(|share| {
                vec![
                    "--gpu-memory-utilization".into(),
                    format!("{share:.2}").into(),
                ]
            })
            .unwrap_or_default()
    }
}

/// The share of the card vLLM is given for a card of the simulated size: the
/// `recommended.gpu_memory_utilization` of `acemusic hardware --json`.
pub fn tier_utilization(hardware: &Value) -> Option<f32> {
    hardware
        .pointer("/recommended/gpu_memory_utilization")
        .and_then(Value::as_f64)
        .map(|share| share as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::MusicSampling;

    #[test]
    fn everything_lives_under_the_models_root() {
        let root = Path::new("/m");
        let state = root.join("acemusic");
        let layout = Layout::new(root);
        assert_eq!(layout.runtime(), state.join("runtime"));
        assert_eq!(layout.config(), state.join("config"));
        assert_eq!(layout.data(), state.join("data"));
        assert_eq!(layout.songs(), state.join("songs"));
        assert_eq!(
            layout.weights("ace-music-v1-flash"),
            root.join("ace-music-v1-flash")
        );
        let env = layout.env();
        let value = |key: &str| env.iter().find(|(k, _)| k == key).unwrap().1.clone();
        assert_eq!(
            value("ACEMUSIC_RUNTIME_DIR"),
            Some(state.join("runtime").into_os_string())
        );
        assert_eq!(value("VIRTUAL_ENV"), None);
        assert_eq!(value("CONDA_PREFIX"), None);
    }

    #[test]
    fn a_description_alone_asks_one_song_with_the_services_defaults() {
        let body = session_body(&MusicParams {
            caption: "warm jazz piano".into(),
            ext: "mp3".into(),
            ..Default::default()
        });
        assert_eq!(
            body,
            json!({ "caption": "warm jazz piano", "lyrics": "", "batch": 1 })
        );
    }

    #[test]
    fn every_option_set_reaches_the_service_in_its_spelling() {
        let body = session_body(&MusicParams {
            caption: "synth pop".into(),
            lyrics: "[Verse]\nneon".into(),
            duration: Some(150.0),
            seed: Some(42),
            abc: true,
            score: Some("X:1\nK:C\nC|".into()),
            bpm: Some(118),
            keyscale: Some("A major".into()),
            timesignature: Some(3),
            sampling: Some(MusicSampling {
                plan: None,
                abc: Some(StageSampling::default()),
                music: Some(StageSampling {
                    temperature: Some(0.9),
                    top_k: Some(80),
                    top_p: Some(0.95),
                    penalty: Some(1.1),
                    window: Some(40),
                }),
            }),
            sampler: Some("euler16".into()),
            steps: Some(20),
            cfg_scale: Some(1.5),
            looped: false,
            ext: "flac".into(),
            options: Default::default(),
        });
        assert_eq!(
            body,
            json!({
                "caption": "synth pop", "lyrics": "[Verse]\nneon", "duration": 150.0, "seed": 42,
                "abc": true, "score": "X:1\nK:C\nC|", "bpm": 118, "keyscale": "A major",
                "timesignature": 3, "sampler": "euler16", "steps": 20, "cfg_scale": 1.5,
                "sampling": { "music": {
                    "temperature": 0.9, "top_k": 80, "top_p": 0.95, "penalty": 1.1,
                    "window": 40
                } },
                "batch": 1
            })
        );
    }

    #[test]
    fn the_options_reach_the_service_untouched_over_the_typed_fields() {
        let options = [
            ("redo", json!(32)),
            ("sampler", json!("euler50")),
            ("abc", json!(false)),
            ("sampling", json!({ "plan": { "top_k": 40 } })),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let body = session_body(&MusicParams {
            caption: "lofi".into(),
            sampler: Some("ab3".into()),
            sampling: Some(MusicSampling {
                music: Some(StageSampling {
                    top_k: Some(80),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            options,
            ..Default::default()
        });
        assert_eq!(
            body,
            json!({
                "caption": "lofi", "lyrics": "", "redo": 32, "sampler": "euler50",
                "abc": false, "sampling": { "plan": { "top_k": 40 } }, "batch": 1
            })
        );
    }

    fn page(status: &str, events: Value) -> Value {
        json!({ "status": status, "events": events })
    }

    #[test]
    fn the_events_add_up_to_the_songs_seed_plan_score_and_length() {
        let mut progress = Progress::default();
        progress.absorb(&page(
            "running",
            json!([
                { "seq": 1, "event": "status", "status": "running", "seed": 7 },
                { "seq": 4, "event": "metadata_preview", "metadata": { "bpm": 70 } },
                { "seq": 19, "event": "metadata", "metadata": {
                    "bpm": 79, "keyscale": "B minor", "timesignature": "4", "duration": 30,
                    "language": "unknown", "caption": "a chillhop instrumental", "extra": 1
                } },
                { "seq": 30, "event": "abc", "text": "X:1\nK:Bm\n" },
                { "seq": 31, "event": "lm_progress", "stage": "music", "tokens": 120 },
                { "seq": 32, "event": "something new" }
            ]),
        ));
        assert!(!progress.finished());
        assert_eq!(progress.last_seq, 32);
        assert_eq!(progress.stage, Some(("music".into(), 120)));
        progress.absorb(&page(
            "complete",
            json!([
                { "seq": 40, "event": "abc_final", "text": "X:1\nK:Bm\nB|" },
                { "seq": 41, "event": "status", "status": "complete", "samples": 1_440_000 }
            ]),
        ));
        assert!(progress.finished());
        assert_eq!(progress.seconds(), Some(30.0));
        assert_eq!(
            progress.meta(),
            json!({
                "seed": 7,
                "seconds": 30.0,
                "plan": {
                    "bpm": 79, "keyscale": "B minor", "timesignature": "4", "duration": 30,
                    "language": "unknown", "caption": "a chillhop instrumental"
                },
                "score": "X:1\nK:Bm\nB|"
            })
        );
    }

    #[test]
    fn a_failed_song_keeps_its_last_error() {
        let mut progress = Progress::default();
        progress.absorb(&page(
            "failed",
            json!([{ "seq": 3, "event": "error", "message": "CUDA out of memory" }]),
        ));
        assert!(progress.finished());
        assert_eq!(progress.error.as_deref(), Some("CUDA out of memory"));
        assert_eq!(
            progress.meta(),
            json!({ "seed": null, "seconds": null, "plan": null, "score": null })
        );
    }

    #[test]
    fn the_service_is_sized_to_a_tier_of_the_free_memory_less_a_margin() {
        // 14.3 of 24 GiB free: 13.3 to give, a 12 GiB card.
        assert_eq!(LaunchPlan::simulate(Some(14.3), None), Some(12));
        assert_eq!(LaunchPlan::simulate(Some(13.0), None), Some(12));
        assert_eq!(LaunchPlan::simulate(Some(12.9), None), Some(10));
        // A free card: the largest tier that fits, or the model's cap.
        assert_eq!(LaunchPlan::simulate(Some(23.5), None), Some(16));
        assert_eq!(LaunchPlan::simulate(Some(25.5), None), Some(24));
        assert_eq!(LaunchPlan::simulate(Some(23.5), Some(12.0)), Some(12));
        assert_eq!(LaunchPlan::simulate(Some(8.0), Some(12.0)), Some(6));
        // Unknown memory (Apple silicon's unified memory) picks for itself.
        assert_eq!(LaunchPlan::simulate(None, Some(12.0)), None);
        // Less than the smallest tier: the smallest, which admission keeps from running.
        assert_eq!(LaunchPlan::simulate(Some(0.5), None), Some(4));
    }

    #[test]
    fn vllms_share_is_scaled_from_the_simulated_card_to_the_whole_one() {
        let plan = LaunchPlan::new(Some(12), Some(24.0), Some(0.4));
        assert_eq!(plan.gpu_memory_utilization, Some(0.2));
        assert_eq!(
            plan.env(),
            vec![(
                OsString::from("ACEMUSIC_SIMULATE_VRAM_GIB"),
                Some(OsString::from("12"))
            )]
        );
        assert_eq!(
            plan.args(),
            vec![
                OsString::from("--gpu-memory-utilization"),
                OsString::from("0.20")
            ]
        );
        let whole = LaunchPlan::new(None, Some(24.0), Some(0.6));
        assert_eq!(whole, LaunchPlan::default());
        assert!(whole.env().is_empty() && whole.args().is_empty());
        let unknown_share = LaunchPlan::new(Some(12), Some(24.0), None);
        assert_eq!(unknown_share.gpu_memory_utilization, None);
        assert_eq!(unknown_share.simulate_vram_gib, Some(12));
    }

    #[test]
    fn the_tiers_share_is_read_from_the_hardware_report() {
        let report = json!({ "recommended": { "tier": "12 GB", "gpu_memory_utilization": 0.4 } });
        assert!((tier_utilization(&report).unwrap() - 0.4).abs() < 1e-6);
        assert_eq!(tier_utilization(&json!({})), None);
    }
}
