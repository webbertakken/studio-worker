//! Round-trip tests for the WebSocket worker-channel wire format.
//!
//! Each variant is asserted against a literal JSON fixture so that the
//! Rust side never silently drifts from the TS `workerWs.ts` contract.
use serde_json::json;
use studio_worker::types::{JobClaim, LogEntry, Task, TaskKind, WorkerCapabilities};
use studio_worker::ws::types::{
    HelloFrame, JobOfferClaim, WorkerErrorCode, WorkerInbound, WorkerOutbound, WsCloseCode,
};

fn capabilities() -> WorkerCapabilities {
    WorkerCapabilities {
        machine_name: "rig-01".into(),
        username: "webber".into(),
        agent_version: "0.2.0".into(),
        engine: "synthetic".into(),
        vram_total_gb: 24.0,
        vram_threshold_gb: 12.0,
        auto_enabled: true,
        auto_start: false,
        auto_update: true,
        start_minimised: true,
        only_when_idle: false,
        gpu_held_by_others: false,
        user_presence: None,
        supported_models: vec!["synthetic".into(), "sdxl".into()],
        task_kinds: vec![],
        supported_models_per_kind: Default::default(),
        model_engines: vec![],
        machine_id: None,
        task_inputs: Default::default(),
    }
}

fn sample_claim() -> JobOfferClaim {
    use studio_worker::types::{ImageParams, ModelCliDefaults, ModelEngine, ModelSource};
    JobOfferClaim {
        job_id: "job-1".into(),
        game_id: "game-of-elements".into(),
        asset_name: "game-of-elements/creatures/aurora-fox".into(),
        model: "synthetic".into(),
        vram_gb_estimate: 4.0,
        task: Task::Image(ImageParams {
            prompt: "an aurora fox at dusk".into(),
            width: 1024,
            height: 1024,
            ext: "webp".into(),
            ..Default::default()
        }),
        model_source: ModelSource {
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
        },
    }
}

// ---------------------------------------------------------------------------
// Inbound (worker → server)
// ---------------------------------------------------------------------------

#[test]
fn inbound_hello_round_trips() {
    let frame = WorkerInbound::Hello(HelloFrame {
        auth_token: "t0k3n".into(),
        capabilities: capabilities(),
        current_job_id: None,
    });
    let json = serde_json::to_value(&frame).unwrap();
    assert_eq!(json["type"], "hello");
    assert!(json.get("currentJobId").is_none(), "none to name: {json}");
    assert_eq!(json["authToken"], "t0k3n");
    assert_eq!(json["capabilities"]["machineName"], "rig-01");
    let back: WorkerInbound = serde_json::from_value(json).unwrap();
    match back {
        WorkerInbound::Hello(h) => {
            assert_eq!(h.auth_token, "t0k3n");
            assert_eq!(h.capabilities.machine_name, "rig-01");
        }
        other => panic!("expected Hello, got {other:?}"),
    }
}

#[test]
fn inbound_hello_names_the_job_that_outlived_the_last_session() {
    let frame = WorkerInbound::Hello(HelloFrame {
        auth_token: "t0k3n".into(),
        capabilities: capabilities(),
        current_job_id: Some("mesh-1".into()),
    });
    let json = serde_json::to_value(&frame).unwrap();
    assert_eq!(json["currentJobId"], "mesh-1");
}

#[test]
fn inbound_heartbeat_with_current_job_id_round_trips() {
    let json = json!({
        "type": "heartbeat",
        "capabilities": {
            "machineName": "rig-01",
            "username": "webber",
            "agentVersion": "0.2.0",
            "engine": "synthetic",
            "vramTotalGb": 24.0,
            "vramThresholdGb": 12.0,
            "autoEnabled": true,
            "autoStart": false,
            "supportedModels": [],
        },
        "currentJobId": "job-9",
    });
    let parsed: WorkerInbound = serde_json::from_value(json.clone()).unwrap();
    let serialised = serde_json::to_value(&parsed).unwrap();
    assert_eq!(serialised["type"], "heartbeat");
    assert_eq!(serialised["currentJobId"], "job-9");
    match parsed {
        WorkerInbound::Heartbeat { current_job_id, .. } => {
            assert_eq!(current_job_id.as_deref(), Some("job-9"))
        }
        other => panic!("expected Heartbeat, got {other:?}"),
    }
}

#[test]
fn heartbeat_carries_the_settings_and_the_user_presence() {
    let mut caps = capabilities();
    caps.only_when_idle = true;
    caps.user_presence = Some(studio_worker::presence::UserPresence::Idle);
    let frame = WorkerInbound::Heartbeat {
        capabilities: caps,
        current_job_id: None,
    };
    let json = serde_json::to_value(&frame).unwrap();
    let c = &json["capabilities"];
    assert_eq!(c["agentVersion"], "0.2.0");
    assert_eq!(c["autoStart"], false);
    assert_eq!(c["autoUpdate"], true);
    assert_eq!(c["startMinimised"], true);
    assert_eq!(c["onlyWhenIdle"], true);
    assert_eq!(c["userPresence"], "idle");
}

#[test]
fn an_unknown_user_presence_is_left_out() {
    let json = serde_json::to_value(capabilities()).unwrap();
    assert!(json.get("userPresence").is_none(), "{json}");
    assert_eq!(json["onlyWhenIdle"], false);
}

#[test]
fn inbound_heartbeat_without_current_job_id_round_trips() {
    let frame = WorkerInbound::Heartbeat {
        capabilities: capabilities(),
        current_job_id: None,
    };
    let json = serde_json::to_value(&frame).unwrap();
    // Optional + None must serialise as "field absent", not "null".
    assert!(json.get("currentJobId").is_none());
    let back: WorkerInbound = serde_json::from_value(json).unwrap();
    match back {
        WorkerInbound::Heartbeat { current_job_id, .. } => assert!(current_job_id.is_none()),
        other => panic!("expected Heartbeat, got {other:?}"),
    }
}

#[test]
fn inbound_heartbeat_with_explicit_null_current_job_id_parses() {
    let json = json!({
        "type": "heartbeat",
        "capabilities": capabilities_json(),
        "currentJobId": null,
    });
    let parsed: WorkerInbound = serde_json::from_value(json).unwrap();
    match parsed {
        WorkerInbound::Heartbeat { current_job_id, .. } => assert!(current_job_id.is_none()),
        other => panic!("expected Heartbeat, got {other:?}"),
    }
}

#[test]
fn inbound_accept_round_trips() {
    let json = json!({ "type": "accept", "jobId": "job-1" });
    let parsed: WorkerInbound = serde_json::from_value(json.clone()).unwrap();
    match parsed {
        WorkerInbound::Accept { ref job_id } => assert_eq!(job_id, "job-1"),
        ref other => panic!("expected Accept, got {other:?}"),
    }
    let back = serde_json::to_value(&parsed).unwrap();
    assert_eq!(back, json);
}

#[test]
fn inbound_reject_round_trips() {
    // Legacy shape without a code must keep round-tripping unchanged.
    let json = json!({ "type": "reject", "jobId": "job-1", "reason": "model unloaded" });
    let parsed: WorkerInbound = serde_json::from_value(json.clone()).unwrap();
    match parsed {
        WorkerInbound::Reject {
            ref job_id,
            ref reason,
            code,
        } => {
            assert_eq!(job_id, "job-1");
            assert_eq!(reason, "model unloaded");
            assert_eq!(code, None);
        }
        ref other => panic!("expected Reject, got {other:?}"),
    }
    let back = serde_json::to_value(&parsed).unwrap();
    assert_eq!(back, json);
}

#[test]
fn inbound_reject_carries_a_structured_code() {
    // The structured `code` lets the studio classify transient rejects
    // (busy / paused) without regex-matching the free-text reason —
    // mirrored in `parseInbound.ts` + `isTransientReject`.
    let json = json!({
        "type": "reject",
        "jobId": "job-1",
        "reason": "worker paused by operator",
        "code": "paused",
    });
    let parsed: WorkerInbound = serde_json::from_value(json.clone()).unwrap();
    match parsed {
        WorkerInbound::Reject { code, .. } => {
            assert_eq!(code, Some(studio_worker::ws::types::RejectCode::Paused));
        }
        ref other => panic!("expected Reject, got {other:?}"),
    }
    let back = serde_json::to_value(&parsed).unwrap();
    assert_eq!(back, json);
    assert_eq!(back["code"], "paused");

    let busy: WorkerInbound = serde_json::from_value(json!({
        "type": "reject", "jobId": "j", "reason": "r", "code": "busy",
    }))
    .unwrap();
    match busy {
        WorkerInbound::Reject { code, .. } => {
            assert_eq!(code, Some(studio_worker::ws::types::RejectCode::Busy));
        }
        ref other => panic!("expected Reject, got {other:?}"),
    }
}

#[test]
fn inbound_complete_json_round_trips_with_prompt() {
    let json = json!({
        "type": "completeJson",
        "jobId": "job-1",
        "result": { "role": "assistant", "content": "hi" },
        "prompt": "the final prompt",
    });
    let parsed: WorkerInbound = serde_json::from_value(json.clone()).unwrap();
    match parsed {
        WorkerInbound::CompleteJson {
            ref job_id,
            ref result,
            ref prompt,
        } => {
            assert_eq!(job_id, "job-1");
            assert_eq!(result["content"], "hi");
            assert_eq!(prompt.as_deref(), Some("the final prompt"));
        }
        ref other => panic!("expected CompleteJson, got {other:?}"),
    }
    let back = serde_json::to_value(&parsed).unwrap();
    assert_eq!(back, json);
}

#[test]
fn inbound_complete_json_without_prompt_omits_the_field() {
    let frame = WorkerInbound::CompleteJson {
        job_id: "job-2".into(),
        result: json!([{"text": "a"}, {"text": "b"}]),
        prompt: None,
    };
    let json = serde_json::to_value(&frame).unwrap();
    assert!(json.get("prompt").is_none());
    assert!(json["result"].is_array());
}

#[test]
fn inbound_fail_round_trips() {
    let json = json!({
        "type": "fail",
        "jobId": "job-1",
        "error": "oom",
        "retryable": true,
    });
    let parsed: WorkerInbound = serde_json::from_value(json.clone()).unwrap();
    match parsed {
        WorkerInbound::Fail {
            ref job_id,
            ref error,
            retryable,
        } => {
            assert_eq!(job_id, "job-1");
            assert_eq!(error, "oom");
            assert!(retryable);
        }
        ref other => panic!("expected Fail, got {other:?}"),
    }
    let back = serde_json::to_value(&parsed).unwrap();
    assert_eq!(back, json);
}

#[test]
fn inbound_log_batch_round_trips() {
    let entry = LogEntry {
        ts: "2026-05-25T12:00:00Z".into(),
        level: "info".into(),
        category: "engine".into(),
        message: "starting dispatch".into(),
        job_id: Some("job-1".into()),
    };
    let frame = WorkerInbound::LogBatch {
        entries: vec![entry.clone()],
    };
    let json = serde_json::to_value(&frame).unwrap();
    assert_eq!(json["type"], "logBatch");
    assert_eq!(json["entries"][0]["category"], "engine");
    let back: WorkerInbound = serde_json::from_value(json).unwrap();
    match back {
        WorkerInbound::LogBatch { entries } => {
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].message, "starting dispatch");
        }
        other => panic!("expected LogBatch, got {other:?}"),
    }
}

#[test]
fn inbound_log_batch_empty_round_trips() {
    let frame = WorkerInbound::LogBatch { entries: vec![] };
    let json = serde_json::to_value(&frame).unwrap();
    assert_eq!(json["entries"].as_array().unwrap().len(), 0);
}

#[test]
fn inbound_ready_for_more_round_trips() {
    let json = json!({ "type": "readyForMore" });
    let parsed: WorkerInbound = serde_json::from_value(json.clone()).unwrap();
    assert!(matches!(parsed, WorkerInbound::ReadyForMore));
    let back = serde_json::to_value(&parsed).unwrap();
    assert_eq!(back, json);
}

#[test]
fn inbound_unknown_type_fails_to_parse() {
    let json = json!({ "type": "totallyMadeUp", "jobId": "j" });
    let err = serde_json::from_value::<WorkerInbound>(json).unwrap_err();
    assert!(err.to_string().contains("totallyMadeUp"));
}

// ---------------------------------------------------------------------------
// Outbound (server → worker)
// ---------------------------------------------------------------------------

#[test]
fn outbound_welcome_round_trips() {
    let json = json!({
        "type": "welcome",
        "workerId": "w-1",
        "serverTime": "2026-05-25T12:00:00Z",
    });
    let parsed: WorkerOutbound = serde_json::from_value(json.clone()).unwrap();
    match parsed {
        WorkerOutbound::Welcome {
            ref worker_id,
            ref server_time,
            ref contribution,
            ref canonical_url,
            ref current_job_id,
            ref accepts,
        } => {
            assert_eq!(worker_id, "w-1");
            assert_eq!(server_time, "2026-05-25T12:00:00Z");
            assert_eq!(*contribution, None, "an older studio sends none");
            assert_eq!(*canonical_url, None, "an older studio announces nothing");
            assert_eq!(*current_job_id, None, "an older studio gives no job back");
            assert!(
                accepts.is_empty(),
                "an older studio takes no optional frame"
            );
        }
        ref other => panic!("expected Welcome, got {other:?}"),
    }
    let back = serde_json::to_value(&parsed).unwrap();
    assert_eq!(back, json);
}

#[test]
fn outbound_welcome_reads_the_announced_studio() {
    let json = json!({
        "type": "welcome",
        "workerId": "w-1",
        "serverTime": "2026-12-12T12:00:00Z",
        "canonicalUrl": "https://studio.takken.io",
    });
    let parsed: WorkerOutbound = serde_json::from_value(json.clone()).unwrap();
    match parsed {
        WorkerOutbound::Welcome {
            ref canonical_url, ..
        } => assert_eq!(canonical_url.as_deref(), Some("https://studio.takken.io")),
        ref other => panic!("expected Welcome, got {other:?}"),
    }
    assert_eq!(serde_json::to_value(&parsed).unwrap(), json);
}

#[test]
fn outbound_welcome_names_the_job_the_studio_gave_back() {
    let welcome = |job: serde_json::Value| {
        let json = json!({
            "type": "welcome", "workerId": "w-1", "serverTime": "now", "currentJobId": job,
        });
        match serde_json::from_value(json).unwrap() {
            WorkerOutbound::Welcome { current_job_id, .. } => current_job_id,
            other => panic!("expected Welcome, got {other:?}"),
        }
    };
    assert_eq!(welcome(json!("mesh-1")).as_deref(), Some("mesh-1"));
    assert_eq!(welcome(json!(null)), None);
}

#[test]
fn outbound_welcome_names_the_optional_frames_its_studio_takes() {
    let json = json!({
        "type": "welcome",
        "workerId": "w-1",
        "serverTime": "2026-12-21T12:00:00Z",
        "accepts": ["progress"],
    });
    let parsed: WorkerOutbound = serde_json::from_value(json.clone()).unwrap();
    match parsed {
        WorkerOutbound::Welcome { ref accepts, .. } => {
            assert_eq!(accepts, &[studio_worker::ws::types::PROGRESS_FRAME])
        }
        ref other => panic!("expected Welcome, got {other:?}"),
    }
    assert_eq!(serde_json::to_value(&parsed).unwrap(), json);
}

#[test]
fn inbound_progress_names_the_stage_a_job_entered() {
    let frame = WorkerInbound::Progress {
        job_id: "job-1".into(),
        stage: "refine".into(),
        step: 2,
        steps: 3,
    };
    let json = serde_json::to_value(&frame).unwrap();
    assert_eq!(
        json,
        json!({ "type": "progress", "jobId": "job-1", "stage": "refine", "step": 2, "steps": 3 })
    );
    let back: WorkerInbound = serde_json::from_value(json).unwrap();
    assert!(matches!(
        back,
        WorkerInbound::Progress {
            step: 2,
            steps: 3,
            ..
        }
    ));
}

#[test]
fn a_mesh_task_carries_its_model_options() {
    let json = json!({
        "kind": "mesh",
        "imageUrl": "https://studio.test/input.png",
        "seed": 7,
        "ext": "glb",
        "options": { "refine": false, "refine_steps": 12, "triangles": 200000 },
    });
    let task: studio_worker::types::Task = serde_json::from_value(json.clone()).unwrap();
    let studio_worker::types::Task::Mesh(ref params) = task else {
        panic!("expected a mesh task")
    };
    assert_eq!(params.options["refine"], json!(false));
    assert_eq!(serde_json::to_value(&task).unwrap(), json);
    let plain =
        json!({ "kind": "mesh", "imageUrl": "https://studio.test/input.png", "ext": "glb" });
    let task: studio_worker::types::Task = serde_json::from_value(plain).unwrap();
    assert!(!serde_json::to_value(&task)
        .unwrap()
        .as_object()
        .unwrap()
        .contains_key("options"));
}

#[test]
fn outbound_offer_round_trips() {
    let synth_source = json!({
        "engine": "synthetic",
        "files": [],
        "cliDefaults": {
            "cfgScale": 1.0,
            "steps": 8,
            "width": 1024,
            "height": 1024,
        },
    });
    let claim_json = json!({
        "jobId": "job-1",
        "gameId": "game-of-elements",
        "assetName": "game-of-elements/creatures/aurora-fox",
        "model": "synthetic-image",
        "vramGbEstimate": 4.0,
        "task": {
            "kind": "image",
            "prompt": "an aurora fox at dusk",
            "width": 1024,
            "height": 1024,
            "ext": "webp",
        },
        "modelSource": synth_source,
    });
    let json = json!({ "type": "offer", "claim": claim_json });
    let parsed: WorkerOutbound = serde_json::from_value(json).unwrap();
    match parsed {
        WorkerOutbound::Offer { ref claim } => {
            assert_eq!(claim.job_id, "job-1");
            match &claim.task {
                Task::Image(p) => {
                    assert_eq!(p.ext, "webp");
                    assert_eq!(p.prompt, "an aurora fox at dusk");
                }
                other => panic!("expected image task, got {:?}", other.kind()),
            }
        }
        ref other => panic!("expected Offer, got {other:?}"),
    }
}

#[test]
fn outbound_offer_carrying_a_multimodal_task_round_trips() {
    let synth_source = json!({
        "engine": "synthetic",
        "files": [],
        "cliDefaults": {
            "cfgScale": 1.0,
            "steps": 8,
            "width": 1024,
            "height": 1024,
        },
    });
    let claim_json = json!({
        "jobId": "job-7",
        "gameId": "game-of-elements",
        "assetName": "game-of-elements/dialogue/elder-line",
        "model": "smol-llm",
        "vramGbEstimate": 6.0,
        "task": {
            "kind": "llm",
            "messages": [{ "role": "user", "content": "hi" }],
            "maxTokens": 32,
            "temperature": 0.5,
        },
        "modelSource": synth_source,
    });
    let json = json!({ "type": "offer", "claim": claim_json });
    let parsed: WorkerOutbound = serde_json::from_value(json).unwrap();
    match parsed {
        WorkerOutbound::Offer { claim } => {
            assert_eq!(claim.job_id, "job-7");
            assert!(matches!(claim.task, Task::Llm(_)));
        }
        other => panic!("expected Offer with task, got {other:?}"),
    }
}

#[test]
fn outbound_offer_without_task_or_model_source_fails_to_deserialise() {
    let json = json!({
        "type": "offer",
        "claim": {
            "jobId": "job-no-task",
            "gameId": "g",
            "assetName": "g/x/y",
            "model": "flux1-dev",
            "vramGbEstimate": 12.0,
        },
    });
    let err = serde_json::from_value::<WorkerOutbound>(json).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("task") || msg.contains("modelSource"),
        "expected missing-required-field error, got: {msg}"
    );
}

#[test]
fn outbound_heartbeat_ack_round_trips() {
    let json = json!({ "type": "heartbeatAck" });
    let parsed: WorkerOutbound = serde_json::from_value(json.clone()).unwrap();
    assert!(matches!(parsed, WorkerOutbound::HeartbeatAck));
    assert_eq!(serde_json::to_value(&parsed).unwrap(), json);
}

#[test]
fn outbound_complete_ack_round_trips() {
    let json = json!({ "type": "completeAck", "jobId": "job-1" });
    let parsed: WorkerOutbound = serde_json::from_value(json.clone()).unwrap();
    match parsed {
        WorkerOutbound::CompleteAck { ref job_id } => assert_eq!(job_id, "job-1"),
        ref other => panic!("expected CompleteAck, got {other:?}"),
    }
    assert_eq!(serde_json::to_value(&parsed).unwrap(), json);
}

#[test]
fn outbound_fail_ack_round_trips() {
    let json = json!({ "type": "failAck", "jobId": "job-1" });
    let parsed: WorkerOutbound = serde_json::from_value(json.clone()).unwrap();
    match parsed {
        WorkerOutbound::FailAck { ref job_id } => assert_eq!(job_id, "job-1"),
        ref other => panic!("expected FailAck, got {other:?}"),
    }
    assert_eq!(serde_json::to_value(&parsed).unwrap(), json);
}

#[test]
fn outbound_error_round_trips_every_code() {
    for code in [
        WorkerErrorCode::AuthFailed,
        WorkerErrorCode::ProtocolViolation,
        WorkerErrorCode::DuplicateWorker,
        WorkerErrorCode::WorkerDeleted,
        WorkerErrorCode::InternalError,
    ] {
        let frame = WorkerOutbound::Error {
            code,
            message: "kaboom".into(),
        };
        let json = serde_json::to_value(&frame).unwrap();
        assert_eq!(json["type"], "error");
        assert_eq!(json["message"], "kaboom");
        let back: WorkerOutbound = serde_json::from_value(json).unwrap();
        match back {
            WorkerOutbound::Error { code: c, .. } => assert_eq!(c, code),
            other => panic!("expected Error, got {other:?}"),
        }
    }
}

// Confirm the wire string matches the TS contract for every code.
#[test]
fn outbound_error_codes_use_snake_case_wire_strings() {
    let pairs = [
        (WorkerErrorCode::AuthFailed, "auth_failed"),
        (WorkerErrorCode::ProtocolViolation, "protocol_violation"),
        (WorkerErrorCode::DuplicateWorker, "duplicate_worker"),
        (WorkerErrorCode::WorkerDeleted, "worker_deleted"),
        (WorkerErrorCode::InternalError, "internal_error"),
    ];
    for (code, wire) in pairs {
        let s = serde_json::to_value(code).unwrap();
        assert_eq!(s.as_str(), Some(wire), "wire mismatch for {code:?}");
    }
}

#[test]
fn outbound_unknown_type_fails_to_parse() {
    let json = json!({ "type": "wat" });
    let err = serde_json::from_value::<WorkerOutbound>(json).unwrap_err();
    assert!(err.to_string().contains("wat"));
}

// ---------------------------------------------------------------------------
// Close codes
// ---------------------------------------------------------------------------

#[test]
fn close_code_numeric_values_match_the_ts_contract() {
    assert_eq!(WsCloseCode::Normal as u16, 1000);
    assert_eq!(WsCloseCode::AuthFailed as u16, 4001);
    assert_eq!(WsCloseCode::ProtocolViolation as u16, 4002);
    assert_eq!(WsCloseCode::DuplicateWorker as u16, 4003);
    assert_eq!(WsCloseCode::WorkerDeleted as u16, 4004);
}

#[test]
fn close_code_for_error_maps_every_variant() {
    let pairs = [
        (WorkerErrorCode::AuthFailed, WsCloseCode::AuthFailed),
        (
            WorkerErrorCode::ProtocolViolation,
            WsCloseCode::ProtocolViolation,
        ),
        (
            WorkerErrorCode::DuplicateWorker,
            WsCloseCode::DuplicateWorker,
        ),
        (WorkerErrorCode::WorkerDeleted, WsCloseCode::WorkerDeleted),
        (WorkerErrorCode::InternalError, WsCloseCode::Normal),
    ];
    for (err, expected) in pairs {
        assert_eq!(
            WsCloseCode::from_error_code(err) as u16,
            expected as u16,
            "wrong close code for {err:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn capabilities_json() -> serde_json::Value {
    json!({
        "machineName": "rig-01",
        "username": "webber",
        "agentVersion": "0.2.0",
        "engine": "synthetic",
        "vramTotalGb": 24.0,
        "vramThresholdGb": 12.0,
        "autoEnabled": true,
        "autoStart": false,
        "supportedModels": [],
    })
}

#[test]
fn _example_helpers_compile() {
    let _ = capabilities();
    let _ = sample_claim();
    let _ = capabilities_json();
}

// Touch a function from the import surface so unused-import warnings
// from the helpers are quiet.
#[allow(dead_code)]
fn _unused_helper_touch(c: &JobClaim) -> &str {
    &c.asset_name
}

#[test]
fn inbound_reject_carries_the_model_switched_off_code() {
    let json = json!({
        "type": "reject", "jobId": "j", "reason": "not switched on", "code": "model_switched_off",
    });
    let parsed: WorkerInbound = serde_json::from_value(json.clone()).unwrap();
    match parsed {
        WorkerInbound::Reject { code, .. } => assert_eq!(
            code,
            Some(studio_worker::ws::types::RejectCode::ModelSwitchedOff)
        ),
        ref other => panic!("expected Reject, got {other:?}"),
    }
    assert_eq!(serde_json::to_value(&parsed).unwrap(), json);
}

#[test]
fn inbound_reject_carries_the_insufficient_memory_code() {
    let json = json!({
        "type": "reject", "jobId": "j", "reason": "insufficient memory", "code": "insufficient_memory",
    });
    let parsed: WorkerInbound = serde_json::from_value(json.clone()).unwrap();
    match parsed {
        WorkerInbound::Reject { code, .. } => assert_eq!(
            code,
            Some(studio_worker::ws::types::RejectCode::InsufficientMemory)
        ),
        ref other => panic!("expected Reject, got {other:?}"),
    }
    assert_eq!(serde_json::to_value(&parsed).unwrap(), json);
}

/// The studio offers a job only to a worker that names its model source's engine
/// (worker-pool.md, "Dispatch"): the key is `modelEngines`, the values the TS `WorkerModelEngine`.
#[test]
fn hello_names_the_model_engines_in_the_studio_spelling() {
    use studio_worker::types::ModelEngine;
    let mut caps = capabilities();
    caps.model_engines = vec![ModelEngine::SdCpp, ModelEngine::LlamaCpp];
    let json = serde_json::to_value(&caps).unwrap();
    assert_eq!(json["modelEngines"], json!(["sd-cpp", "llama-cpp"]));
    let back: WorkerCapabilities = serde_json::from_value(json).unwrap();
    assert_eq!(
        back.model_engines,
        vec![ModelEngine::SdCpp, ModelEngine::LlamaCpp]
    );
}

#[test]
fn outbound_welcome_carries_the_studio_contribution() {
    let json = json!({
        "type": "welcome",
        "workerId": "w-1",
        "serverTime": "2026-05-25T12:00:00Z",
        "contribution": {
            "total": { "image": 1204, "llm": 80 },
            "since": "2026-05-12",
            "days": { "2026-05-12": { "image": 4 } },
        },
    });
    let parsed: WorkerOutbound = serde_json::from_value(json.clone()).unwrap();
    let WorkerOutbound::Welcome { contribution, .. } = &parsed else {
        panic!("expected Welcome, got {parsed:?}");
    };
    let contribution = contribution.as_ref().expect("contribution");
    assert_eq!(contribution.total["image"], 1204);
    assert_eq!(contribution.days.values().next().unwrap()["image"], 4);
    assert_eq!(
        contribution.since,
        chrono::NaiveDate::from_ymd_opt(2026, 5, 12)
    );
    assert_eq!(serde_json::to_value(&parsed).unwrap(), json);
}

#[test]
fn capabilities_name_the_optional_inputs_of_the_kinds_that_have_one() {
    let mut caps = capabilities();
    assert!(serde_json::to_value(&caps)
        .unwrap()
        .get("taskInputs")
        .is_none());
    caps.task_inputs = studio_worker::types::task_inputs(&[TaskKind::Image, TaskKind::Sound]);
    let wire = serde_json::to_value(&caps).unwrap();
    assert_eq!(
        wire["taskInputs"],
        serde_json::json!({ "sound": ["initAudioUrl"] })
    );
}

#[test]
fn capabilities_carry_the_machine_id_only_when_known() {
    let mut caps = capabilities();
    assert!(serde_json::to_value(&caps)
        .unwrap()
        .get("machineId")
        .is_none());
    caps.machine_id = Some("0123456789abcdef0123456789abcdef".into());
    assert_eq!(
        serde_json::to_value(&caps).unwrap()["machineId"],
        "0123456789abcdef0123456789abcdef"
    );
}
