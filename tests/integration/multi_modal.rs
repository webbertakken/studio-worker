//! Exercise every TaskKind end-to-end through the synthetic engine and
//! verify the wire format (kind → dispatch → result) is internally
//! consistent.  All tests are GPU-free and run on free-tier CI.

use std::io::Cursor;
use studio_worker::config::Config;
use studio_worker::engine;
use studio_worker::types::*;

fn synth_engine() -> Box<dyn engine::Engine> {
    let cfg = Config::default();
    engine::build(&cfg).expect("synthetic engine should build")
}

#[test]
fn dispatch_image_round_trips_through_webp_decoder() {
    let task = Task::Image(ImageParams {
        prompt: "a stone golem".into(),
        width: 512,
        height: 512,
        steps: 20,
        ext: "webp".into(),
        ..Default::default()
    });
    let res = synth_engine().dispatch("synthetic", task).unwrap();
    let (bytes, ext) = match res {
        TaskResult::Image { bytes, ext } => (bytes, ext),
        _ => panic!("expected image"),
    };
    assert_eq!(ext, "webp");
    let img = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .unwrap()
        .decode()
        .expect("real WebP");
    assert_eq!(img.width(), 512);
    assert_eq!(img.height(), 512);
}

#[test]
fn dispatch_llm_returns_chat_completion_shape() {
    let task = Task::Llm(LlmParams {
        messages: vec![ChatMessage {
            role: "user".into(),
            content: "two plus two".into(),
        }],
        max_tokens: 32,
        temperature: 0.5,
        ..Default::default()
    });
    let res = synth_engine().dispatch("synthetic-llm", task).unwrap();
    let json = match res {
        TaskResult::Llm { json } => json,
        _ => panic!("expected llm"),
    };
    assert_eq!(json["object"], "chat.completion");
    let content = json["choices"][0]["message"]["content"].as_str().unwrap();
    assert!(content.starts_with("[synthetic]"));
}

#[test]
fn dispatch_stt_returns_whisper_shape() {
    let task = Task::AudioStt(AudioSttParams {
        input_url: "https://example.com/clip.wav".into(),
        language: Some("nl".into()),
        ..Default::default()
    });
    let res = synth_engine().dispatch("synthetic-stt", task).unwrap();
    let json = match res {
        TaskResult::AudioStt { json } => json,
        _ => panic!("expected stt"),
    };
    assert_eq!(json["language"], "nl");
    assert!(json["text"].as_str().unwrap().starts_with("[synthetic]"));
}

#[test]
fn dispatch_tts_round_trips_through_wav_decoder() {
    let task = Task::AudioTts(AudioTtsParams {
        text: "hello cruel world".into(),
        voice: "default".into(),
        ext: "wav".into(),
        ..Default::default()
    });
    let res = synth_engine().dispatch("synthetic-tts", task).unwrap();
    let (bytes, ext) = match res {
        TaskResult::AudioTts { bytes, ext } => (bytes, ext),
        _ => panic!("expected tts"),
    };
    assert_eq!(ext, "wav");
    // RIFF header
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    let reader = hound::WavReader::new(Cursor::new(bytes)).expect("real WAV");
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, 22_050);
    assert_eq!(spec.channels, 1);
    assert_eq!(spec.bits_per_sample, 16);
}

#[test]
fn dispatch_video_emits_decodable_bytes() {
    let task = Task::Video(VideoParams {
        prompt: "a tiny dragon flapping wings".into(),
        seconds: 2.0,
        width: 256,
        height: 256,
        ext: "mp4".into(),
        ..Default::default()
    });
    let res = synth_engine().dispatch("synthetic-video", task).unwrap();
    let (bytes, ext) = match res {
        TaskResult::Video { bytes, ext } => (bytes, ext),
        _ => panic!("expected video"),
    };
    // Synthetic video downgrades to WebP (no built-in H.264 encoder); the
    // bytes are still real, decodable image bytes.
    assert_eq!(ext, "webp");
    let img = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .unwrap()
        .decode()
        .expect("real WebP");
    assert!(img.width() > 0);
}

#[test]
fn mesh_params_read_the_studios_wire_shape_with_defaults() {
    let task: Task = serde_json::from_value(serde_json::json!({
        "kind": "mesh",
        "imageUrl": "https://studio.invalid/playground/api/run-input/r-1/picture",
    }))
    .unwrap();
    let Task::Mesh(p) = &task else {
        panic!("expected mesh")
    };
    assert_eq!(
        p.image_url,
        "https://studio.invalid/playground/api/run-input/r-1/picture"
    );
    assert_eq!(p.seed, None);
    assert_eq!(p.ext, "glb");
    assert_eq!(task.kind(), TaskKind::Mesh);
    let wire = serde_json::to_value(&task).unwrap();
    assert_eq!(wire["kind"], "mesh");
    assert_eq!(wire["imageUrl"], p.image_url.as_str());
}

#[test]
fn svg_params_read_the_studios_wire_shape_with_defaults() {
    let task: Task = serde_json::from_value(serde_json::json!({
        "kind": "svg",
        "imageUrl": "https://studio.invalid/playground/api/run-input/r-2/picture",
    }))
    .unwrap();
    let Task::Svg(p) = &task else {
        panic!("expected svg")
    };
    assert_eq!(
        p.image_url,
        "https://studio.invalid/playground/api/run-input/r-2/picture"
    );
    assert_eq!(p.temperature, None);
    assert_eq!(p.ext, "svg");
    assert_eq!(task.kind(), TaskKind::Svg);
    let wire = serde_json::to_value(&task).unwrap();
    assert_eq!(wire["kind"], "svg");
    assert_eq!(wire["imageUrl"], p.image_url.as_str());
}

#[test]
fn svg_params_read_a_temperature() {
    let task: Task = serde_json::from_value(serde_json::json!({
        "kind": "svg",
        "imageUrl": "data:,",
        "temperature": 0.6,
        "ext": "svg",
    }))
    .unwrap();
    let Task::Svg(p) = task else {
        panic!("expected svg")
    };
    assert_eq!(p.temperature, Some(0.6));
}

#[test]
fn sound_params_read_the_wire_shape_with_defaults() {
    let task: Task = serde_json::from_value(serde_json::json!({
        "kind": "sound",
        "prompt": "a diesel truck engine idling",
    }))
    .unwrap();
    let Task::Sound(p) = &task else {
        panic!("expected sound")
    };
    assert_eq!(p.prompt, "a diesel truck engine idling");
    assert_eq!(p.seconds, 5.0);
    assert_eq!(p.seed, None);
    assert!(!p.looped);
    assert_eq!(p.ext, "wav");
    assert_eq!(task.kind(), TaskKind::Sound);

    let full: Task = serde_json::from_value(serde_json::json!({
        "kind": "sound", "prompt": "a horn", "seconds": 2.5, "seed": 42, "loop": true, "ext": "wav",
    }))
    .unwrap();
    let wire = serde_json::to_value(&full).unwrap();
    assert_eq!(wire["kind"], "sound");
    assert_eq!(wire["seconds"], 2.5);
    assert_eq!(wire["seed"], 42);
    assert_eq!(wire["loop"], true);
    assert!(wire.get("initAudioUrl").is_none() && wire.get("denoise").is_none());

    let varied: Task = serde_json::from_value(serde_json::json!({
        "kind": "sound", "prompt": "a horn", "initAudioUrl": "https://studio.example/a.wav", "denoise": 0.25,
    }))
    .unwrap();
    let Task::Sound(p) = &varied else {
        panic!("expected sound")
    };
    assert_eq!(
        p.init_audio_url.as_deref(),
        Some("https://studio.example/a.wav")
    );
    assert_eq!(p.denoise, Some(0.25));
}

#[test]
fn sound_is_a_studio_kind_behind_the_operators_switch() {
    assert_eq!(TaskKind::Sound.as_str(), "sound");
    assert_eq!(serde_json::to_value(TaskKind::Sound).unwrap(), "sound");
    assert!(TaskKind::ALL.contains(&TaskKind::Sound));
    assert!(TaskKind::STUDIO.contains(&TaskKind::Sound));
    assert!(TaskKind::Sound.needs_operator_switch());
    assert!(TaskKind::STUDIO
        .iter()
        .all(|k| matches!(k, TaskKind::Sound | TaskKind::Music) || !k.needs_operator_switch()));
    assert_eq!(
        TaskResult::Sound {
            bytes: vec![1],
            ext: "wav".into()
        }
        .kind(),
        TaskKind::Sound
    );
}

#[test]
fn music_params_read_the_wire_shape_with_defaults() {
    let task: Task = serde_json::from_value(serde_json::json!({
        "kind": "music",
        "caption": "warm jazz piano, brushed drums",
    }))
    .unwrap();
    let Task::Music(p) = &task else {
        panic!("expected music")
    };
    assert_eq!(p.caption, "warm jazz piano, brushed drums");
    assert_eq!(p.lyrics, "");
    assert_eq!(p.duration, None);
    assert!(!p.abc);
    assert_eq!(p.ext, "mp3");
    assert_eq!(task.kind(), TaskKind::Music);

    let wire = serde_json::json!({
        "kind": "music", "caption": "synth pop", "lyrics": "[Verse]\nneon", "duration": 150.0,
        "seed": 42, "abc": true, "score": "X:1\nK:C\nC|", "bpm": 118, "keyscale": "A major",
        "timesignature": 4,
        "sampling": { "music": { "temperature": 0.9, "topK": 80, "topP": 0.95, "penalty": 1.2, "window": 50 } },
        "sampler": "euler16", "steps": 20, "cfgScale": 1.5, "ext": "flac",
    });
    let full: Task = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&full).unwrap(), wire);
}

#[test]
fn music_is_a_studio_kind_behind_the_operators_switch() {
    assert_eq!(TaskKind::Music.as_str(), "music");
    assert_eq!(serde_json::to_value(TaskKind::Music).unwrap(), "music");
    assert!(TaskKind::ALL.contains(&TaskKind::Music));
    assert!(TaskKind::STUDIO.contains(&TaskKind::Music));
    assert!(TaskKind::Music.needs_operator_switch());
    assert_eq!(
        serde_json::to_value(ModelEngine::AceMusic).unwrap(),
        "ace-music"
    );
    assert_eq!(ModelEngine::AceMusic.backend(), "acemusic");
}

#[test]
fn dispatch_music_answers_a_song_and_its_plan() {
    let task = Task::Music(MusicParams {
        caption: "warm jazz piano".into(),
        duration: Some(1.5),
        seed: Some(3),
        ext: "mp3".into(),
        ..Default::default()
    });
    let res = synth_engine().dispatch("synthetic-music", task).unwrap();
    let TaskResult::Music { bytes, ext, meta } = res else {
        panic!("expected music")
    };
    assert_eq!(ext, "wav");
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(meta["seed"], 3);
    assert_eq!(meta["seconds"], 1.5);
}

#[test]
fn capabilities_flat_models_returns_all_kinds_flattened() {
    let engine = synth_engine();
    let caps = engine.capabilities();
    let flat = caps.flat_models();
    assert!(!flat.is_empty());
    assert!(flat.iter().any(|m| m == "synthetic"));
}

#[test]
fn capabilities_kinds_lists_each_advertised_kind() {
    let engine = synth_engine();
    let caps = engine.capabilities();
    assert!(caps.kinds().contains(&TaskKind::Sound));
    assert_eq!(
        caps.only(&TaskKind::STUDIO).kinds(),
        TaskKind::STUDIO.to_vec()
    );
}

#[test]
fn capabilities_supports_returns_false_for_unknown_model() {
    let engine = synth_engine();
    let caps = engine.capabilities();
    assert!(!caps.supports(TaskKind::Image, "definitely-not-a-model"));
}

#[test]
fn capabilities_supports_returns_false_for_unsupported_model() {
    let engine = synth_engine();
    let caps = engine.capabilities();
    assert!(!caps.supports(TaskKind::Llm, "definitely-not-a-model"));
}

#[test]
fn build_returns_a_multi_engine_named_multi() {
    let engine = synth_engine();
    // `engine::build` always wraps the available backends in a
    // MultiEngine, even when only synthetic is compiled in.
    assert_eq!(engine.name(), "multi");
}

#[test]
fn capabilities_advertise_every_kind() {
    let engine = synth_engine();
    let caps = engine.capabilities();
    for kind in TaskKind::STUDIO {
        assert!(
            caps.supported_models_per_kind.contains_key(&kind),
            "{} advertised",
            kind.as_str()
        );
    }
}

#[test]
fn task_kind_matches_for_every_variant() {
    assert_eq!(
        Task::Image(ImageParams {
            prompt: "x".into(),
            width: 1,
            height: 1,
            steps: 1,
            ext: "webp".into(),
            ..Default::default()
        })
        .kind(),
        TaskKind::Image
    );
    assert_eq!(
        Task::Llm(LlmParams {
            messages: vec![],
            max_tokens: 1,
            temperature: 0.0,
            ..Default::default()
        })
        .kind(),
        TaskKind::Llm
    );
    assert_eq!(
        Task::AudioStt(AudioSttParams {
            input_url: "http://x".into(),
            language: None,
            ..Default::default()
        })
        .kind(),
        TaskKind::AudioStt
    );
    assert_eq!(
        Task::AudioTts(AudioTtsParams {
            text: "x".into(),
            voice: "v".into(),
            ext: "wav".into(),
            ..Default::default()
        })
        .kind(),
        TaskKind::AudioTts
    );
    assert_eq!(
        Task::Video(VideoParams {
            prompt: "x".into(),
            seconds: 1.0,
            width: 256,
            height: 256,
            ext: "mp4".into(),
            ..Default::default()
        })
        .kind(),
        TaskKind::Video
    );
}

#[test]
fn task_result_kind_matches_for_every_variant() {
    let cases = [
        (
            TaskResult::Image {
                bytes: vec![1],
                ext: "webp".into(),
            },
            TaskKind::Image,
        ),
        (
            TaskResult::Llm {
                json: serde_json::json!({}),
            },
            TaskKind::Llm,
        ),
        (
            TaskResult::AudioStt {
                json: serde_json::json!({}),
            },
            TaskKind::AudioStt,
        ),
        (
            TaskResult::AudioTts {
                bytes: vec![1],
                ext: "wav".into(),
            },
            TaskKind::AudioTts,
        ),
        (
            TaskResult::Video {
                bytes: vec![1],
                ext: "mp4".into(),
            },
            TaskKind::Video,
        ),
        (
            TaskResult::Mesh {
                bytes: vec![1],
                ext: "glb".into(),
            },
            TaskKind::Mesh,
        ),
        (
            TaskResult::Svg {
                bytes: vec![1],
                ext: "svg".into(),
            },
            TaskKind::Svg,
        ),
        (
            TaskResult::ModelConvert {
                bytes: vec![1],
                ext: "onnx".into(),
                report: serde_json::json!({}),
            },
            TaskKind::ModelConvert,
        ),
    ];
    for (r, expected) in cases {
        assert_eq!(r.kind(), expected);
    }
}

#[test]
fn task_kind_as_str_round_trips_with_serde() {
    assert_eq!(TaskKind::Image.as_str(), "image");
    assert_eq!(TaskKind::Llm.as_str(), "llm");
    assert_eq!(TaskKind::AudioStt.as_str(), "audio_stt");
    assert_eq!(TaskKind::AudioTts.as_str(), "audio_tts");
    assert_eq!(TaskKind::Video.as_str(), "video");
    assert_eq!(TaskKind::Mesh.as_str(), "mesh");
    assert_eq!(TaskKind::Svg.as_str(), "svg");
    assert!(TaskKind::STUDIO.contains(&TaskKind::Svg));
    assert!(!TaskKind::Svg.needs_operator_switch());
    assert_eq!(TaskKind::ModelConvert.as_str(), "model_convert");
    assert_eq!(
        serde_json::to_value(TaskKind::ModelConvert).unwrap(),
        "model_convert"
    );
    assert!(TaskKind::ALL.contains(&TaskKind::ModelConvert));
    assert!(TaskKind::STUDIO.contains(&TaskKind::ModelConvert));
}

#[test]
fn image_params_uses_serde_defaults_for_missing_fields() {
    let json = serde_json::json!({ "prompt": "x" });
    let p: ImageParams = serde_json::from_value(json).unwrap();
    assert_eq!(p.width, 512);
    assert_eq!(p.height, 512);
    assert_eq!(p.steps, 20);
    assert_eq!(p.ext, "webp");
    assert_eq!(p.seed, None);
}

#[test]
fn llm_params_uses_serde_defaults_for_missing_fields() {
    let json = serde_json::json!({ "messages": [] });
    let p: LlmParams = serde_json::from_value(json).unwrap();
    assert_eq!(p.max_tokens, 512);
    assert!((p.temperature - 0.7).abs() < 1e-6);
}

#[test]
fn audio_tts_params_uses_serde_defaults_for_missing_fields() {
    let json = serde_json::json!({ "text": "hi" });
    let p: AudioTtsParams = serde_json::from_value(json).unwrap();
    assert_eq!(p.voice, "default");
    assert_eq!(p.ext, "wav");
}

#[test]
fn video_params_uses_serde_defaults_for_missing_fields() {
    let json = serde_json::json!({ "prompt": "x" });
    let p: VideoParams = serde_json::from_value(json).unwrap();
    assert!((p.seconds - 2.0).abs() < 1e-6);
    assert_eq!(p.width, 512);
    assert_eq!(p.height, 512);
    assert_eq!(p.ext, "mp4");
}

#[test]
fn job_claim_without_task_or_model_source_fails_to_deserialise() {
    // No legacy fallback: an offer that lacks `task` or `modelSource`
    // is a protocol violation, not a synthesisable image job.
    let json = serde_json::json!({
        "jobId": "j-1",
        "gameId": "g-1",
        "assetName": "g-1/creatures/x",
        "model": "synthetic",
        "vramGbEstimate": 1.0,
    });
    let err = serde_json::from_value::<JobClaim>(json).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("task") || msg.contains("modelSource"),
        "expected missing-required-field error, got: {msg}"
    );
}

#[test]
fn job_claim_with_full_task_and_model_source_round_trips() {
    let json = serde_json::json!({
        "jobId": "j-1",
        "gameId": "g-1",
        "assetName": "g-1/creatures/x",
        "model": "synthetic-image",
        "vramGbEstimate": 1.0,
        "task": {
            "kind": "image",
            "prompt": "a koi",
            "width": 1024,
            "height": 1024,
            "ext": "webp",
        },
        "modelSource": {
            "engine": "synthetic",
            "files": [],
            "cliDefaults": { "cfgScale": 1.0, "steps": 8, "width": 1024, "height": 1024 },
        },
    });
    let claim: JobClaim = serde_json::from_value(json).unwrap();
    assert_eq!(claim.task.kind(), TaskKind::Image);
    let res = synth_engine().dispatch(&claim.model, claim.task).unwrap();
    assert_eq!(res.kind(), TaskKind::Image);
}

/// The studio's `model_convert` task (its model-conversion spec), as the offer carries it.
fn spec_model_convert_task() -> serde_json::Value {
    serde_json::json!({
        "kind": "model_convert",
        "source": "hf:zarqankhn/quickdraw-345-tflite@f978d83cfc41fa3c76435a4c96417e055220c735",
        "file": "quickdraw_model_int8.tflite",
        "labels": "labels.txt",
        "converter": "tf2onnx",
        "opset": 13,
        "gateSet": { "dataset": "quickdraw-raw", "drawingsPerWord": 100, "seed": 3577 },
        "recipe": "quickdraw-issue-19",
        "polarities": ["inkOnDark", "darkOnLight"],
        "referenceCount": 20,
    })
}

#[test]
fn model_convert_params_read_the_studios_wire_shape() {
    let task: Task = serde_json::from_value(spec_model_convert_task()).unwrap();
    let Task::ModelConvert(p) = &task else {
        panic!("expected model_convert")
    };
    assert_eq!(p.file, "quickdraw_model_int8.tflite");
    assert_eq!(p.gate_set.drawings_per_word, 100);
    assert_eq!(p.gate_set.seed, 3577);
    assert_eq!(p.polarities, ["inkOnDark", "darkOnLight"]);
    assert_eq!(p.reference_count, 20);
    assert_eq!(task.kind(), TaskKind::ModelConvert);
    assert_eq!(
        serde_json::to_value(&task).unwrap(),
        spec_model_convert_task()
    );
}

#[test]
fn model_convert_params_default_what_the_cli_defaults() {
    let mut wire = spec_model_convert_task();
    for field in ["labels", "opset", "polarities", "referenceCount"] {
        wire.as_object_mut().unwrap().remove(field);
    }
    let Task::ModelConvert(p) = serde_json::from_value(wire).unwrap() else {
        panic!("expected model_convert")
    };
    assert_eq!(p.labels, "labels.txt");
    assert_eq!(p.opset, 13);
    assert_eq!(p.polarities, ["inkOnDark", "darkOnLight"]);
    assert_eq!(p.reference_count, 20);
}

#[test]
fn synthetic_model_convert_answers_an_onnx_and_its_report() {
    let engine = synth_engine();
    assert!(engine
        .capabilities()
        .supports(TaskKind::ModelConvert, "synthetic-convert"));
    let task: Task = serde_json::from_value(spec_model_convert_task()).unwrap();
    let TaskResult::ModelConvert { bytes, ext, report } =
        engine.dispatch("synthetic-convert", task).unwrap()
    else {
        panic!("expected a converted model")
    };
    assert_eq!(ext, "onnx");
    assert_eq!(report["kind"], "model_convert");
    assert_eq!(report["bytes"], bytes.len());
    assert_eq!(report["gate"]["drawings"], 34_500);
    assert_eq!(report["references"].as_array().unwrap().len(), 20);
}
