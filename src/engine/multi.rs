//! Composite engine that delegates per (kind, model).
//!
//! The worker no longer has an `engine` knob in its config: instead,
//! `engine::build()` returns a `MultiEngine` populated with every
//! backend compiled into the binary (synthetic always; llama /
//! whisper / image-candle / video / tts when their cargo features
//! are on).
//!
//! For each incoming job [`MultiEngine`] picks the first engine in
//! the list that advertises support for the requested model.  If no
//! engine claims the exact model it falls back to the first engine
//! that handles the task kind at all.  Real backends are inserted
//! ahead of synthetic so they win when both could serve the same
//! (kind, model).  If nothing matches the dispatch fails with the
//! "cannot serve <kind>" shape the studio's claim loop already
//! knows how to handle.
use crate::engine::{Engine, EngineCapabilities};
use crate::types::*;
use anyhow::{bail, Result};
use std::collections::BTreeMap;
use tracing::{debug, warn};

/// Tracing target for the multi engine.  Stable so operators can
/// filter with `RUST_LOG=studio_worker::engine::multi=debug`.
const TRACE_TARGET: &str = "studio_worker::engine::multi";

/// Refuse a task that asks for more than any task may, before an engine reserves memory for it.
fn refuse_too_much(model: &str, task: &Task) -> Result<()> {
    crate::task_limits::check(task).map_err(|refusal| {
        warn!(
            target: TRACE_TARGET,
            op = "refuse",
            model,
            kind = task.kind().as_str(),
            error = %refusal,
            "the task asks too much"
        );
        refusal.into()
    })
}

pub struct MultiEngine {
    engines: Vec<Box<dyn Engine>>,
}

/// A task carrying pictures its model cannot read is refused here, before any engine runs, so
/// no backend answers about pictures it never saw.
fn refuse_unreadable_images(model: &str, task: &Task, source: Option<&ModelSource>) -> Result<()> {
    crate::vision::check(model, task, source).map_err(|refusal| {
        warn!(
            target: TRACE_TARGET,
            op = "images",
            model,
            images = crate::vision::images_of(task).len(),
            reason = %refusal,
            "refusing a task whose images the model cannot read"
        );
        refusal.into()
    })
}

/// A task carrying options its model's engine does not take is refused here, before any engine
/// runs or downloads (`engine::options`).
fn refuse_unknown_options(model: &str, task: &Task, engine: &ModelEngine) -> Result<()> {
    crate::engine::options::check(engine, task).map_err(|refusal| {
        warn!(
            target: TRACE_TARGET,
            op = "options",
            model,
            engine = engine.backend(),
            reason = %refusal,
            "refusing a task whose options the engine does not take"
        );
        refusal.into()
    })
}

impl MultiEngine {
    pub fn new(engines: Vec<Box<dyn Engine>>) -> Self {
        Self { engines }
    }

    /// Pick the engine that claims `(kind, model)` exactly.  No
    /// kind-only fallback — the studio's `ModelSource` is
    /// authoritative.  A model whose engine isn't on this worker is
    /// rejected loudly so the operator sees what's missing instead of
    /// silently routing through synthetic placeholder bytes.
    fn pick_for(&self, kind: TaskKind, model: &str) -> Option<&dyn Engine> {
        for e in &self.engines {
            if e.capabilities().supports(kind, model) {
                debug!(
                    target: TRACE_TARGET,
                    op = "pick",
                    kind = kind.as_str(),
                    model,
                    sub_engine = e.name(),
                    r#match = "exact",
                    "engine selected"
                );
                return Some(e.as_ref());
            }
        }
        warn!(
            target: TRACE_TARGET,
            op = "pick",
            kind = kind.as_str(),
            model,
            "no engine claims this exact (kind, model) pair"
        );
        None
    }
}

impl Engine for MultiEngine {
    fn name(&self) -> &'static str {
        "multi"
    }

    /// Every engine an offer can route to: one whose backend is among this worker's engines and
    /// serves a kind the studio offers.
    fn model_engines(&self) -> Vec<ModelEngine> {
        self.model_engines_serving(&TaskKind::STUDIO)
    }

    /// The engines of [`Engine::model_engines`] that serve one of `kinds`: an engine of kinds this
    /// worker does not announce is never named to the studio.
    fn model_engines_serving(&self, kinds: &[TaskKind]) -> Vec<ModelEngine> {
        ModelEngine::ALL
            .into_iter()
            .filter(|engine| {
                self.engines
                    .iter()
                    .any(|e| e.model_engines_serving(kinds).contains(engine))
            })
            .collect()
    }

    fn capabilities(&self) -> EngineCapabilities {
        let mut map: BTreeMap<TaskKind, Vec<String>> = BTreeMap::new();
        for e in &self.engines {
            for (kind, models) in e.capabilities().supported_models_per_kind {
                let entry = map.entry(kind).or_default();
                for m in models {
                    if !entry.contains(&m) {
                        entry.push(m);
                    }
                }
            }
        }
        EngineCapabilities {
            supported_models_per_kind: map,
        }
    }

    fn dispatch(&self, model: &str, task: Task) -> Result<TaskResult> {
        refuse_too_much(model, &task)?;
        refuse_unreadable_images(model, &task, None)?;
        // Without a model source the engine is unknown, so no option can be checked: none is taken.
        refuse_unknown_options(model, &task, &ModelEngine::Synthetic)?;
        let kind = task.kind();
        let Some(engine) = self.pick_for(kind, model) else {
            bail!(
                "no engine on this worker can serve model {} (kind={}); \
                 synthetic fallback is disabled",
                model,
                kind.as_str()
            );
        };
        engine.dispatch(model, task)
    }

    fn dispatch_with_source(
        &self,
        model: &str,
        task: Task,
        source: &crate::types::ModelSource,
    ) -> Result<TaskResult> {
        refuse_too_much(model, &task)?;
        refuse_unreadable_images(model, &task, Some(source))?;
        refuse_unknown_options(model, &task, &source.engine)?;
        let kind = task.kind();
        // The studio knows exactly which engine should serve this
        // job (source.engine); we route strictly to that backend.
        // No silent fallback to synthetic for real-model offers —
        // see DECISIONS.md "Synthetic fallback removed for real
        // models".
        let wanted = source.engine.backend();
        for e in &self.engines {
            if e.name() == wanted {
                debug!(
                    target: TRACE_TARGET,
                    op = "pick",
                    kind = kind.as_str(),
                    model,
                    sub_engine = e.name(),
                    r#match = "model-source",
                    "engine selected by ModelSource.engine"
                );
                return e.dispatch_with_source(model, task, source);
            }
        }
        warn!(
            target: TRACE_TARGET,
            op = "pick",
            kind = kind.as_str(),
            model,
            sub_engine = wanted,
            r#match = "model-source",
            "requested engine not compiled into this worker"
        );
        bail!(
            "no `{}` engine compiled into this worker (model `{}` requires it). \
             Install the all-backends release build from \
             https://github.com/webbertakken/studio-worker/releases/latest, \
             or rebuild from source with `cargo install studio-worker --features all`.",
            wanted,
            model
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::SyntheticEngine;

    struct StubEngine {
        name: &'static str,
        kinds: Vec<TaskKind>,
        models: Vec<String>,
    }

    impl Engine for StubEngine {
        fn name(&self) -> &'static str {
            self.name
        }
        fn capabilities(&self) -> EngineCapabilities {
            let mut map: BTreeMap<TaskKind, Vec<String>> = BTreeMap::new();
            for k in &self.kinds {
                map.insert(*k, self.models.clone());
            }
            EngineCapabilities {
                supported_models_per_kind: map,
            }
        }
        fn dispatch(&self, _model: &str, task: Task) -> Result<TaskResult> {
            // Return a sentinel result tagged with the engine name so we
            // can verify routing in tests.
            match task {
                Task::Image(_) => Ok(TaskResult::Image {
                    bytes: self.name.as_bytes().to_vec(),
                    ext: "test".into(),
                }),
                Task::Llm(_) => Ok(TaskResult::Llm {
                    json: serde_json::json!({ "from": self.name }),
                }),
                _ => bail!("stub doesn't serve this"),
            }
        }
    }

    fn image_task() -> Task {
        Task::Image(ImageParams {
            prompt: "x".into(),
            width: 64,
            height: 64,
            steps: 1,
            ext: "webp".into(),
            ..Default::default()
        })
    }

    fn llm_task() -> Task {
        Task::Llm(LlmParams {
            messages: vec![],
            max_tokens: 1,
            temperature: 0.0,
            ..Default::default()
        })
    }

    #[test]
    fn multi_picks_first_engine_supporting_the_kind_and_model() {
        let a: Box<dyn Engine> = Box::new(StubEngine {
            name: "a",
            kinds: vec![TaskKind::Image],
            models: vec!["alpha".into()],
        });
        let b: Box<dyn Engine> = Box::new(StubEngine {
            name: "b",
            kinds: vec![TaskKind::Image],
            models: vec!["beta".into()],
        });
        let multi = MultiEngine::new(vec![a, b]);

        let result = multi.dispatch("alpha", image_task()).unwrap();
        match result {
            TaskResult::Image { bytes, .. } => assert_eq!(bytes, b"a"),
            _ => panic!("expected image"),
        }
        let result = multi.dispatch("beta", image_task()).unwrap();
        match result {
            TaskResult::Image { bytes, .. } => assert_eq!(bytes, b"b"),
            _ => panic!("expected image"),
        }
    }

    #[test]
    fn multi_refuses_unknown_model_without_kind_fallback() {
        // An LLM engine is present, but no engine claims the
        // specific model id.  Per the no-fallback policy the
        // dispatch errors loudly instead of routing to the first
        // engine that advertises the kind.
        let alpha_only: Box<dyn Engine> = Box::new(StubEngine {
            name: "alpha",
            kinds: vec![TaskKind::Image],
            models: vec!["alpha-image".into()],
        });
        let llm_only: Box<dyn Engine> = Box::new(StubEngine {
            name: "llm",
            kinds: vec![TaskKind::Llm],
            models: vec!["llama-some".into()],
        });
        let multi = MultiEngine::new(vec![alpha_only, llm_only]);

        let err = multi.dispatch("unknown-model", llm_task()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("no engine on this worker can serve model"),
            "expected no-fallback error, got: {msg}"
        );
        assert!(msg.contains("unknown-model"));
    }

    #[test]
    fn multi_errors_when_no_engine_serves_kind() {
        let image_only: Box<dyn Engine> = Box::new(StubEngine {
            name: "image",
            kinds: vec![TaskKind::Image],
            models: vec!["x".into()],
        });
        let multi = MultiEngine::new(vec![image_only]);
        let err = multi.dispatch("x", llm_task()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("no engine on this worker can serve model"),
            "expected no-fallback error, got: {msg}"
        );
    }

    #[test]
    fn capabilities_union_across_all_engines() {
        let img: Box<dyn Engine> = Box::new(SyntheticEngine::new());
        let stub: Box<dyn Engine> = Box::new(StubEngine {
            name: "extra",
            kinds: vec![TaskKind::Image],
            models: vec!["extra-image-model".into()],
        });
        let multi = MultiEngine::new(vec![img, stub]);
        let caps = multi.capabilities();
        let image = &caps.supported_models_per_kind[&TaskKind::Image];
        assert!(image.contains(&"synthetic".to_string()));
        assert!(image.contains(&"extra-image-model".to_string()));
    }

    fn stub(name: &'static str) -> Box<dyn Engine> {
        Box::new(StubEngine {
            name,
            kinds: vec![TaskKind::Image, TaskKind::Llm],
            models: vec![],
        })
    }

    /// An offer routes strictly to the backend its model source names, so the worker advertises
    /// exactly those engines (and not llama-cpp because the synthetic engine claims every kind).
    #[test]
    fn model_engines_name_only_the_backends_an_offer_can_route_to() {
        let multi = MultiEngine::new(vec![stub("sdcpp"), Box::new(SyntheticEngine::new())]);
        assert_eq!(
            multi.model_engines(),
            vec![ModelEngine::SdCpp, ModelEngine::Synthetic]
        );
    }

    #[test]
    fn model_engines_include_llama_cpp_with_the_in_process_llama_backend() {
        let multi = MultiEngine::new(vec![stub("llama"), stub("sdcpp")]);
        assert_eq!(
            multi.model_engines(),
            vec![ModelEngine::SdCpp, ModelEngine::LlamaCpp]
        );
    }

    /// The Windows subprocess backend is not where a llama-cpp offer routes, so it claims none.
    #[test]
    fn model_engines_leave_out_llama_cpp_for_the_subprocess_backend() {
        let multi = MultiEngine::new(vec![stub("llama-subprocess"), stub("sdcpp")]);
        assert_eq!(multi.model_engines(), vec![ModelEngine::SdCpp]);
    }

    #[test]
    fn every_advertised_engine_routes_to_its_backend() {
        for engine in ModelEngine::ALL {
            let multi = MultiEngine::new(vec![stub(engine.backend())]);
            assert_eq!(multi.model_engines(), vec![engine.clone()]);
        }
    }

    /// An engine that serves only kinds the worker does not announce (sa3, while no sound model is
    /// switched on) is never named to the studio.
    #[test]
    fn model_engines_serving_leave_out_an_engine_of_kinds_not_announced() {
        let sound_only = Box::new(StubEngine {
            name: "sa3",
            kinds: vec![TaskKind::Sound],
            models: vec!["sa3-cpp:*".into()],
        });
        let multi = MultiEngine::new(vec![sound_only, stub("sdcpp")]);
        assert_eq!(
            multi.model_engines_serving(&[TaskKind::Image]),
            vec![ModelEngine::SdCpp]
        );
        assert_eq!(
            multi.model_engines_serving(&[TaskKind::Image, TaskKind::Sound]),
            vec![ModelEngine::SdCpp, ModelEngine::Sa3Cpp]
        );
    }

    #[test]
    fn name_is_multi() {
        let multi = MultiEngine::new(vec![]);
        assert_eq!(multi.name(), "multi");
    }

    /// Build a `ModelSource` for `engine` with throwaway CLI defaults.
    /// `dispatch_with_source` routes purely on `engine`, so the file
    /// roster + params are irrelevant to the routing tests.
    fn source_for(engine: crate::types::ModelEngine) -> crate::types::ModelSource {
        crate::types::ModelSource {
            engine,
            files: vec![],
            cli_defaults: crate::types::ModelCliDefaults {
                cfg_scale: 1.0,
                steps: 8,
                width: 1024,
                height: 1024,
                sampling_method: None,
                ..Default::default()
            },
        }
    }

    fn sd_cpp_source() -> crate::types::ModelSource {
        source_for(crate::types::ModelEngine::SdCpp)
    }

    /// The no-fallback policy: when the studio asks for an `sd-cpp`
    /// model but no sd-cpp engine is compiled in (e.g. CI / minimal
    /// build), dispatch errors loudly instead of silently routing the
    /// job to synthetic.
    #[test]
    fn dispatch_with_source_refuses_to_fall_back_to_synthetic_for_real_models() {
        let synth: Box<dyn Engine> = Box::new(SyntheticEngine::new());
        let multi = MultiEngine::new(vec![synth]);
        let source = sd_cpp_source();
        let err = multi
            .dispatch_with_source("some-real-flux-model", image_task(), &source)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("no `sdcpp` engine compiled"),
            "expected no-sdcpp-backend error, got: {err}"
        );
    }

    /// The no-match path of `dispatch_with_source` must emit a
    /// structured breadcrumb on the `studio_worker::engine::multi`
    /// target, symmetric with `pick_for`'s no-match `warn!`.  Without
    /// it, an operator filtering `RUST_LOG=studio_worker::engine::multi`
    /// to trace routing would see "engine selected" events but never
    /// the rejections, making a wrong-engine offer impossible to
    /// diagnose from the routing breadcrumbs alone.
    #[test]
    fn dispatch_with_source_warns_when_wanted_engine_missing() {
        let logs = crate::test_support::capture(|| {
            let synth: Box<dyn Engine> = Box::new(SyntheticEngine::new());
            let multi = MultiEngine::new(vec![synth]);
            let source = sd_cpp_source();
            let _ = multi.dispatch_with_source("some-real-flux-model", image_task(), &source);
        });
        assert!(logs.contains("WARN"), "expected WARN, got: {logs}");
        assert!(
            logs.contains("studio_worker::engine::multi"),
            "expected multi target, got: {logs}"
        );
        assert!(logs.contains("op=\"pick\""), "expected op field: {logs}");
        assert!(
            logs.contains("sdcpp"),
            "expected wanted engine name in breadcrumb: {logs}"
        );
        assert!(
            logs.contains("some-real-flux-model"),
            "expected model id in breadcrumb: {logs}"
        );
    }

    /// Synthetic offers (engine == Synthetic) still route to the
    /// synthetic engine.  This is *not* a fallback — the studio
    /// explicitly asked for it.
    #[test]
    fn dispatch_with_source_routes_synthetic_engine_for_synthetic_models() {
        let synth: Box<dyn Engine> = Box::new(SyntheticEngine::new());
        let multi = MultiEngine::new(vec![synth]);
        let source = source_for(crate::types::ModelEngine::Synthetic);
        let result = multi
            .dispatch_with_source("synthetic", image_task(), &source)
            .unwrap();
        assert!(matches!(result, TaskResult::Image { .. }));
    }

    /// `ModelSource.engine == Onnx` must route strictly to the engine
    /// named `onnx` (the LaMa object-removal backend that serves
    /// Find-the-Differences removals).  This arm had no test, so a
    /// typo'd engine string or a dropped/reordered match arm would have
    /// shipped silently and mis-routed every removal job.
    #[test]
    fn what_no_task_may_ask_is_refused_for_good_before_an_engine_runs() {
        let multi = MultiEngine::new(vec![Box::new(SyntheticEngine::new())]);
        let image = |width, height| {
            Task::Image(ImageParams {
                prompt: "a fox".into(),
                width,
                height,
                ext: "png".into(),
                ..Default::default()
            })
        };
        let video = |seconds| {
            Task::Video(VideoParams {
                prompt: "a fox runs".into(),
                seconds,
                width: 64,
                height: 64,
                ext: "webp".into(),
                ..Default::default()
            })
        };
        let speech = |text: String| {
            Task::AudioTts(AudioTtsParams {
                text,
                ext: "wav".into(),
                ..Default::default()
            })
        };
        for (task, why) in [
            (image(65_000, 65_000), "8192"),
            (image(64, u32::MAX), "8192"),
            (video(1e9), "60 seconds"),
            (video(f32::NAN), "60 seconds"),
            (speech("a".repeat(10_001)), "10000 characters"),
        ] {
            let err = multi.dispatch("synthetic", task).unwrap_err();
            assert!(format!("{err:#}").contains(why), "{err:#}");
            assert!(crate::runtime::is_permanent_failure(&err), "{err}");
        }
        for task in [image(8_192, 64), video(60.0), speech("a".repeat(10_000))] {
            multi.dispatch("synthetic", task).unwrap();
        }
    }

    #[test]
    fn dispatch_with_source_routes_onnx_to_the_onnx_backend() {
        let onnx: Box<dyn Engine> = Box::new(StubEngine {
            name: "onnx",
            kinds: vec![TaskKind::Image],
            models: vec![],
        });
        let multi = MultiEngine::new(vec![onnx]);
        let source = source_for(crate::types::ModelEngine::Onnx);
        let result = multi
            .dispatch_with_source("lama", image_task(), &source)
            .unwrap();
        match result {
            TaskResult::Image { bytes, .. } => assert_eq!(bytes, b"onnx"),
            _ => panic!("expected the image to route to the onnx stub"),
        }
    }

    /// `ModelSource.engine == LlamaCpp` must route strictly to the
    /// engine named `llama`.  Symmetric cover for the second
    /// previously-untested routing arm.
    #[test]
    fn dispatch_with_source_routes_llamacpp_to_the_llama_backend() {
        let llama: Box<dyn Engine> = Box::new(StubEngine {
            name: "llama",
            kinds: vec![TaskKind::Llm],
            models: vec![],
        });
        let multi = MultiEngine::new(vec![llama]);
        let source = source_for(crate::types::ModelEngine::LlamaCpp);
        let result = multi
            .dispatch_with_source("some-gguf", llm_task(), &source)
            .unwrap();
        match result {
            TaskResult::Llm { json } => assert_eq!(json["from"], "llama"),
            _ => panic!("expected the llm to route to the llama stub"),
        }
    }

    fn llm_with_images() -> Task {
        Task::Llm(LlmParams {
            messages: vec![ChatMessage {
                role: "user".into(),
                content: "what is it?".into(),
            }],
            images: vec!["data:image/png;base64,AA==".into()],
            ..Default::default()
        })
    }

    fn llama_stub() -> MultiEngine {
        MultiEngine::new(vec![Box::new(StubEngine {
            name: "llama",
            kinds: vec![TaskKind::Llm],
            models: vec!["local-gguf".into()],
        })])
    }

    /// A worker that cannot read the pictures refuses the task: no engine ever sees it.
    #[test]
    fn images_for_a_model_without_a_projector_are_refused_before_any_engine() {
        let source = source_for(crate::types::ModelEngine::LlamaCpp);
        let err = llama_stub()
            .dispatch_with_source("text-only", llm_with_images(), &source)
            .unwrap_err();
        assert!(
            err.downcast_ref::<crate::vision::ImageRefusal>().is_some(),
            "{err}"
        );
        assert!(crate::runtime::is_permanent_failure(&err), "{err}");
    }

    #[test]
    fn images_for_a_model_known_only_by_its_file_are_refused() {
        let err = llama_stub()
            .dispatch("local-gguf", llm_with_images())
            .unwrap_err();
        assert!(err.to_string().contains("reads no images"), "{err}");
    }

    #[test]
    fn images_for_a_model_with_a_projector_reach_its_engine() {
        let mut source = source_for(crate::types::ModelEngine::LlamaCpp);
        source.files.push(crate::types::ModelFile {
            role: crate::types::ModelFileRole::TextEncoderVision,
            url: "https://models.invalid/p.gguf".into(),
            filename: "p.gguf".into(),
            approx_bytes: None,
            sha256: None,
        });
        let result = llama_stub()
            .dispatch_with_source("vl", llm_with_images(), &source)
            .unwrap();
        assert!(matches!(result, TaskResult::Llm { .. }));
    }

    fn image_with_option(key: &str) -> Task {
        let Task::Image(mut params) = image_task() else {
            unreachable!()
        };
        params.options.insert(key.into(), serde_json::json!(2));
        Task::Image(params)
    }

    #[test]
    fn an_option_the_engine_does_not_take_is_refused_for_good_before_any_engine() {
        let multi = || {
            MultiEngine::new(vec![Box::new(StubEngine {
                name: "sdcpp",
                kinds: vec![TaskKind::Image],
                models: vec!["flux".into()],
            })])
        };
        let logs = crate::test_support::capture(move || {
            let multi = multi();
            let err = multi
                .dispatch_with_source("flux", image_with_option("output"), &sd_cpp_source())
                .unwrap_err();
            assert!(
                err.downcast_ref::<crate::engine::options::OptionRefusal>()
                    .is_some(),
                "{err}"
            );
            assert!(err.to_string().contains("the option output"), "{err}");
            assert!(crate::runtime::is_permanent_failure(&err), "{err}");
        });
        assert!(logs.contains("op=\"options\""), "{logs}");
        assert!(logs.contains("flux"), "{logs}");
        let ok =
            multi().dispatch_with_source("flux", image_with_option("clip_skip"), &sd_cpp_source());
        assert!(ok.is_ok(), "{ok:?}");
    }

    #[test]
    fn options_without_a_model_source_are_refused() {
        let multi = MultiEngine::new(vec![Box::new(SyntheticEngine::new())]);
        let err = multi
            .dispatch("synthetic", image_with_option("steps"))
            .unwrap_err();
        assert!(crate::runtime::is_permanent_failure(&err), "{err}");
    }

    #[test]
    fn a_refusal_leaves_a_warning_naming_the_model() {
        let logs = crate::test_support::capture(|| {
            let source = source_for(crate::types::ModelEngine::LlamaCpp);
            let _ = llama_stub().dispatch_with_source("text-only", llm_with_images(), &source);
        });
        assert!(logs.contains("WARN"), "{logs}");
        assert!(logs.contains("op=\"images\""), "{logs}");
        assert!(logs.contains("text-only"), "{logs}");
    }
}
