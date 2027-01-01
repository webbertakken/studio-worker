//! Rust mirrors of the WebSocket frame types defined in
//! `apps/studio/src/shared/types/workerWs.ts`.
//!
//! Field names use camelCase on the wire (matching the TS contract);
//! Rust snake_case identifiers are translated with serde renames.  The
//! tag field is `"type"` with camelCase variant names.
use crate::lending::lent_runs::LentRun;
use crate::types::{JobClaim, LogEntry, ModelSource, Task, WorkerCapabilities};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Worker → server (inbound, from the DO's point of view)
// ---------------------------------------------------------------------------

/// Authentication payload sent right after the WS upgrade.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloFrame {
    pub auth_token: String,
    pub capabilities: WorkerCapabilities,
    /// The job that outlived the last session, so the studio gives its claim back
    /// (docs/architecture/flows.md, "A job outlives its session").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_job_id: Option<String>,
}

/// Structured reason class for a `Reject` frame.  The studio's
/// `isTransientReject` branches on this instead of regex-matching the
/// free-text `reason`, so rewording a message can't silently turn a
/// no-attempt requeue into an attempt-burning release.  Mirrors
/// `WorkerRejectCode` in `workerWs.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectCode {
    /// Worker already has an in-flight job.
    Busy,
    /// Operator paused the worker.
    Paused,
    /// The job does not fit in device memory next to the models the worker holds loaded.
    InsufficientMemory,
    /// The operator has not switched the job's model on here (or switched it off): switching a
    /// model on is where its licence is accepted.  Requeue for another worker, no attempt counted.
    ModelSwitchedOff,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WorkerInbound {
    Hello(HelloFrame),
    #[serde(rename_all = "camelCase")]
    Heartbeat {
        capabilities: WorkerCapabilities,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_job_id: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Accept {
        job_id: String,
    },
    #[serde(rename_all = "camelCase")]
    Reject {
        job_id: String,
        reason: String,
        /// Optional structured class (busy / paused).  Old studios
        /// ignore it; old workers simply don't send it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<RejectCode>,
    },
    #[serde(rename_all = "camelCase")]
    CompleteJson {
        job_id: String,
        result: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Fail {
        job_id: String,
        error: String,
        retryable: bool,
    },
    LogBatch {
        entries: Vec<LogEntry>,
    },
    /// The stage a running job entered: the `step`th of its `steps`.  Sent only to a studio whose
    /// welcome says it takes it ([`PROGRESS_FRAME`]): an older studio ends the session on a frame
    /// it does not know.
    #[serde(rename_all = "camelCase")]
    Progress {
        job_id: String,
        stage: String,
        step: u32,
        steps: u32,
    },
    /// Every run this computer does for another one now, and those that ended since it last told.
    /// Sent only to a studio whose welcome says it takes it ([`LENT_RUNS_FRAME`]).
    LentRuns {
        runs: Vec<LentRun>,
    },
    ReadyForMore,
}

/// How a welcome names the `progress` frame among the optional frames its studio takes.
pub const PROGRESS_FRAME: &str = "progress";
/// How it names the `lentRuns` frame.
pub const LENT_RUNS_FRAME: &str = "lentRuns";

// ---------------------------------------------------------------------------
// Server → worker (outbound, from the DO's point of view)
// ---------------------------------------------------------------------------

/// Mirror of `JobClaimResponse` carried inside an `offer` frame.
///
/// Identical wire shape to the existing `JobClaim` used by the
/// pull-based HTTP path, but defined separately so that future evolution
/// of the WS protocol (e.g. additional offer-time metadata) doesn't
/// drag the HTTP claim contract along.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobOfferClaim {
    pub job_id: String,
    pub game_id: String,
    pub asset_name: String,
    pub model: String,
    pub vram_gb_estimate: f32,
    /// Structured task payload.  Required — no legacy fallback.
    pub task: Task,
    /// Download + engine + CLI defaults the studio resolved from its
    /// model registry.  Required — `synthetic` is just another engine
    /// option, not a fallback for missing rows.
    pub model_source: ModelSource,
}

impl JobOfferClaim {
    /// Bridge to the HTTP-shaped `JobClaim` so engine dispatch code
    /// can stay kind-agnostic.
    pub fn into_job_claim(self) -> JobClaim {
        JobClaim {
            job_id: self.job_id,
            game_id: self.game_id,
            asset_name: self.asset_name,
            model: self.model,
            vram_gb_estimate: self.vram_gb_estimate,
            task: self.task,
            model_source: self.model_source,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerErrorCode {
    AuthFailed,
    ProtocolViolation,
    DuplicateWorker,
    WorkerDeleted,
    InternalError,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WorkerOutbound {
    #[serde(rename_all = "camelCase")]
    Welcome {
        worker_id: String,
        server_time: String,
        /// What the studio counted for this worker's machine; absent from an older studio, or
        /// when it could not read it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contribution: Option<crate::job_tally::StudioContribution>,
        /// Where the studio wants workers to connect; absent from an older studio
        /// (docs/runtime/relocation.md).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        canonical_url: Option<String>,
        /// The job the studio counts as this worker's; none from an older studio, or when the claim
        /// is gone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_job_id: Option<String>,
        /// The optional worker frames the studio takes, by type ([`PROGRESS_FRAME`]); none from an
        /// older studio.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        accepts: Vec<String>,
    },
    Offer {
        // Boxed to keep the WorkerOutbound enum compact — JobOfferClaim
        // grew to ~300 bytes once we started carrying the ModelSource
        // (download URLs + CLI defaults) on every offer.
        claim: Box<JobOfferClaim>,
    },
    HeartbeatAck,
    #[serde(rename_all = "camelCase")]
    CompleteAck {
        job_id: String,
    },
    #[serde(rename_all = "camelCase")]
    FailAck {
        job_id: String,
    },
    Error {
        code: WorkerErrorCode,
        message: String,
    },
}

// ---------------------------------------------------------------------------
// WebSocket close codes
//
// Kept as numeric values so they can flow straight into
// `tungstenite::protocol::CloseFrame { code: <u16>, reason: ... }`.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum WsCloseCode {
    Normal = 1000,
    AuthFailed = 4001,
    ProtocolViolation = 4002,
    DuplicateWorker = 4003,
    WorkerDeleted = 4004,
}

impl WsCloseCode {
    /// Maps a `WorkerErrorCode` to its paired close code.  The mapping
    /// must stay 1:1 with `closeCodeForError` in `workerWs.ts`.
    pub fn from_error_code(code: WorkerErrorCode) -> Self {
        match code {
            WorkerErrorCode::AuthFailed => Self::AuthFailed,
            WorkerErrorCode::ProtocolViolation => Self::ProtocolViolation,
            WorkerErrorCode::DuplicateWorker => Self::DuplicateWorker,
            WorkerErrorCode::WorkerDeleted => Self::WorkerDeleted,
            WorkerErrorCode::InternalError => Self::Normal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ImageParams, ModelCliDefaults, ModelEngine};
    use serde_json::json;

    fn synthetic_source() -> ModelSource {
        ModelSource {
            engine: ModelEngine::Synthetic,
            files: vec![],
            cli_defaults: ModelCliDefaults {
                cfg_scale: 1.0,
                steps: 8,
                width: 1024,
                height: 1024,
                sampling_method: None,
                ..Default::default()
            },
        }
    }

    /// Round-trip the `From<JobOfferClaim>` bridge: every wire field
    /// makes it onto the engine-facing `JobClaim`.
    #[test]
    fn job_offer_claim_into_job_claim_preserves_fields() {
        let offer = JobOfferClaim {
            job_id: "j".into(),
            game_id: "g".into(),
            asset_name: "g/x/y".into(),
            model: "m".into(),
            vram_gb_estimate: 1.5,
            task: Task::Image(ImageParams {
                prompt: "hi".into(),
                ext: "png".into(),
                ..Default::default()
            }),
            model_source: synthetic_source(),
        };
        let claim = offer.into_job_claim();
        assert_eq!(claim.job_id, "j");
        assert_eq!(claim.model, "m");
        assert_eq!(claim.vram_gb_estimate, 1.5);
        match claim.task {
            Task::Image(p) => {
                assert_eq!(p.prompt, "hi");
                assert_eq!(p.ext, "png");
            }
            other => panic!("expected image, got {:?}", other.kind()),
        }
        assert!(matches!(claim.model_source.engine, ModelEngine::Synthetic));
    }

    /// An offer JSON without `task` or `modelSource` fails to
    /// deserialise — the worker refuses to invent a fallback.
    #[test]
    fn job_offer_claim_rejects_offers_without_task_or_model_source() {
        let json = json!({
            "jobId": "j",
            "gameId": "g",
            "assetName": "g/x/y",
            "model": "m",
            "vramGbEstimate": 1.0,
        });
        let err = serde_json::from_value::<JobOfferClaim>(json).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("task") || msg.contains("modelSource"),
            "expected missing-required-field error, got: {msg}"
        );
    }
}
