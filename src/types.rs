//! Shared wire-format mirrors of the studio API.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// Task kinds — every job claimed by the worker is one of these.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Image,
    Llm,
    AudioStt,
    AudioTts,
    Video,
    /// A 3D model made from a picture: a GLB (see `docs/engines/torch.md`).
    Mesh,
    /// A structured drawing made from a picture: an SVG (see `docs/engines/torch.md`).
    Svg,
    /// Detection and classification on a picture (see `docs/engines/vision.md`).  Local only:
    /// served by the local API, never offered by the studio.
    Vision,
    /// Training a wake word model from a phrase (see `docs/engines/wake-word.md`).  Local only.
    WakeWord,
    /// Converting a published classifier to ONNX and scoring it on a gate set (see
    /// `docs/engines/convert.md`).
    ModelConvert,
    /// A sound effect made from words: a WAV (see `docs/engines/sa3.md`).  Offered by the studio
    /// only to a worker whose operator switched a sound model on.
    Sound,
    /// A song made from a description and lyrics (see `docs/engines/acemusic.md`).  Offered by the
    /// studio only to a worker whose operator switched a music model on.
    Music,
    /// Hearing takes of a sound or a song and saying how well each fits its brief (see
    /// `docs/engines/judges.md`).
    AudioJudge,
    /// A test run lent to a Spinner (see `docs/runtime/lend-to-spinner.md`).  Never offered by the
    /// studio, and no engine of this worker runs it.
    Tests,
}

impl TaskKind {
    pub const ALL: [TaskKind; 14] = [
        TaskKind::Image,
        TaskKind::Llm,
        TaskKind::AudioStt,
        TaskKind::AudioTts,
        TaskKind::Video,
        TaskKind::Mesh,
        TaskKind::Svg,
        TaskKind::Vision,
        TaskKind::WakeWord,
        TaskKind::ModelConvert,
        TaskKind::Sound,
        TaskKind::Music,
        TaskKind::AudioJudge,
        TaskKind::Tests,
    ];

    /// The kinds the studio offers as jobs: every kind but the local-only ones.
    pub const STUDIO: [TaskKind; 11] = [
        TaskKind::Image,
        TaskKind::Llm,
        TaskKind::AudioStt,
        TaskKind::AudioTts,
        TaskKind::Video,
        TaskKind::Mesh,
        TaskKind::Svg,
        TaskKind::ModelConvert,
        TaskKind::Sound,
        TaskKind::Music,
        TaskKind::AudioJudge,
    ];

    /// Whether the kind is offered only once the operator has switched one of its models on (in
    /// the local catalogue): switching a model on is where its licence is accepted.
    pub fn needs_operator_switch(&self) -> bool {
        matches!(self, TaskKind::Sound | TaskKind::Music)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            TaskKind::Image => "image",
            TaskKind::Llm => "llm",
            TaskKind::AudioStt => "audio_stt",
            TaskKind::AudioTts => "audio_tts",
            TaskKind::Video => "video",
            TaskKind::Mesh => "mesh",
            TaskKind::Svg => "svg",
            TaskKind::Vision => "vision",
            TaskKind::WakeWord => "wake_word",
            TaskKind::ModelConvert => "model_convert",
            TaskKind::Sound => "sound",
            TaskKind::Music => "music",
            TaskKind::AudioJudge => "audio_judge",
            TaskKind::Tests => "tests",
        }
    }
}

impl std::fmt::Display for TaskKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ---------------------------------------------------------------------------
// Per-kind task parameters
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageParams {
    pub prompt: String,
    /// Negative prompt — what the model should steer AWAY from.
    /// Optional: when `None`, `sd-cli` is invoked without
    /// `--negative-prompt`.  Wire-format key: `negativePrompt`.
    #[serde(default)]
    pub negative_prompt: Option<String>,
    /// Address of a base image for image-to-image generation
    /// (`docs/runtime/job-inputs.md`).  When set, the worker writes the
    /// picture to a local tempfile and invokes `sd-cli --init-img <path>`.  Required for any
    /// task profile that declares the `initImage` capability.
    #[serde(default)]
    pub init_image_url: Option<String>,
    /// Address of a black/white inpaint mask (white = the region the
    /// model may repaint). When set alongside `init_image_url`, the
    /// worker writes it out and invokes `sd-cli --mask <path>` so only
    /// the masked region changes. Wire-format key: `maskUrl`.
    #[serde(default)]
    pub mask_url: Option<String>,
    /// Address of a reference image for instruction-edit models
    /// (e.g. Qwen-Image-Edit / Flux Kontext).  When set, the worker
    /// writes it out and invokes `sd-cli -r <path>` (reference mode)
    /// instead of the `--init-img`/`--strength`/`--mask` img2img path:
    /// the model regenerates the whole image from the reference per the
    /// instruction prompt; per-region clipping happens in the studio
    /// composite. Wire-format key: `refImageUrl`.
    #[serde(default)]
    pub ref_image_url: Option<String>,
    /// Denoise / noise-strength for i2i (0.0 = keep init image
    /// unchanged, 1.0 = full re-noise).  Maps to `sd-cli --strength`.
    #[serde(default)]
    pub denoise: Option<f32>,
    /// Classifier-free guidance scale.  Per-job override; falls back
    /// to `ModelSource.cliDefaults.cfgScale` when `None`.
    #[serde(default)]
    pub cfg_scale: Option<f32>,
    /// Sampler choice (`euler`, `euler_a`, `dpm++2m`, ...).  Per-job
    /// override; falls back to `ModelSource.cliDefaults.samplingMethod`.
    #[serde(default)]
    pub sampling_method: Option<String>,
    #[serde(default = "default_image_dim")]
    pub width: u32,
    #[serde(default = "default_image_dim")]
    pub height: u32,
    #[serde(default = "default_steps")]
    pub steps: u32,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default = "default_image_ext")]
    pub ext: String,
    /// Model options passed to `sd-cli` as flags (`engine::options`); a key overrides the typed
    /// field of the same meaning (`steps`, `cfg_scale`, `sampling_method`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub options: crate::engine::options::ModelOptions,
}

fn default_image_dim() -> u32 {
    512
}
fn default_steps() -> u32 {
    20
}
fn default_image_ext() -> String {
    "webp".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmParams {
    pub messages: Vec<ChatMessage>,
    /// System prompt prepended to the conversation.  Engines that
    /// don't accept a separate system role inline it as the first
    /// chat turn.
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    #[serde(default)]
    pub top_p: Option<f32>,
    #[serde(default)]
    pub stop: Option<Vec<String>>,
    /// Strict-JSON output schema.  Engine-specific; passed through
    /// verbatim to the backend (e.g. llama.cpp's `--grammar` JSON).
    #[serde(default)]
    pub json_schema: Option<serde_json::Value>,
    /// Reasoning effort hint.  Currently honoured by Gemini-style
    /// backends only; ignored elsewhere.
    #[serde(default)]
    pub reasoning: Option<String>,
    /// Extra chat-template variables for this request (e.g.
    /// `{"enable_thinking": false}`); overrides the model's own defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_template_kwargs: Option<serde_json::Map<String, serde_json::Value>>,
    /// Pictures the model reads with the last user message, in order: absolute URLs (the
    /// studio's job inputs) or `data:image/...;base64,` URLs.  Only a model with a vision
    /// projector reads them; any other model refuses the task (see `crate::vision`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

fn default_max_tokens() -> u32 {
    512
}
fn default_temperature() -> f32 {
    0.7
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSttParams {
    /// Address of the audio (`docs/runtime/job-inputs.md`).
    pub input_url: String,
    #[serde(default)]
    pub language: Option<String>,
    /// Translate the audio to English (whisper `--translate`).
    #[serde(default)]
    pub translate: Option<bool>,
    /// Initial prompt to bias the transcription.
    #[serde(default)]
    pub prompt: Option<String>,
    /// Voice-activity detection.
    #[serde(default)]
    pub vad: Option<bool>,
    /// Timestamp granularity: `"segment"` or `"word"`.
    #[serde(default)]
    pub timestamps: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioTtsParams {
    pub text: String,
    #[serde(default = "default_voice")]
    pub voice: String,
    /// Playback speed multiplier (1.0 = natural pace).
    #[serde(default)]
    pub speed: Option<f32>,
    /// Spoken-language hint (e.g. `"en"`, `"nl"`).
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default = "default_audio_ext")]
    pub ext: String,
}

fn default_voice() -> String {
    "default".into()
}
fn default_audio_ext() -> String {
    "wav".into()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoParams {
    pub prompt: String,
    #[serde(default)]
    pub negative_prompt: Option<String>,
    /// Address of a base frame for image-to-video models.
    #[serde(default)]
    pub init_image_url: Option<String>,
    #[serde(default = "default_video_seconds")]
    pub seconds: f32,
    /// Frame rate; defaults to backend-specific value when `None`.
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default = "default_image_dim")]
    pub width: u32,
    #[serde(default = "default_image_dim")]
    pub height: u32,
    #[serde(default = "default_video_ext")]
    pub ext: String,
}

fn default_video_seconds() -> f32 {
    2.0
}
fn default_video_ext() -> String {
    "mp4".into()
}

/// A picture in, a 3D model out (`docs/engines/torch.md`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshParams {
    /// The picture: the studio's job-input URL, or a `data:image/...;base64,` URL from the local
    /// API.  Wire-format key: `imageUrl`.
    pub image_url: String,
    /// Seed for every sampling stage; the pipeline picks one when absent.
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default = "default_mesh_ext")]
    pub ext: String,
    /// Model options of a chained pipeline (`engine::options`, `docs/engines/torch.md`): its
    /// stages' settings, and whether the refine stage runs.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub options: crate::engine::options::ModelOptions,
}

fn default_mesh_ext() -> String {
    "glb".into()
}

/// A picture in, a structured drawing out (`docs/engines/torch.md`, "The svg kind").
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SvgParams {
    /// The picture: the studio's job-input URL, or a `data:image/...;base64,` URL.  Wire-format
    /// key: `imageUrl`.
    pub image_url: String,
    /// Sampling temperature; greedy (0) when absent.
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default = "default_svg_ext")]
    pub ext: String,
}

fn default_svg_ext() -> String {
    "svg".into()
}

/// Words in, a sound effect out (`docs/engines/sa3.md`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundParams {
    /// What the sound is, in words.
    pub prompt: String,
    /// Its length; [`DEFAULT_SOUND_SECONDS`] when absent.
    #[serde(default = "default_sound_seconds")]
    pub seconds: f32,
    /// Makes the sound repeatable; the engine picks one when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// Whether the end runs into the start.  Wire-format key: `loop`.
    #[serde(default, rename = "loop")]
    pub looped: bool,
    #[serde(default = "default_audio_ext")]
    pub ext: String,
    /// A sound to vary instead of starting from noise: a WAV.  The worker fetches it, so an engine
    /// only ever reads it inline.  Wire-format key: `initAudioUrl`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub init_audio_url: Option<String>,
    /// How far from `init_audio_url`: above 0 (nearly the same) to 1 (nothing of it is left);
    /// [`DEFAULT_SOUND_DENOISE`] when absent.  Only with `init_audio_url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denoise: Option<f32>,
}

/// The length of a sound whose task names none.
pub const DEFAULT_SOUND_SECONDS: f32 = 5.0;

/// How far a varied sound goes from its start when the task does not say: halfway.
pub const DEFAULT_SOUND_DENOISE: f32 = 0.5;

fn default_sound_seconds() -> f32 {
    DEFAULT_SOUND_SECONDS
}

/// A description and lyrics in, a song out (`docs/engines/acemusic.md`).  Every field but the
/// caption has a default; the engine passes what is set and lets the model choose the rest.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicParams {
    /// How the song should sound: style, instruments, mood, voice.
    pub caption: String,
    /// Lyrics with section tags such as `[Verse]`; empty for an instrumental.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lyrics: String,
    /// Its length in seconds; the model decides from the lyrics when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Makes a song repeatable with the same weights; the engine reports the one drawn when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// Write a score (ABC notation) before the music.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub abc: bool,
    /// An ABC score to follow instead of writing one: a cover of the song it came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<String>,
    /// Beats per minute, replacing the plan's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm: Option<u32>,
    /// The key, spelled like `B♭ major` or `F# minor`, replacing the plan's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyscale: Option<String>,
    /// Beats per bar, replacing the plan's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timesignature: Option<u32>,
    /// Language-model sampling per stage; the evaluated defaults when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling: Option<MusicSampling>,
    /// The DiT solver: `ab3` or `euler16`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampler: Option<String>,
    /// DiT steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<u32>,
    /// DiT guidance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg_scale: Option<f64>,
    /// `mp3` (the default), `flac` or `wav`.
    /// Whether the end runs into the start (`docs/engines/acemusic.md`, Loop).  Wire-format key:
    /// `loop`.
    #[serde(default, rename = "loop", skip_serializing_if = "std::ops::Not::not")]
    pub looped: bool,
    #[serde(default = "default_music_ext")]
    pub ext: String,
    /// Model options merged untouched into the service's request (`engine::options`); a key
    /// overrides the typed field of the same name.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub options: crate::engine::options::ModelOptions,
}

fn default_music_ext() -> String {
    "mp3".into()
}

/// Language-model sampling for each stage of a song: its plan, its score and its music.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicSampling {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<StageSampling>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abc: Option<StageSampling>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music: Option<StageSampling>,
}

/// One stage's sampling; a field left out keeps the stage's default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageSampling {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub penalty: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u32>,
}

/// A published classifier converted to ONNX and scored on a gate set (`docs/engines/convert.md`;
/// the studio's `docs/specs/015-studio/model-conversion.md`).  Every string is checked by the
/// `convert` engine, so an unknown value fails the job rather than the offer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelConvertParams {
    /// `hf:<repo>@<revision>`, the revision a full commit sha.
    pub source: String,
    /// The model file in the source, e.g. `quickdraw_model_int8.tflite`.
    pub file: String,
    /// The labels file in the source, one class per line in output order.
    #[serde(default = "default_convert_labels")]
    pub labels: String,
    /// `tf2onnx`.
    pub converter: String,
    #[serde(default = "default_convert_opset")]
    pub opset: u32,
    pub gate_set: GateSetParams,
    /// How a raw drawing becomes the model's input: `quickdraw-issue-19`.
    pub recipe: String,
    /// `inkOnDark` and/or `darkOnLight`.
    #[serde(default = "default_convert_polarities")]
    pub polarities: Vec<String>,
    /// Gate drawings returned with their raster, across distinct labels.
    #[serde(default = "default_convert_references")]
    pub reference_count: u32,
}

/// The held-out drawings a conversion is scored on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateSetParams {
    /// `quickdraw-raw`.
    pub dataset: String,
    pub drawings_per_word: u32,
    pub seed: u64,
}

fn default_convert_labels() -> String {
    "labels.txt".into()
}
fn default_convert_opset() -> u32 {
    13
}
fn default_convert_polarities() -> Vec<String> {
    vec!["inkOnDark".into(), "darkOnLight".into()]
}
fn default_convert_references() -> u32 {
    20
}

/// What a hearing hears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgeSubject {
    Sound,
    Music,
}

impl JudgeSubject {
    pub fn as_str(self) -> &'static str {
        match self {
            JudgeSubject::Sound => "sound",
            JudgeSubject::Music => "music",
        }
    }

    /// Its takes, in the plural.
    pub fn plural(self) -> &'static str {
        match self {
            JudgeSubject::Sound => "sounds",
            JudgeSubject::Music => "songs",
        }
    }
}

/// The answer a question wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgeAnswer {
    Yes,
    No,
}

impl JudgeAnswer {
    /// How likely this answer is when "yes" has the probability `yes`.
    pub fn probability(self, yes: f64) -> f64 {
        match self {
            JudgeAnswer::Yes => yes,
            JudgeAnswer::No => 1.0 - yes,
        }
    }
}

/// One thing to listen for, answered by yes or no.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JudgeQuestion {
    pub id: String,
    pub ask: String,
    pub wants: JudgeAnswer,
}

/// One take a judge hears.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JudgeTake {
    pub id: String,
    /// Address of the take (`docs/runtime/job-inputs.md`): WAV, FLAC, MP3 or OGG.
    pub url: String,
    /// Why this worker could not bring the take in: it fails alone.  Never on the wire.
    #[serde(skip)]
    pub unread: Option<String>,
}

/// A hearing: takes of a sound or a song, what they are for, and what to listen for
/// (`docs/engines/judges.md`; limits: `crate::audio_judge::check`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioJudgeParams {
    pub subject: JudgeSubject,
    /// What the takes are for, in words.
    pub brief: String,
    pub questions: Vec<JudgeQuestion>,
    /// Sentences that describe the wanted sound, for the likeness of sound and words.
    #[serde(default)]
    pub captions: Vec<String>,
    pub takes: Vec<JudgeTake>,
    /// For how many of the best takes the judge writes notes.
    #[serde(default)]
    pub notes: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Task {
    Image(ImageParams),
    Llm(LlmParams),
    AudioStt(AudioSttParams),
    AudioTts(AudioTtsParams),
    Video(VideoParams),
    Mesh(MeshParams),
    Svg(SvgParams),
    ModelConvert(ModelConvertParams),
    Sound(SoundParams),
    Music(MusicParams),
    AudioJudge(AudioJudgeParams),
}

impl Task {
    pub fn kind(&self) -> TaskKind {
        match self {
            Task::Image(_) => TaskKind::Image,
            Task::Llm(_) => TaskKind::Llm,
            Task::AudioStt(_) => TaskKind::AudioStt,
            Task::AudioTts(_) => TaskKind::AudioTts,
            Task::Video(_) => TaskKind::Video,
            Task::Mesh(_) => TaskKind::Mesh,
            Task::Svg(_) => TaskKind::Svg,
            Task::ModelConvert(_) => TaskKind::ModelConvert,
            Task::Sound(_) => TaskKind::Sound,
            Task::Music(_) => TaskKind::Music,
            Task::AudioJudge(_) => TaskKind::AudioJudge,
        }
    }
}

// ---------------------------------------------------------------------------
// Per-kind task results
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum TaskResult {
    /// Binary image (webp/png/...) with the chosen extension.
    Image { bytes: Vec<u8>, ext: String },
    /// JSON response from an LLM call (free-form to mirror common APIs).
    Llm { json: serde_json::Value },
    /// JSON transcript.
    AudioStt { json: serde_json::Value },
    /// Binary audio (wav/mp3/...) with the chosen extension.
    AudioTts { bytes: Vec<u8>, ext: String },
    /// Binary video (mp4/webm/...) with the chosen extension.
    Video { bytes: Vec<u8>, ext: String },
    /// Binary 3D model (glb).
    Mesh { bytes: Vec<u8>, ext: String },
    /// A structured drawing (svg), checked passive by `crate::svg::check`.
    Svg { bytes: Vec<u8>, ext: String },
    /// A converted model (`onnx`) and its conversion report, which the multipart `/complete`
    /// upload carries as `generationMeta`.
    ModelConvert {
        bytes: Vec<u8>,
        ext: String,
        report: serde_json::Value,
    },
    /// A sound effect (wav).
    Sound { bytes: Vec<u8>, ext: String },
    /// A song (mp3, flac or wav) and what the model planned for it (seed, length, tempo, key,
    /// metre, score), which the multipart `/complete` upload carries as `generationMeta`.
    Music {
        bytes: Vec<u8>,
        ext: String,
        meta: serde_json::Value,
    },
    /// What a judge says of the takes it heard: a `crate::audio_judge::Hearing`.
    AudioJudge { json: serde_json::Value },
}

impl TaskResult {
    pub fn kind(&self) -> TaskKind {
        match self {
            TaskResult::Image { .. } => TaskKind::Image,
            TaskResult::Llm { .. } => TaskKind::Llm,
            TaskResult::AudioStt { .. } => TaskKind::AudioStt,
            TaskResult::AudioTts { .. } => TaskKind::AudioTts,
            TaskResult::Video { .. } => TaskKind::Video,
            TaskResult::Mesh { .. } => TaskKind::Mesh,
            TaskResult::Svg { .. } => TaskKind::Svg,
            TaskResult::ModelConvert { .. } => TaskKind::ModelConvert,
            TaskResult::Sound { .. } => TaskKind::Sound,
            TaskResult::Music { .. } => TaskKind::Music,
            TaskResult::AudioJudge { .. } => TaskKind::AudioJudge,
        }
    }
}

// ---------------------------------------------------------------------------
// Worker capabilities + registration
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerCapabilities {
    #[serde(rename = "machineName")]
    pub machine_name: String,
    pub username: String,
    #[serde(rename = "agentVersion")]
    pub agent_version: String,
    pub engine: String,
    #[serde(rename = "vramTotalGb")]
    pub vram_total_gb: f32,
    #[serde(rename = "vramThresholdGb")]
    pub vram_threshold_gb: f32,
    #[serde(rename = "autoEnabled")]
    pub auto_enabled: bool,
    #[serde(rename = "autoStart")]
    pub auto_start: bool,
    /// The operator's settings, shown per worker in the studio.
    #[serde(rename = "autoUpdate", default)]
    pub auto_update: bool,
    #[serde(rename = "startMinimised", default)]
    pub start_minimised: bool,
    /// Experimental: take studio work only while the person is away.
    #[serde(rename = "onlyWhenIdle", default)]
    pub only_when_idle: bool,
    /// Other work on this machine holds its GPU, so every offer would be turned away; the studio
    /// offers nothing meanwhile (docs/runtime/gpu-slot.md).
    #[serde(rename = "gpuHeldByOthers", default)]
    pub gpu_held_by_others: bool,
    /// Whether the person is using this computer; absent while unknown.
    #[serde(
        rename = "userPresence",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub user_presence: Option<crate::presence::UserPresence>,
    /// Flat list of models, kept for backward compat with the existing studio
    /// API that doesn't know about kinds yet.  Equivalent to
    /// `supported_models_per_kind[Image]`.
    #[serde(rename = "supportedModels")]
    pub supported_models: Vec<String>,
    /// New: task kinds this worker can serve.
    #[serde(rename = "taskKinds", default)]
    pub task_kinds: Vec<TaskKind>,
    /// New: per-kind supported model ids.
    #[serde(rename = "supportedModelsPerKind", default)]
    pub supported_models_per_kind: BTreeMap<TaskKind, Vec<String>>,
    /// The model-source engines an offer can route to on this worker.  The studio offers a job
    /// only to a worker that names its `modelSource.engine` here.
    #[serde(rename = "modelEngines", default)]
    pub model_engines: Vec<ModelEngine>,
    /// This computer, the same across reinstalls (`crate::machine_id`); absent when unknown.
    #[serde(rename = "machineId", default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    /// The optional inputs of each kind this worker reads, by their wire names.  An older worker
    /// ignores such an input without a word, so the studio offers a job that has one only to a
    /// worker that names it here.
    #[serde(
        rename = "taskInputs",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub task_inputs: BTreeMap<TaskKind, Vec<String>>,
}

/// The optional inputs named in `taskInputs`, for the kinds a worker serves.
pub fn task_inputs(kinds: &[TaskKind]) -> BTreeMap<TaskKind, Vec<String>> {
    kinds
        .iter()
        .filter(|kind| **kind == TaskKind::Sound)
        .map(|kind| (*kind, vec!["initAudioUrl".to_string()]))
        .collect()
}

// ---------------------------------------------------------------------------
// Auto-register wire format — the only registration path.
//
// Worker POSTs `/workers/register-request` with hostname / username /
// VRAM / supported models, gets a `requestId` back, and polls
// `/workers/register-requests/:id` until the operator approves or
// rejects from the studio dashboard.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct AutoRegisterRequest {
    /// Per-install UUID stable across worker restarts on the same
    /// machine.  The studio uses it to dedup re-submissions.
    #[serde(rename = "installId")]
    pub install_id: String,
    /// SHA-256 hex of the worker-side `registration_secret`.  The
    /// worker keeps the secret locally and presents it as a Bearer
    /// token when polling for status; only the hash leaves the box.
    #[serde(rename = "registrationSecretHash")]
    pub registration_secret_hash: String,
    /// Full capability snapshot — hostname, username, engine, VRAM,
    /// supported models so the operator can decide.
    pub capabilities: WorkerCapabilities,
    /// `studio-worker/<version>` so the operator sees stale clients.
    #[serde(rename = "userAgent")]
    pub user_agent: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AutoRegisterRequestResponse {
    #[serde(rename = "requestId")]
    pub request_id: String,
    /// Always `"pending"` on first response.  Idempotent dedup may
    /// return the existing requestId for the same
    /// `(installId, sourceIp)` tuple — status is still "pending".
    pub status: String,
}

/// Tagged union returned by `GET /workers/register-requests/:id`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "status")]
pub enum RegisterStatus {
    Pending,
    Approved {
        #[serde(rename = "workerId")]
        worker_id: String,
        #[serde(rename = "authToken")]
        auth_token: String,
    },
    Rejected {
        #[serde(default)]
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct HeartbeatRequest {
    pub capabilities: WorkerCapabilities,
    #[serde(rename = "currentJobId", skip_serializing_if = "Option::is_none")]
    pub current_job_id: Option<String>,
}

// ---------------------------------------------------------------------------
// ModelSource — download spec the studio attaches to every offer so
// the worker can fetch + run any model without per-model knowledge.
// Mirrors `WorkerModelSource` on the TS side.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModelFileRole {
    DiffusionModel,
    TextEncoder,
    /// Vision tower / mmproj for a multimodal text encoder (e.g.
    /// Qwen2.5-VL ViT). Maps to `sd-cli --llm_vision`; required by
    /// instruction-edit models that condition on the reference image.
    TextEncoderVision,
    /// FLUX.1's CLIP-L text encoder.  Maps to `sd-cli --clip_l`.
    TextEncoderClipL,
    /// FLUX.1's T5-XXL text encoder.  Maps to `sd-cli --t5xxl`.
    TextEncoderT5xxl,
    Vae,
    Lora,
    Model,
    /// The class names of a vision model, by output index (see `engine::vision::labels`).
    Labels,
    /// A text tokenizer's vocabulary.  Maps to `sa3-generate --tok`.
    Tokenizer,
    /// A sound model's conditioner (prompt padding, seconds).  Maps to `sa3-generate --cond`.
    Conditioner,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModelEngine {
    SdCpp,
    LlamaCpp,
    /// ONNX Runtime image engine (pykeio/ort).  Serves the LaMa
    /// object-removal model used by Find-the-Differences removals.
    Onnx,
    /// Streaming speech-to-text (parakeet-rs).  Local-only: served by a
    /// loaded model over the LAN streaming listener, never by a job.
    Parakeet,
    /// Detection and classification on ONNX Runtime (`engine::vision`).  Local only.
    OnnxVision,
    /// PyTorch models in a child process per job (`engine::torch`): image to 3D.
    Torch,
    /// Model conversion to ONNX in a child process per job (`engine::convert`), on the CPU.
    Convert,
    /// sa3.cpp's `sa3-generate` per job (`engine::sa3`): sound effects from words.
    Sa3Cpp,
    /// ACE Music's `acemusic` service, kept warm between jobs (`engine::acemusic`): songs.
    AceMusic,
    Synthetic,
}

impl ModelEngine {
    pub const ALL: [ModelEngine; 10] = [
        ModelEngine::SdCpp,
        ModelEngine::LlamaCpp,
        ModelEngine::Onnx,
        ModelEngine::Parakeet,
        ModelEngine::OnnxVision,
        ModelEngine::Torch,
        ModelEngine::Convert,
        ModelEngine::Sa3Cpp,
        ModelEngine::AceMusic,
        ModelEngine::Synthetic,
    ];

    /// The backend (its `Engine::name`) an offer naming this engine routes to, strictly: there is
    /// no fallback to another backend.
    pub fn backend(&self) -> &'static str {
        match self {
            ModelEngine::SdCpp => "sdcpp",
            ModelEngine::LlamaCpp => "llama",
            ModelEngine::Onnx => "onnx",
            ModelEngine::Parakeet => "parakeet",
            ModelEngine::OnnxVision => "onnx-vision",
            ModelEngine::Torch => "torch",
            ModelEngine::Convert => "convert",
            ModelEngine::Sa3Cpp => "sa3",
            ModelEngine::AceMusic => "acemusic",
            ModelEngine::Synthetic => "synthetic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFile {
    pub role: ModelFileRole,
    pub url: String,
    pub filename: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approx_bytes: Option<u64>,
    /// Hex sha256 of the file's bytes.  When present the worker
    /// verifies the downloaded body against it before committing the
    /// file to the cache; absent (legacy registry rows) means
    /// Content-Length is the only integrity check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCliDefaults {
    pub cfg_scale: f32,
    pub steps: u32,
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling_method: Option<String>,
    /// `--flow-shift` for Flow models (SD3.x / WAN / Qwen-Image). Model-level constant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_shift: Option<f32>,
    /// Qwen-Image zero-cond-t, mandatory for Qwen-Image edit quality. Emitted as
    /// `--model-args qwen_image_zero_cond_t=true` (sd.cpp master-9xx dropped the dedicated flag).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zero_cond_t: Option<bool>,
    /// `--offload-to-cpu` — keep weights in RAM, stream to VRAM, so a large model fits a small card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offload_to_cpu: Option<bool>,
    /// LLM context window in tokens (the KV-cache size).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_size: Option<u32>,
    /// LLM chat-template variables every request gets unless it overrides
    /// them (e.g. `{"enable_thinking": false}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_template_kwargs: Option<serde_json::Map<String, serde_json::Value>>,
    /// `--mmap` — memory-map the weights, so offloaded models stream without a RAM copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmap: Option<bool>,
    /// `--max-vram <GiB>` — device budget for managed weights and buffers, so a large model shares
    /// the card with other tenants (pairs with `offload_to_cpu`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_vram_gib: Option<f32>,
    /// Seconds an image model stays loaded in a warm `sd-server` after a job
    /// (docs/runtime/model-source.md#keep-warm); absent or 0 runs `sd-cli` per job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_warm_seconds: Option<u32>,
    /// Blend weight for the model's LoRA files, appended to each
    /// `<lora:name:weight>` prompt tag; defaults to 1.0 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lora_weight: Option<f32>,
    /// What a vision model does and how its input and output are shaped; its input size is
    /// `width` x `height`.  Required for a vision model, absent for every other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<VisionDefaults>,
    /// The torch engine's pipeline (`pixal3d`, `trellis2`, `hunyuan3d`).  Required for a torch model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<String>,
    /// Pipeline resolution (Pixal3D and TRELLIS.2: the cascade's 512, 1024 or 1536).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<u32>,
    /// Keep a pipeline's stages on the CPU until each runs (lower peak device memory, slower).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_vram: Option<bool>,
    /// The longest sound a sound model makes, in seconds; no limit of its own when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_seconds: Option<f32>,
    /// Triangles in a mesh model's GLB; `engine::torch::WEB_GLB_TRIANGLES` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimation_target: Option<u32>,
    /// Texture pixels (each side) in a mesh model's GLB; `engine::torch::WEB_GLB_TEXTURE_PX` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_size: Option<u32>,
}

/// What a vision model computes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisionTask {
    /// Boxes with a class and a confidence (YOLO-style output).
    Detect,
    /// One confidence per class for the whole picture.
    Classify,
    /// One quality score for the whole picture (no-reference image quality assessment).
    Assess,
}

impl VisionTask {
    pub fn as_str(self) -> &'static str {
        match self {
            VisionTask::Detect => "detect",
            VisionTask::Classify => "classify",
            VisionTask::Assess => "assess",
        }
    }
}

/// The per-model knobs of a vision model (`cliDefaults.vision`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisionDefaults {
    pub task: VisionTask,
    /// Class names by output index.  Empty: they come from the model's `labels` file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// Detector classes that are animals, for `animalPresent`.  Absent: every class is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animal_labels: Option<Vec<String>>,
    /// Per-channel RGB mean subtracted after scaling to 0..1 (classifiers).  Absent: 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean: Option<[f32; 3]>,
    /// Per-channel RGB standard deviation divided by after the mean.  Absent: 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub std: Option<[f32; 3]>,
    /// The classifier's output is already probabilities; absent or false: logits, softmaxed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probabilities: Option<bool>,
    /// Lowest confidence answered unless the request says otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_confidence: Option<f32>,
    /// Overlap above which a detector's weaker box of the same class is dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iou: Option<f32>,
    /// Classes a classifier answers unless the request says otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<usize>,
    /// The network takes `1 x height x width x 3` (NHWC, Keras-style) instead of
    /// `1 x 3 x height x width`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels_last: Option<bool>,
    /// How much of its surroundings an animal's crop keeps for this classifier, as a fraction of
    /// the box per side, 0..=1.  Absent: 0.1.  SpeciesNet's always-crop model is trained on the
    /// detector's exact boxes: 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop_margin: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSource {
    pub engine: ModelEngine,
    pub files: Vec<ModelFile>,
    pub cli_defaults: ModelCliDefaults,
}

// ---------------------------------------------------------------------------
// JobClaim — every offer carries `task` + `model_source` populated by the
// studio's registry resolver.  No legacy `prompt + ext` shadow fields.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobClaim {
    pub job_id: String,
    #[allow(dead_code)]
    pub game_id: String,
    pub asset_name: String,
    pub model: String,
    pub vram_gb_estimate: f32,
    /// Structured task payload.  Required — the studio refuses to
    /// promote a job without one.  Worker treats a missing `task`
    /// as a protocol_violation.
    pub task: Task,
    /// Download + engine + CLI defaults the studio resolved from its
    /// model registry.  Required — `synthetic` is just another engine
    /// option, not a fallback for missing rows.
    pub model_source: ModelSource,
}

#[derive(Debug, Clone, Serialize)]
pub struct FailRequest {
    pub error: String,
    pub retryable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub ts: String,
    pub level: String,
    pub category: String,
    pub message: String,
    #[serde(rename = "jobId", default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogBatch {
    pub entries: Vec<LogEntry>,
}

// ---------------------------------------------------------------------------
// Release feed (auto-update)
// ---------------------------------------------------------------------------

/// Subset of the GitHub Releases API we care about.
#[derive(Debug, Clone, Deserialize)]
pub struct GithubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<GithubReleaseAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GithubReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    /// `sha256:<hex>` of the file GitHub holds under this name.
    #[serde(default)]
    pub digest: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sound_source_names_the_sa3_engine_its_roles_and_its_longest_sound() {
        let source: ModelSource = serde_json::from_value(serde_json::json!({
            "engine": "sa3-cpp",
            "files": [
                {"role": "tokenizer", "url": "https://x.invalid/v.gguf", "filename": "v.gguf"},
                {"role": "conditioner", "url": "https://x.invalid/c.gguf", "filename": "c.gguf"}
            ],
            "cliDefaults": {"cfgScale": 1.0, "steps": 8, "width": 0, "height": 0, "maxSeconds": 60}
        }))
        .unwrap();
        assert_eq!(source.engine, ModelEngine::Sa3Cpp);
        assert_eq!(ModelEngine::Sa3Cpp.backend(), "sa3");
        assert!(ModelEngine::ALL.contains(&ModelEngine::Sa3Cpp));
        assert_eq!(source.files[0].role, ModelFileRole::Tokenizer);
        assert_eq!(source.files[1].role, ModelFileRole::Conditioner);
        assert_eq!(source.cli_defaults.max_seconds, Some(60.0));
        let wire = serde_json::to_value(&source).unwrap();
        assert_eq!(wire["engine"], "sa3-cpp");
        assert_eq!(wire["cliDefaults"]["maxSeconds"], 60.0);
        assert!(serde_json::to_value(ModelCliDefaults::default())
            .unwrap()
            .get("maxSeconds")
            .is_none());
    }

    #[test]
    fn cli_defaults_read_keep_warm_seconds_and_leave_it_out_when_absent() {
        let warm: ModelCliDefaults = serde_json::from_value(serde_json::json!({
            "cfgScale": 1.0, "steps": 4, "width": 512, "height": 512, "keepWarmSeconds": 300
        }))
        .unwrap();
        assert_eq!(warm.keep_warm_seconds, Some(300));
        assert_eq!(serde_json::to_value(&warm).unwrap()["keepWarmSeconds"], 300);

        let cold: ModelCliDefaults = serde_json::from_value(serde_json::json!({
            "cfgScale": 1.0, "steps": 4, "width": 512, "height": 512
        }))
        .unwrap();
        assert_eq!(cold.keep_warm_seconds, None);
        assert!(serde_json::to_value(&cold)
            .unwrap()
            .get("keepWarmSeconds")
            .is_none());
    }

    fn synthetic_model_source_json() -> serde_json::Value {
        serde_json::json!({
            "engine": "synthetic",
            "files": [],
            "cliDefaults": {
                "cfgScale": 1.0,
                "steps": 8,
                "width": 1024,
                "height": 1024,
            },
        })
    }

    #[test]
    fn job_claim_requires_task_and_model_source() {
        // Without `task` or `modelSource` the offer must fail to
        // deserialise — no silent fallback to an Option/Image default.
        let bare = serde_json::json!({
            "jobId": "j-1",
            "gameId": "g-1",
            "assetName": "g-1/creatures/x",
            "model": "synthetic-image",
            "vramGbEstimate": 1.0,
        });
        assert!(
            serde_json::from_value::<JobClaim>(bare).is_err(),
            "JobClaim must reject missing task + modelSource"
        );
    }

    #[test]
    fn job_claim_with_explicit_llm_task() {
        let json = serde_json::json!({
            "jobId": "j-2",
            "gameId": "g-1",
            "assetName": "g-1/conversations/x",
            "model": "llama-3.1-8b",
            "vramGbEstimate": 8.0,
            "task": {
                "kind": "llm",
                "messages": [{"role": "user", "content": "hi"}],
                "maxTokens": 32,
                "temperature": 0.5,
            },
            "modelSource": synthetic_model_source_json(),
        });
        let claim: JobClaim = serde_json::from_value(json).unwrap();
        match claim.task {
            Task::Llm(p) => {
                assert_eq!(p.messages.len(), 1);
                assert_eq!(p.max_tokens, 32);
            }
            other => panic!("expected llm, got {:?}", other),
        }
    }

    #[test]
    fn an_llm_task_carries_the_studios_images_in_order() {
        let task: Task = serde_json::from_value(serde_json::json!({
            "kind": "llm",
            "messages": [{"role": "user", "content": "what is this?"}],
            "images": ["https://studio.invalid/a/0", "https://studio.invalid/a/1"],
        }))
        .unwrap();
        let Task::Llm(p) = task else {
            panic!("expected llm")
        };
        assert_eq!(
            p.images,
            vec![
                "https://studio.invalid/a/0".to_string(),
                "https://studio.invalid/a/1".to_string()
            ]
        );
    }

    #[test]
    fn an_llm_task_without_images_reads_none_and_writes_none() {
        let task: Task = serde_json::from_value(serde_json::json!({
            "kind": "llm",
            "messages": [{"role": "user", "content": "hi"}],
        }))
        .unwrap();
        let Task::Llm(p) = &task else {
            panic!("expected llm")
        };
        assert!(p.images.is_empty());
        let wire = serde_json::to_value(&task).unwrap();
        assert!(wire.get("images").is_none(), "{wire}");
    }

    #[test]
    fn job_claim_with_explicit_image_task() {
        let json = serde_json::json!({
            "jobId": "j-3",
            "gameId": "g-1",
            "assetName": "g-1/creatures/y",
            "model": "synthetic-image",
            "vramGbEstimate": 8.0,
            "task": {
                "kind": "image",
                "prompt": "a koi",
                "width": 1024,
                "height": 1024,
                "steps": 30,
                "ext": "png",
            },
            "modelSource": synthetic_model_source_json(),
        });
        let claim: JobClaim = serde_json::from_value(json).unwrap();
        match claim.task {
            Task::Image(p) => {
                assert_eq!(p.prompt, "a koi");
                assert_eq!(p.width, 1024);
                assert_eq!(p.ext, "png");
            }
            other => panic!("expected image, got {:?}", other),
        }
    }

    #[test]
    fn image_params_round_trips_with_new_fields() {
        let json = serde_json::json!({
            "kind": "image",
            "prompt": "a stone golem",
            "negativePrompt": "text, watermark, low quality",
            "initImageUrl": "https://example.invalid/t2-golem-stone/latest.webp",
            "denoise": 0.55,
            "cfgScale": 7.5,
            "samplingMethod": "dpm++2m",
            "width": 768,
            "height": 512,
            "steps": 30,
            "seed": 1234,
            "ext": "webp",
        });
        let task: Task = serde_json::from_value(json).unwrap();
        match task {
            Task::Image(p) => {
                assert_eq!(p.prompt, "a stone golem");
                assert_eq!(
                    p.negative_prompt.as_deref(),
                    Some("text, watermark, low quality")
                );
                assert_eq!(
                    p.init_image_url.as_deref(),
                    Some("https://example.invalid/t2-golem-stone/latest.webp")
                );
                assert!((p.denoise.unwrap() - 0.55).abs() < 1e-6);
                assert!((p.cfg_scale.unwrap() - 7.5).abs() < 1e-6);
                assert_eq!(p.sampling_method.as_deref(), Some("dpm++2m"));
                assert_eq!(p.width, 768);
                assert_eq!(p.height, 512);
                assert_eq!(p.steps, 30);
                assert_eq!(p.seed, Some(1234));
            }
            other => panic!("expected image, got {:?}", other),
        }
    }

    #[test]
    fn image_params_defaults_when_optional_fields_absent() {
        let json = serde_json::json!({
            "kind": "image",
            "prompt": "a fox"
        });
        let task: Task = serde_json::from_value(json).unwrap();
        match task {
            Task::Image(p) => {
                assert_eq!(p.prompt, "a fox");
                assert!(p.negative_prompt.is_none());
                assert!(p.init_image_url.is_none());
                assert!(p.denoise.is_none());
                assert!(p.cfg_scale.is_none());
                assert!(p.sampling_method.is_none());
                assert_eq!(p.width, 512);
                assert_eq!(p.height, 512);
                assert_eq!(p.steps, 20);
                assert_eq!(p.ext, "webp");
            }
            other => panic!("expected image, got {:?}", other),
        }
    }

    #[test]
    fn task_kinds_round_trip_via_json() {
        for kind in TaskKind::ALL {
            let s = serde_json::to_string(&kind).unwrap();
            let back: TaskKind = serde_json::from_str(&s).unwrap();
            assert_eq!(kind, back);
        }
    }

    #[test]
    fn wake_word_is_a_local_only_kind() {
        assert_eq!(TaskKind::WakeWord.as_str(), "wake_word");
        assert_eq!(
            serde_json::to_string(&TaskKind::WakeWord).unwrap(),
            "\"wake_word\""
        );
        assert!(TaskKind::ALL.contains(&TaskKind::WakeWord));
        assert!(!TaskKind::STUDIO.contains(&TaskKind::WakeWord));
        assert!(!TaskKind::STUDIO.contains(&TaskKind::Tests));
    }
}
