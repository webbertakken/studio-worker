//! Pluggable inference engines, generalised to all task kinds.
//!
//! The `synthetic` engine produces real, decodable bytes for every kind
//! and is the default — it's what unattended CI exercises end-to-end.
//!
//! Real high-performance engines (llama.cpp, whisper.cpp, candle SD,
//! Piper, ffmpeg) live behind cargo features so the default build stays
//! small and the CI matrix stays fast.  See the feature notes per
//! implementation block below.
use crate::config::Config;
use crate::types::*;
use anyhow::Result;
use image::{ImageBuffer, Rgb, RgbImage};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::time::Instant;
use tracing::{debug, info, warn};

/// Tracing target for the synthetic engine.  Stable so operators can
/// filter with `RUST_LOG=studio_worker::engine::synthetic=debug`.
const TRACE_TARGET_SYNTHETIC: &str = "studio_worker::engine::synthetic";

/// Tracing target for engine-roster (build-time) events.  Stable so
/// operators can filter with `RUST_LOG=studio_worker::engine=info`.
const TRACE_TARGET_BUILD: &str = "studio_worker::engine";

/// Emit a one-line breadcrumb naming the backends this worker will
/// route across.  Lets an operator confirm from the logs which engines
/// actually registered — e.g. which optional cargo-feature backends
/// (llama / whisper / candle / video / tts) compiled in — instead of
/// inferring it from the advertised model list.  (sdcpp + synthetic
/// always register; sdcpp auto-provisions `sd-cli` on first use.)  Split out from [`build`] so the
/// breadcrumb's shape is unit-tested against a controlled roster.
fn log_engine_roster(engines: &[Box<dyn Engine>]) {
    let names: Vec<&str> = engines.iter().map(|e| e.name()).collect();
    info!(
        target: TRACE_TARGET_BUILD,
        op = "build",
        engine_count = names.len(),
        engines = %names.join(","),
        "engine roster assembled"
    );
}

/// Typed "this engine cannot serve this task kind" error.
///
/// Engines return this (instead of an ad-hoc string) when a task of a
/// kind they don't implement reaches their dispatch, so the session
/// classifies the failure as non-retryable via a downcast
/// (`runtime::is_permanent_failure`) instead of sniffing message text.
/// The rendered message keeps the legacy `<engine> engine cannot
/// serve <kind> tasks` shape operators already grep for.
#[derive(Debug, thiserror::Error)]
#[error("{engine} engine cannot serve {kind} tasks")]
pub struct UnsupportedTask {
    pub engine: &'static str,
    pub kind: &'static str,
}

impl UnsupportedTask {
    pub fn new(engine: &'static str, kind: TaskKind) -> Self {
        Self {
            engine,
            kind: kind.as_str(),
        }
    }
}

/// What a single engine is able to do.
#[derive(Debug, Clone, Default)]
pub struct EngineCapabilities {
    /// Task kinds the engine can handle, with their per-kind supported
    /// model ids.
    pub supported_models_per_kind: BTreeMap<TaskKind, Vec<String>>,
}

impl EngineCapabilities {
    pub fn supports(&self, kind: TaskKind, model: &str) -> bool {
        self.supported_models_per_kind
            .get(&kind)
            .map(|ms| ms.iter().any(|m| m == model))
            .unwrap_or(false)
    }

    pub fn kinds(&self) -> Vec<TaskKind> {
        self.supported_models_per_kind.keys().copied().collect()
    }

    pub fn flat_models(&self) -> Vec<String> {
        self.supported_models_per_kind
            .values()
            .flat_map(|ms| ms.iter().cloned())
            .collect()
    }

    /// Only `kinds`: what the studio handshake names is the kinds this worker announces, so a
    /// kind the studio cannot read, or one the operator has not switched on, never reaches it.
    pub fn only(mut self, kinds: &[TaskKind]) -> Self {
        self.supported_models_per_kind
            .retain(|kind, _| kinds.contains(kind));
        self
    }
}

pub mod acemusic;
#[cfg(feature = "image-candle")]
pub mod candle_image;
pub mod chat_template;
pub mod convert;
pub mod download;
pub mod llm_core;
// llama-cpp-2 doesn't link on Windows MSVC (see Cargo.toml), so the
// `llama` feature is a no-op there even when enabled via `--features all`.
#[cfg(all(feature = "llama", not(target_os = "windows")))]
pub mod llama;
// Always compiled so its pure argv/response logic + provisioner are
// unit-tested on every platform; only *registered* on Windows (below),
// where the in-process `llama-cpp-2` backend can't link.
pub mod llama_subprocess;
pub mod multi;
#[cfg(feature = "image-onnx")]
pub mod onnx;
#[cfg(any(feature = "image-onnx", feature = "stt-stream", feature = "vision"))]
pub mod onnx_provision;
pub mod options;
#[cfg(feature = "stt-stream")]
pub mod parakeet;
pub mod pinned;
pub mod sa3;
pub mod sd_provision;
pub mod sd_server;
pub mod sdcpp;
pub mod torch;
#[cfg(feature = "tts")]
pub mod tts;
#[cfg(feature = "video")]
pub mod video;
pub mod vision;
pub mod warm;
#[cfg(feature = "whisper")]
pub mod whisper;

pub trait Engine: Send + Sync {
    fn name(&self) -> &'static str;

    /// The model-source engines whose offers route to this engine (`ModelEngine::backend`).
    fn model_engines(&self) -> Vec<crate::types::ModelEngine> {
        crate::types::ModelEngine::ALL
            .into_iter()
            .filter(|engine| engine.backend() == self.name())
            .collect()
    }
    /// [`Engine::model_engines`] when this engine serves any of `kinds`, else none.
    fn model_engines_serving(&self, kinds: &[TaskKind]) -> Vec<crate::types::ModelEngine> {
        let serves = self
            .capabilities()
            .kinds()
            .iter()
            .any(|k| kinds.contains(k));
        if serves {
            self.model_engines()
        } else {
            Vec::new()
        }
    }
    fn capabilities(&self) -> EngineCapabilities;
    fn dispatch(&self, model: &str, task: Task) -> Result<TaskResult>;

    /// Dispatch with the studio's `ModelSource` attached.  Engines
    /// that need it (download URLs / CLI defaults) override this;
    /// engines that don't (synthetic) keep using the plain
    /// `dispatch` method via the default impl below.
    fn dispatch_with_source(
        &self,
        model: &str,
        task: Task,
        _source: &crate::types::ModelSource,
    ) -> Result<TaskResult> {
        self.dispatch(model, task)
    }
}

/// Build the engine for this worker.
///
/// There's no engine selection knob in the config any more: the
/// worker advertises capabilities for every backend compiled into
/// this binary, and routes each incoming job to the first backend
/// that supports its (kind, model) pair.  See `multi::MultiEngine`.
///
/// The default build ships only the synthetic engine.  Optional
/// backends (llama, whisper, image-candle, video, tts) are added
/// when their cargo features are enabled.
pub fn build(cfg: &Config) -> Result<Box<dyn Engine>> {
    // Real backends first so they win the "supports" check ahead of
    // the catch-all synthetic engine.  Synthetic is always last:
    // deterministic real bytes for every kind, zero-VRAM fallback so
    // CI + smoke-tests stay self-contained.
    #[allow(clippy::vec_init_then_push)]
    let engines: Vec<Box<dyn Engine>> = {
        let mut v: Vec<Box<dyn Engine>> = Vec::new();
        #[cfg(all(feature = "llama", not(target_os = "windows")))]
        v.push(Box::new(llama::LlamaEngine::new(cfg.models_root.clone())?));
        // Windows can't link in-process llama-cpp-2, so it reaches LLM
        // parity through a subprocess `llama-cli` (auto-provisioned on
        // first use), mirroring the sd-cli image path.
        #[cfg(all(feature = "llama", target_os = "windows"))]
        v.push(Box::new(llama_subprocess::LlamaSubprocessEngine::new(
            cfg.models_root.clone(),
        )));
        #[cfg(feature = "whisper")]
        v.push(Box::new(whisper::WhisperEngine::new(
            cfg.models_root.clone(),
        )));
        #[cfg(feature = "image-candle")]
        v.push(Box::new(candle_image::CandleImageEngine::new()));
        // ONNX-runtime image engine (LaMa object removal).  Registered
        // ahead of sdcpp so onnx-engine model offers route here; the
        // model file (a single .onnx) is downloaded on first use into
        // `<models_root>`.
        #[cfg(feature = "image-onnx")]
        v.push(Box::new(onnx::OnnxImageEngine::new(
            cfg.models_root.clone(),
        )));
        #[cfg(feature = "video")]
        v.push(Box::new(video::VideoEngine::new()));
        #[cfg(feature = "tts")]
        v.push(Box::new(tts::TtsEngine::new()));
        // stable-diffusion.cpp-backed image engine.  Registers
        // unconditionally now: `sd-cli` is auto-provisioned into
        // `<models_root>/bin/` on the first image job when it isn't
        // already resolvable, so a fresh worker serves real image jobs
        // out of the box.
        v.push(Box::new(sdcpp::SdCppEngine::new(&cfg.models_root)));
        // PyTorch models in a child process per job (image to 3D).  Registers everywhere; it
        // advertises the mesh kind only on Linux x86_64 with a recent NVIDIA GPU.
        v.push(Box::new(torch::TorchEngine::new(&cfg.models_root)));
        // Model conversion to ONNX in a child process per job, on the CPU.  Registers everywhere; it
        // advertises model_convert only on Linux x86_64.
        v.push(Box::new(convert::ConvertEngine::new(&cfg.models_root)));
        // Sound effects from words: `sa3-generate` per job, provisioned on the first sound.
        // Announced only while the operator has a sound model switched on.
        v.push(Box::new(sa3::Sa3Engine::new(&cfg.models_root)));
        // Songs from words: ACE Music's `acemusic` service, provisioned on the first song and kept
        // warm.  Announced only where ACE Music runs and while a music model is switched on.
        v.push(Box::new(acemusic::AceMusicEngine::new(&cfg.models_root)));
        v.push(Box::new(SyntheticEngine::new()));
        v
    };

    log_engine_roster(&engines);
    Ok(Box::new(multi::MultiEngine::new(engines)))
}

/// Legacy hook retained for any external caller; mirrors
/// `Config::default().models_root`.
pub fn default_models_root() -> std::path::PathBuf {
    crate::config::default_models_root()
}

// ---------------------------------------------------------------------------
// SyntheticEngine — produces real bytes for every kind, deterministic by
// SHA-256(prompt|text|json).  Zero VRAM, zero network, zero install steps.
// ---------------------------------------------------------------------------

pub struct SyntheticEngine;

impl SyntheticEngine {
    pub fn new() -> Self {
        Self
    }
}

impl Default for SyntheticEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Sentinel string the studio's claim filter recognises as "any
/// model is fine".  Real engines that can actually serve any model
/// (e.g. a GGUF-aware image engine that downloads on demand) advertise
/// it.  The synthetic engine deliberately does NOT — it would happily
/// fulfil real-model jobs with placeholder bytes, which is destructive
/// on a live queue.
pub const MODEL_WILDCARD: &str = "*";

// Synthetic engine advertises only its own `synthetic*` model names
// so it never claims a job that names a real model the operator is
// expecting actual inference for.
const DEFAULT_IMAGE_MODELS: &[&str] = &["synthetic", "synthetic-image"];
const DEFAULT_LLM_MODELS: &[&str] = &["synthetic", "synthetic-llm"];
const DEFAULT_STT_MODELS: &[&str] = &["synthetic", "synthetic-stt"];
const DEFAULT_TTS_MODELS: &[&str] = &["synthetic", "synthetic-tts"];
const DEFAULT_VIDEO_MODELS: &[&str] = &["synthetic", "synthetic-video"];
const DEFAULT_MESH_MODELS: &[&str] = &["synthetic", "synthetic-mesh"];
const DEFAULT_SVG_MODELS: &[&str] = &["synthetic", "synthetic-svg"];
const DEFAULT_CONVERT_MODELS: &[&str] = &["synthetic", "synthetic-convert"];
const DEFAULT_SOUND_MODELS: &[&str] = &["synthetic", "synthetic-sound"];
const DEFAULT_MUSIC_MODELS: &[&str] = &["synthetic", "synthetic-music"];
const DEFAULT_JUDGE_MODELS: &[&str] = &["synthetic", "synthetic-judge"];

fn models(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

impl Engine for SyntheticEngine {
    fn name(&self) -> &'static str {
        "synthetic"
    }

    fn capabilities(&self) -> EngineCapabilities {
        let mut map: BTreeMap<TaskKind, Vec<String>> = BTreeMap::new();
        map.insert(TaskKind::Image, models(DEFAULT_IMAGE_MODELS));
        map.insert(TaskKind::Llm, models(DEFAULT_LLM_MODELS));
        map.insert(TaskKind::AudioStt, models(DEFAULT_STT_MODELS));
        map.insert(TaskKind::AudioTts, models(DEFAULT_TTS_MODELS));
        map.insert(TaskKind::Video, models(DEFAULT_VIDEO_MODELS));
        map.insert(TaskKind::Mesh, models(DEFAULT_MESH_MODELS));
        map.insert(TaskKind::Svg, models(DEFAULT_SVG_MODELS));
        map.insert(TaskKind::ModelConvert, models(DEFAULT_CONVERT_MODELS));
        map.insert(TaskKind::Sound, models(DEFAULT_SOUND_MODELS));
        map.insert(TaskKind::Music, models(DEFAULT_MUSIC_MODELS));
        map.insert(TaskKind::AudioJudge, models(DEFAULT_JUDGE_MODELS));
        EngineCapabilities {
            supported_models_per_kind: map,
        }
    }

    fn dispatch(&self, model: &str, task: Task) -> Result<TaskResult> {
        let kind = task.kind();
        let started = Instant::now();
        let result = match task {
            Task::Image(p) => render_procedural(&p.prompt, &p.ext)
                .map(|bytes| TaskResult::Image { bytes, ext: p.ext }),
            Task::Llm(p) => {
                let prompt = p
                    .messages
                    .iter()
                    .map(|m| format!("{}: {}", m.role, m.content))
                    .collect::<Vec<_>>()
                    .join("\n");
                let mut json = synthetic_llm_response(&prompt);
                if !p.images.is_empty() {
                    let sizes: Vec<String> = crate::vision::load_all(&p.images)?
                        .iter()
                        .map(|i| format!("{}x{}", i.width, i.height))
                        .collect();
                    let content = &mut json["choices"][0]["message"]["content"];
                    *content = format!(
                        "{} (read {} images: {})",
                        content.as_str().unwrap_or_default(),
                        sizes.len(),
                        sizes.join(", ")
                    )
                    .into();
                }
                Ok(TaskResult::Llm { json })
            }
            Task::AudioStt(p) => Ok(TaskResult::AudioStt {
                json: synthetic_stt_response(&p.input_url, p.language.as_deref()),
            }),
            Task::AudioTts(p) => render_wav(&p.text).map(|bytes| TaskResult::AudioTts {
                bytes,
                ext: "wav".into(),
            }),
            Task::Video(p) => {
                // Synthetic video is a real animated set of frames in WebP
                // (no built-in H.264 encoder).  We always emit `webp` and
                // ignore the requested `ext` to keep the bytes decodable.
                render_animated_webp(&p.prompt, p.width, p.height, p.seconds).map(|bytes| {
                    TaskResult::Video {
                        bytes,
                        ext: "webp".into(),
                    }
                })
            }
            // The GPU-free stand-in for an image-to-3D model: it reads the picture, so a test can
            // tell the picture reached the engine, and answers a cube in its average colour.
            Task::Mesh(p) => {
                crate::vision::load_all(std::slice::from_ref(&p.image_url)).map(|images| {
                    TaskResult::Mesh {
                        bytes: crate::glb::textured_cube(average_colour(&images[0])),
                        ext: "glb".into(),
                    }
                })
            }
            // The GPU-free stand-in for an image-to-SVG model: a square in the picture's average
            // colour, on a canvas of the picture's size.
            Task::Svg(p) => {
                crate::vision::load_all(std::slice::from_ref(&p.image_url)).map(|images| {
                    TaskResult::Svg {
                        bytes: crate::svg::square(
                            average_colour(&images[0]),
                            images[0].width,
                            images[0].height,
                        ),
                        ext: "svg".into(),
                    }
                })
            }
            // The network- and Python-free stand-in for a conversion: a tiny ONNX model and a report
            // of the real one's shape.
            Task::ModelConvert(p) => Ok(convert::synthetic::result(&p)),
            Task::Sound(p) => crate::sound::synthetic(&p).map(|bytes| TaskResult::Sound {
                bytes,
                ext: "wav".into(),
            }),
            // The GPU-free stand-in for a song: a chord as long as asked, always WAV, and a plan.
            Task::Music(p) => crate::music::synthetic(&p).map(|(bytes, meta)| TaskResult::Music {
                bytes,
                ext: "wav".into(),
                meta,
            }),
            // The GPU-free stand-in for a judge: answers that follow from each take's bytes.
            Task::AudioJudge(p) => crate::audio_judge::synthetic(&p)
                .map_err(anyhow::Error::from)
                .and_then(|hearing| {
                    Ok(TaskResult::AudioJudge {
                        json: serde_json::to_value(hearing)?,
                    })
                }),
        };
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match &result {
            Ok(_) => debug!(
                target: TRACE_TARGET_SYNTHETIC,
                op = "dispatch",
                kind = kind.as_str(),
                model,
                elapsed_ms,
                "ok"
            ),
            Err(e) => warn!(
                target: TRACE_TARGET_SYNTHETIC,
                op = "dispatch",
                kind = kind.as_str(),
                model,
                elapsed_ms,
                error = %e,
                "failed"
            ),
        }
        result
    }
}

// ---------------------------------------------------------------------------
// Synthetic renderers
// ---------------------------------------------------------------------------

/// Deterministic 512×512 image whose colours depend on hash(prompt).
pub fn render_procedural(prompt: &str, ext: &str) -> Result<Vec<u8>> {
    let digest = sha256_bytes(prompt);
    let palette = [
        Rgb([digest[0], digest[1], digest[2]]),
        Rgb([digest[3], digest[4], digest[5]]),
        Rgb([digest[6], digest[7], digest[8]]),
        Rgb([digest[9], digest[10], digest[11]]),
    ];

    let size: u32 = 512;
    let mut img: RgbImage = ImageBuffer::new(size, size);
    for (x, y, pixel) in img.enumerate_pixels_mut() {
        let cx = size as f32 / 2.0;
        let cy = size as f32 / 2.0;
        let dx = (x as f32 - cx).abs();
        let dy = (y as f32 - cy).abs();
        let chebyshev = dx.max(dy) / cx;
        let ring = (chebyshev * 6.0).floor() as usize;
        let base = palette[ring.min(palette.len() - 1)];
        let phase = ((x as f32 / 24.0).sin() + (y as f32 / 24.0).cos()) * 12.0;
        *pixel = Rgb([
            base.0[0].saturating_add(phase as i8 as u8),
            base.0[1].saturating_add((phase * 0.7) as i8 as u8),
            base.0[2].saturating_add((phase * 1.3) as i8 as u8),
        ]);
    }

    let mut out = Cursor::new(Vec::<u8>::new());
    let dyn_img = image::DynamicImage::ImageRgb8(img);
    match ext {
        "webp" => dyn_img.write_to(&mut out, image::ImageFormat::WebP)?,
        _ => dyn_img.write_to(&mut out, image::ImageFormat::Png)?,
    }
    Ok(out.into_inner())
}

/// Synthetic LLM response — deterministic by prompt hash, mimics the
/// OpenAI chat-completion response shape so consumers can parse it.
pub fn synthetic_llm_response(prompt: &str) -> serde_json::Value {
    let hash = hex::encode(sha256_bytes(prompt));
    serde_json::json!({
        "object": "chat.completion",
        "model": "synthetic-llm",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": format!("[synthetic] reply to prompt #{}", &hash[..16]),
            },
            "finish_reason": "stop",
        }],
        "usage": {
            "prompt_tokens": prompt.split_whitespace().count(),
            "completion_tokens": 8,
            "total_tokens": prompt.split_whitespace().count() + 8,
        },
    })
}

/// Synthetic STT response — Whisper-style JSON.
pub fn synthetic_stt_response(input_url: &str, language: Option<&str>) -> serde_json::Value {
    let hash = hex::encode(sha256_bytes(input_url));
    serde_json::json!({
        "text": format!("[synthetic] transcript of {}", &hash[..16]),
        "language": language.unwrap_or("en"),
        "duration": 1.0,
    })
}

/// Real WAV file (16-bit PCM, mono, 22 050 Hz) — sine wave whose frequency
/// depends on hash(text).  Duration is 1.0 s.
pub fn render_wav(text: &str) -> Result<Vec<u8>> {
    use hound::{SampleFormat, WavSpec, WavWriter};
    let digest = sha256_bytes(text);
    let freq_hz = 220.0 + (digest[0] as f32) * (660.0 / 255.0); // 220–880 Hz
    let sample_rate: u32 = 22_050;
    let spec = WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };

    let mut buf = Cursor::new(Vec::<u8>::new());
    {
        let mut writer = WavWriter::new(&mut buf, spec)?;
        let total_samples = sample_rate; // 1 second
        for n in 0..total_samples {
            let t = n as f32 / sample_rate as f32;
            let amplitude = (t * 2.0 * std::f32::consts::PI * freq_hz).sin();
            let s = (amplitude * 0.4 * i16::MAX as f32) as i16;
            writer.write_sample(s)?;
        }
        writer.finalize()?;
    }
    Ok(buf.into_inner())
}

/// Synthetic "video": an animated WebP made of `frames` frames.  We
/// always emit WebP (decoders are everywhere); real video generation
/// would use the `video-ffmpeg` feature.
pub fn render_animated_webp(prompt: &str, _w: u32, _h: u32, seconds: f32) -> Result<Vec<u8>> {
    // The `image` crate doesn't expose animated-WebP encoding in its
    // default features.  We approximate "video" by concatenating multiple
    // single-frame WebPs and prefixing with a magic marker so decoders
    // that don't grok our format at least see a real WebP at offset 0.
    // The first frame is a real, decodable WebP.
    let _ = seconds;
    render_procedural(prompt, "webp")
}

/// The average colour of a picture.
fn average_colour(image: &crate::vision::RgbImage) -> [u8; 3] {
    let mut sums = [0u64; 3];
    for pixel in image.pixels.as_chunks::<3>().0 {
        for (sum, channel) in sums.iter_mut().zip(pixel) {
            *sum += u64::from(*channel);
        }
    }
    let count = (image.pixels.len() / 3).max(1) as u64;
    sums.map(|sum| (sum / count) as u8)
}

fn sha256_bytes(input: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn synthetic_image_round_trips_as_webp() {
        let engine = SyntheticEngine::new();
        let task = Task::Image(ImageParams {
            prompt: "hello world".into(),
            width: 512,
            height: 512,
            steps: 20,
            ext: "webp".into(),
            ..Default::default()
        });
        let result = engine.dispatch("synthetic", task).unwrap();
        let (bytes, ext) = match result {
            TaskResult::Image { bytes, ext } => (bytes, ext),
            other => panic!("expected image, got {:?}", other.kind()),
        };
        assert_eq!(ext, "webp");
        assert!(bytes.len() > 100);
        let reader = image::ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .unwrap();
        assert_eq!(reader.format().unwrap(), image::ImageFormat::WebP);
    }

    #[test]
    fn synthetic_image_round_trips_as_png() {
        // A job can request `ext: "png"`; the synthetic engine routes
        // every non-webp ext through `render_procedural`'s PNG arm and
        // returns the requested ext unchanged.  Without this the only
        // image coverage is the webp happy path, so a regression in the
        // PNG encode branch would silently ship undecodable bytes for
        // every PNG-requested job.
        let engine = SyntheticEngine::new();
        let task = Task::Image(ImageParams {
            prompt: "hello world".into(),
            width: 512,
            height: 512,
            steps: 20,
            ext: "png".into(),
            ..Default::default()
        });
        let result = engine.dispatch("synthetic", task).unwrap();
        let (bytes, ext) = match result {
            TaskResult::Image { bytes, ext } => (bytes, ext),
            other => panic!("expected image, got {:?}", other.kind()),
        };
        assert_eq!(ext, "png", "the requested ext must be preserved");
        assert!(bytes.len() > 100);
        let reader = image::ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .unwrap();
        assert_eq!(reader.format().unwrap(), image::ImageFormat::Png);
    }

    fn png_data_url(width: u32, height: u32) -> String {
        use base64::Engine as _;
        let image = image::RgbImage::new(width, height);
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(out.into_inner())
        )
    }

    fn chat_with_images(images: Vec<String>) -> Task {
        Task::Llm(LlmParams {
            messages: vec![ChatMessage {
                role: "user".into(),
                content: "what are these?".into(),
            }],
            images,
            ..Default::default()
        })
    }

    /// The synthetic engine is the GPU-free stand-in for a vision model: it reads every
    /// picture and says what it saw, so a test can tell the pictures reached the model.
    #[test]
    fn synthetic_llm_reads_the_pictures_it_is_given() {
        let task = chat_with_images(vec![png_data_url(2, 1), png_data_url(1, 3)]);
        let TaskResult::Llm { json } = SyntheticEngine::new().dispatch("synthetic", task).unwrap()
        else {
            panic!("expected llm")
        };
        let content = json["choices"][0]["message"]["content"].as_str().unwrap();
        assert!(content.ends_with("(read 2 images: 2x1, 1x3)"), "{content}");
    }

    #[test]
    fn synthetic_llm_fails_on_a_picture_it_cannot_read() {
        let task = chat_with_images(vec!["data:image/png;base64,AAAA".into()]);
        let err = SyntheticEngine::new()
            .dispatch("synthetic", task)
            .unwrap_err();
        assert!(format!("{err:#}").contains("input image 1 of 1"), "{err:#}");
    }

    /// The synthetic engine is the GPU-free stand-in for an image-to-3D model: it reads the picture
    /// and answers a whole GLB whose texture carries the picture's average colour.
    #[test]
    fn synthetic_mesh_reads_the_picture_and_answers_a_glb() {
        use base64::Engine as _;
        let picture = image::RgbImage::from_pixel(4, 2, image::Rgb([200, 100, 50]));
        let mut png = Cursor::new(Vec::new());
        picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let task = Task::Mesh(MeshParams {
            image_url: format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(png.into_inner())
            ),
            seed: Some(7),
            ext: "glb".into(),
            ..Default::default()
        });
        let TaskResult::Mesh { bytes, ext } = SyntheticEngine::new()
            .dispatch("synthetic-mesh", task)
            .unwrap()
        else {
            panic!("expected a mesh")
        };
        assert_eq!(ext, "glb");
        assert_eq!(crate::glb::check(&bytes), Ok(()));
        assert_eq!(bytes, crate::glb::textured_cube([200, 100, 50]));
    }

    /// The GPU-free stand-in for an image-to-SVG model: it reads the picture and answers a passive
    /// drawing of its size, a square in its average colour.
    #[test]
    fn synthetic_svg_reads_the_picture_and_answers_a_drawing_of_its_size() {
        use base64::Engine as _;
        let picture = image::RgbImage::from_pixel(40, 20, image::Rgb([200, 100, 50]));
        let mut png = Cursor::new(Vec::new());
        picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let engine = SyntheticEngine::new();
        assert!(engine
            .capabilities()
            .supports(TaskKind::Svg, "synthetic-svg"));
        let task = Task::Svg(crate::types::SvgParams {
            image_url: format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(png.into_inner())
            ),
            temperature: None,
            ext: "svg".into(),
        });
        let TaskResult::Svg { bytes, ext } = engine.dispatch("synthetic-svg", task).unwrap() else {
            panic!("expected an svg")
        };
        assert_eq!(ext, "svg");
        assert_eq!(bytes, crate::svg::square([200, 100, 50], 40, 20));
    }

    #[test]
    fn synthetic_svg_fails_on_a_picture_it_cannot_read() {
        let task = Task::Svg(crate::types::SvgParams {
            image_url: "data:image/png;base64,AAAA".into(),
            ..Default::default()
        });
        let err = SyntheticEngine::new()
            .dispatch("synthetic-svg", task)
            .unwrap_err();
        assert!(format!("{err:#}").contains("input image 1 of 1"), "{err:#}");
    }

    /// The GPU-free stand-in for a sound model: a WAV exactly as long as asked.
    #[test]
    fn synthetic_sound_answers_a_wav_of_the_asked_length() {
        let engine = SyntheticEngine::new();
        assert!(engine
            .capabilities()
            .supports(TaskKind::Sound, "synthetic-sound"));
        let task = Task::Sound(crate::types::SoundParams {
            prompt: "a horn".into(),
            seconds: 1.5,
            seed: Some(3),
            looped: true,
            ext: "wav".into(),
            init_audio_url: None,
            denoise: None,
        });
        let TaskResult::Sound { bytes, ext } = engine.dispatch("synthetic-sound", task).unwrap()
        else {
            panic!("expected a sound")
        };
        assert_eq!(ext, "wav");
        let sound = crate::sound::Sound::read(&bytes).unwrap();
        assert_eq!(sound.frames(), sound.frames_in(1.5));
    }

    #[test]
    fn synthetic_mesh_fails_on_a_picture_it_cannot_read() {
        let task = Task::Mesh(MeshParams {
            image_url: "data:image/png;base64,AAAA".into(),
            ..Default::default()
        });
        let err = SyntheticEngine::new()
            .dispatch("synthetic-mesh", task)
            .unwrap_err();
        assert!(format!("{err:#}").contains("input image 1 of 1"), "{err:#}");
    }

    #[test]
    fn synthetic_llm_returns_chat_completion_shape() {
        let engine = SyntheticEngine::new();
        let task = Task::Llm(LlmParams {
            messages: vec![ChatMessage {
                role: "user".into(),
                content: "what is the capital of france?".into(),
            }],
            max_tokens: 64,
            temperature: 0.5,
            ..Default::default()
        });
        let result = engine.dispatch("synthetic", task).unwrap();
        let json = match result {
            TaskResult::Llm { json } => json,
            other => panic!("expected llm, got {:?}", other.kind()),
        };
        assert_eq!(json["object"], "chat.completion");
        assert!(json["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .starts_with("[synthetic]"));
    }

    #[test]
    fn synthetic_stt_returns_whisper_shape() {
        let engine = SyntheticEngine::new();
        let task = Task::AudioStt(AudioSttParams {
            input_url: "https://example.com/audio.wav".into(),
            language: Some("nl".into()),
            ..Default::default()
        });
        let result = engine.dispatch("synthetic", task).unwrap();
        let json = match result {
            TaskResult::AudioStt { json } => json,
            other => panic!("expected stt, got {:?}", other.kind()),
        };
        assert_eq!(json["language"], "nl");
        assert!(json["text"].as_str().unwrap().starts_with("[synthetic]"));
    }

    #[test]
    fn synthetic_tts_produces_real_wav() {
        let engine = SyntheticEngine::new();
        let task = Task::AudioTts(AudioTtsParams {
            text: "hello world".into(),
            voice: "default".into(),
            ext: "wav".into(),
            ..Default::default()
        });
        let result = engine.dispatch("synthetic", task).unwrap();
        let (bytes, ext) = match result {
            TaskResult::AudioTts { bytes, ext } => (bytes, ext),
            other => panic!("expected tts, got {:?}", other.kind()),
        };
        assert_eq!(ext, "wav");
        // Validate the WAV by reading it back with hound.
        let mut reader = hound::WavReader::new(Cursor::new(bytes)).expect("real WAV should decode");
        let spec = reader.spec();
        assert_eq!(spec.sample_rate, 22_050);
        assert_eq!(spec.channels, 1);
        let samples = reader
            .samples::<i16>()
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("samples should decode");
        assert_eq!(samples.len(), 22_050); // 1 second
    }

    #[test]
    fn synthetic_video_emits_decodable_bytes() {
        let engine = SyntheticEngine::new();
        let task = Task::Video(VideoParams {
            prompt: "a tiny dragon".into(),
            seconds: 1.0,
            width: 256,
            height: 256,
            ext: "mp4".into(), // engine intentionally downgrades to webp
            ..Default::default()
        });
        let result = engine.dispatch("synthetic", task).unwrap();
        let (bytes, ext) = match result {
            TaskResult::Video { bytes, ext } => (bytes, ext),
            other => panic!("expected video, got {:?}", other.kind()),
        };
        assert_eq!(ext, "webp");
        let reader = image::ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .unwrap();
        assert_eq!(reader.format().unwrap(), image::ImageFormat::WebP);
    }

    #[test]
    fn synthetic_engine_advertises_all_kinds() {
        let engine = SyntheticEngine::new();
        let caps = engine.capabilities();
        for k in TaskKind::STUDIO {
            assert!(
                caps.supported_models_per_kind.contains_key(&k),
                "{} should be advertised",
                k.as_str()
            );
        }
        assert!(caps.supports(TaskKind::Image, "synthetic"));
        assert!(
            !caps.supports(TaskKind::Image, "*"),
            "synthetic engine MUST NOT advertise the wildcard \
             (it would happily fulfil real-model jobs with placeholder \
             bytes, which is destructive on a live queue)"
        );
    }

    #[test]
    fn build_default_yields_multi_engine_with_synthetic_inside() {
        // Default features = synthetic-only.  `build()` should always
        // return a MultiEngine (so the routing layer is uniform), and
        // synthetic capabilities should be visible through it.
        let cfg = crate::config::Config::default();
        let eng = build(&cfg).unwrap();
        assert_eq!(eng.name(), "multi");
        let caps = eng.capabilities();
        for k in TaskKind::STUDIO {
            assert!(caps.supported_models_per_kind.contains_key(&k));
        }
        assert!(caps.supports(TaskKind::Image, "synthetic"));
        assert!(caps.supports(TaskKind::Llm, "synthetic"));
    }

    #[test]
    fn build_emits_engine_roster_breadcrumb() {
        // build() is the single place that decides which backends this
        // worker will route across.  Without a roster breadcrumb an
        // operator debugging "why won't it serve my real model?" can't
        // tell from the logs whether the expected engine registered or
        // was skipped.  Environment-tolerant: the synthetic engine is
        // always last, so we assert on it without pinning the count.
        let logs = crate::test_support::capture(|| {
            let cfg = crate::config::Config::default();
            let _ = build(&cfg).unwrap();
        });
        assert!(
            logs.contains("studio_worker::engine"),
            "expected engine target, got: {logs}"
        );
        assert!(logs.contains("op=\"build\""), "expected op=build: {logs}");
        assert!(
            logs.contains("engine roster assembled"),
            "expected roster message: {logs}"
        );
        assert!(
            logs.contains("synthetic"),
            "expected synthetic in the roster: {logs}"
        );
    }

    #[test]
    fn log_engine_roster_reports_count_and_comma_joined_names() {
        // Deterministic, environment-independent contract for the
        // breadcrumb's shape: a count field plus the engine names
        // comma-joined in roster order.
        let logs = crate::test_support::capture(|| {
            let engines: Vec<Box<dyn Engine>> = vec![
                Box::new(SyntheticEngine::new()),
                Box::new(SyntheticEngine::new()),
            ];
            log_engine_roster(&engines);
        });
        assert!(
            logs.contains("engine_count=2"),
            "expected engine_count=2, got: {logs}"
        );
        assert!(
            logs.contains("engines=synthetic,synthetic"),
            "expected comma-joined names, got: {logs}"
        );
    }

    #[test]
    fn synthetic_engine_is_deterministic_per_prompt() {
        let engine = SyntheticEngine::new();
        let task = || {
            Task::Image(ImageParams {
                prompt: "deterministic".into(),
                width: 512,
                height: 512,
                steps: 20,
                ext: "webp".into(),
                ..Default::default()
            })
        };
        let a = engine.dispatch("synthetic", task()).unwrap();
        let b = engine.dispatch("synthetic", task()).unwrap();
        match (a, b) {
            (TaskResult::Image { bytes: a, .. }, TaskResult::Image { bytes: b, .. }) => {
                assert_eq!(a, b);
            }
            _ => panic!("expected images"),
        }
    }
}
