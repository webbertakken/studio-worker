//! `POST /judge`: takes of a sound or a song in, what a judge says of each out
//! (`docs/local-api.md#judge`).
//!
//! The job runs like every transient local job: one at a time, admitted next to the loaded models,
//! recorded in the local-jobs ring.  What no judge can hear is refused here, before anything runs.

use serde::Deserialize;
use tiny_http::Request;

use super::{read_body_capped, respond, respond_json, respond_local_err, BodyOutcome, LocalApi};
use crate::local::run_kind;
use crate::types::{
    AudioJudgeParams, JudgeQuestion, JudgeSubject, JudgeTake, Task, TaskKind, TaskResult,
};

/// Maximum body of `POST /judge`, which carries its takes inline: 24 songs of three minutes as
/// 320 kbit/s MP3 are about 230 MB in base64.
pub const MAX_JUDGE_BODY_BYTES: usize = 512 * 1024 * 1024;

/// The body `POST /judge` reads: an `audio_judge` task, and the model that hears it.  Any other
/// field is refused, so a misspelt option is never silently ignored.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct JudgeBody {
    subject: JudgeSubject,
    brief: String,
    questions: Vec<JudgeQuestion>,
    #[serde(default)]
    captions: Vec<String>,
    takes: Vec<JudgeTake>,
    #[serde(default)]
    notes: u32,
    #[serde(default)]
    model: Option<String>,
}

impl JudgeBody {
    fn into_parts(self) -> (AudioJudgeParams, Option<String>) {
        let params = AudioJudgeParams {
            subject: self.subject,
            brief: self.brief,
            questions: self.questions,
            captions: self.captions,
            takes: self.takes,
            notes: self.notes,
        };
        (params, self.model)
    }
}

impl LocalApi {
    pub(super) fn handle_judge(&self, mut request: Request) -> std::io::Result<()> {
        let body = match read_body_capped(&mut request, MAX_JUDGE_BODY_BYTES)? {
            BodyOutcome::Ok(body) => body,
            BodyOutcome::TooLarge => {
                return super::respond_too_large_capped(request, MAX_JUDGE_BODY_BYTES)
            }
        };
        let (params, model) = match serde_json::from_str::<JudgeBody>(&body) {
            Ok(parsed) => parsed.into_parts(),
            Err(err) => {
                return respond(
                    request,
                    400,
                    "text/plain",
                    format!("bad json: {err}").as_bytes(),
                )
            }
        };
        drop(body);
        if let Err(refusal) = crate::audio_judge::check(&params) {
            return respond(request, 400, "text/plain", refusal.0.as_bytes());
        }
        let Some(_job) = self.reserve_job(TaskKind::AudioJudge, model.as_deref()) else {
            return super::respond_busy(request);
        };
        let catalog = self.catalog.lock().clone();
        match run_kind(
            self.engine.as_ref(),
            &catalog,
            &self.observers,
            TaskKind::AudioJudge,
            model.as_deref(),
            &params.brief.clone(),
            Task::AudioJudge(params),
        ) {
            Ok(TaskResult::AudioJudge { json }) => respond_json(request, 200, &json),
            Ok(_) => respond(request, 500, "text/plain", b"unexpected non-judge result"),
            Err(err) => respond_local_err(request, err),
        }
    }
}
