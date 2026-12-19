//! `POST /music`: a description and lyrics in, a song out (`docs/local-api.md#music`).
//!
//! The job runs like every transient local job: one at a time, admitted next to the loaded models,
//! recorded in the local-jobs ring.  What no engine can make is refused here, before anything
//! runs.  What the model planned (seed, length, tempo, key, metre, score) comes back in the
//! `X-Song-Meta` header, as JSON.

use serde::Deserialize;
use tiny_http::{Header, Request, Response};

use super::{read_body, respond, respond_local_err, respond_too_large, BodyOutcome, LocalApi};
use crate::local::run_kind;
use crate::types::{MusicParams, MusicSampling, Task, TaskKind, TaskResult};

/// The body `POST /music` reads; any other field is refused, so a misspelt option is never
/// silently ignored.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MusicBody {
    caption: String,
    #[serde(default)]
    lyrics: String,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    seed: Option<u64>,
    #[serde(default)]
    abc: bool,
    #[serde(default)]
    score: Option<String>,
    #[serde(default)]
    bpm: Option<u32>,
    #[serde(default)]
    keyscale: Option<String>,
    #[serde(default)]
    timesignature: Option<u32>,
    #[serde(default)]
    sampling: Option<MusicSampling>,
    #[serde(default)]
    sampler: Option<String>,
    #[serde(default)]
    steps: Option<u32>,
    #[serde(default)]
    cfg_scale: Option<f64>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default, rename = "loop")]
    looped: bool,
    #[serde(default)]
    options: crate::engine::options::ModelOptions,
}

impl MusicBody {
    fn params(self) -> (MusicParams, Option<String>) {
        (
            MusicParams {
                caption: self.caption,
                lyrics: self.lyrics,
                duration: self.duration,
                seed: self.seed,
                abc: self.abc,
                score: self.score,
                bpm: self.bpm,
                keyscale: self.keyscale,
                timesignature: self.timesignature,
                sampling: self.sampling,
                sampler: self.sampler,
                steps: self.steps,
                cfg_scale: self.cfg_scale,
                looped: self.looped,
                ext: self.format.unwrap_or_else(|| "mp3".into()),
                options: self.options,
            },
            self.model,
        )
    }
}

/// `value` as JSON with every character past ASCII escaped, so it fits an HTTP header.
pub(super) fn ascii_json(value: &serde_json::Value) -> String {
    let mut out = String::new();
    for c in value.to_string().chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

impl LocalApi {
    pub(super) fn handle_music(&self, mut request: Request) -> std::io::Result<()> {
        let body = match read_body(&mut request)? {
            BodyOutcome::Ok(body) => body,
            BodyOutcome::TooLarge => return respond_too_large(request),
        };
        let parsed: MusicBody = match serde_json::from_str(&body) {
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
        let (params, model) = parsed.params();
        let catalog = self.catalog.lock().clone();
        // The model's own limit is checked here too, so a song it cannot make is a 400, not an
        // engine failure.  An unknown or absent model is left to `run_kind` to name.
        let max_seconds = match model.as_deref() {
            Some(id) => catalog.get(id),
            None => catalog.default_model_for(TaskKind::Music),
        }
        .filter(|m| m.kind == TaskKind::Music)
        .and_then(|m| m.source.cli_defaults.max_seconds);
        if let Err(err) = crate::music::check(&params, max_seconds) {
            return respond(request, 400, "text/plain", err.to_string().as_bytes());
        }
        let Some(_job) = self.reserve_job(TaskKind::Music, model.as_deref()) else {
            return super::respond_busy(request);
        };
        match run_kind(
            self.engine.as_ref(),
            &catalog,
            &self.observers,
            TaskKind::Music,
            model.as_deref(),
            &params.caption,
            Task::Music(params.clone()),
        ) {
            Ok(TaskResult::Music { bytes, ext, meta }) => {
                let content_type = Header::from_bytes(
                    b"Content-Type".as_slice(),
                    crate::http::mime_for_ext(&ext).as_bytes(),
                )
                .expect("a known content type is a valid header");
                let meta = Header::from_bytes(b"X-Song-Meta".as_slice(), ascii_json(&meta))
                    .expect("ASCII JSON is a valid header value");
                request.respond(
                    Response::from_data(bytes)
                        .with_header(content_type)
                        .with_header(meta),
                )
            }
            Ok(_) => respond(request, 500, "text/plain", b"unexpected non-music result"),
            Err(err) => respond_local_err(request, err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_fits_a_header_with_every_character_kept() {
        let meta = serde_json::json!({ "keyscale": "B\u{266d} major", "note": "\u{1d11e}" });
        let header = ascii_json(&meta);
        assert!(header.is_ascii(), "{header}");
        let back: serde_json::Value = serde_json::from_str(&header).unwrap();
        assert_eq!(back, meta);
    }
}
