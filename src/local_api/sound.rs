//! `POST /sound`: words in, a sound effect (WAV) out (`docs/local-api.md#sound`).
//!
//! The job runs like every transient local job: one at a time, admitted next to the loaded models,
//! recorded in the local-jobs ring.  What no engine can make is refused here, before anything
//! runs.

use serde::Deserialize;
use tiny_http::Request;

use super::{read_body, respond, respond_local_err, respond_too_large, BodyOutcome, LocalApi};
use crate::local::run_kind;
use crate::types::{SoundParams, Task, TaskKind, TaskResult, DEFAULT_SOUND_SECONDS};

/// The body `POST /sound` reads; any other field is refused, so a misspelt option is never
/// silently ignored.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SoundBody {
    prompt: String,
    #[serde(default)]
    seconds: Option<f32>,
    #[serde(default)]
    seed: Option<u64>,
    #[serde(default, rename = "loop")]
    looped: bool,
    #[serde(default)]
    init_audio_url: Option<String>,
    #[serde(default)]
    denoise: Option<f32>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    format: Option<String>,
}

impl SoundBody {
    fn params(&self) -> SoundParams {
        SoundParams {
            prompt: self.prompt.clone(),
            seconds: self.seconds.unwrap_or(DEFAULT_SOUND_SECONDS),
            seed: self.seed,
            looped: self.looped,
            ext: self.format.clone().unwrap_or_else(|| "wav".into()),
            init_audio_url: self.init_audio_url.clone(),
            denoise: self.denoise,
        }
    }
}

impl LocalApi {
    pub(super) fn handle_sound(&self, mut request: Request) -> std::io::Result<()> {
        let body = match read_body(&mut request)? {
            BodyOutcome::Ok(body) => body,
            BodyOutcome::TooLarge => return respond_too_large(request),
        };
        let parsed: SoundBody = match serde_json::from_str(&body) {
            Ok(parsed) => parsed,
            Err(err) => {
                return respond(
                    request,
                    400,
                    "text/plain",
                    format!("bad json: {err}").as_bytes(),
                )
            }
        };
        let params = parsed.params();
        let catalog = self.catalog.lock().clone();
        // The model's own limit is checked here too, so a sound it cannot make is a 400, not an
        // engine failure.  An unknown or absent model is left to `run_kind` to name.
        let max_seconds = match parsed.model.as_deref() {
            Some(id) => catalog.get(id),
            None => catalog.default_model_for(TaskKind::Sound),
        }
        .filter(|m| m.kind == TaskKind::Sound)
        .and_then(|m| m.source.cli_defaults.max_seconds);
        let refused = crate::sound::check(&params, max_seconds)
            .and_then(|()| crate::sound::start_of(&params).map(drop));
        if let Err(err) = refused {
            return respond(request, 400, "text/plain", err.to_string().as_bytes());
        }
        let Some(_job) = self.reserve_job(TaskKind::Sound, parsed.model.as_deref()) else {
            return super::respond_busy(request);
        };
        match run_kind(
            self.engine.as_ref(),
            &catalog,
            &self.observers,
            TaskKind::Sound,
            parsed.model.as_deref(),
            &params.prompt,
            Task::Sound(params.clone()),
        ) {
            Ok(TaskResult::Sound { bytes, ext }) => {
                respond(request, 200, crate::http::mime_for_ext(&ext), &bytes)
            }
            Ok(_) => respond(request, 500, "text/plain", b"unexpected non-sound result"),
            Err(err) => respond_local_err(request, err),
        }
    }
}
