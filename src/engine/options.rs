//! A job's model options: parameters the studio passes to the model untouched, beside the task's
//! typed fields (`docs/local-api.md`, Model options).  Each engine accepts a short allowlist of
//! keys; never a path, a port or where the output goes.  A key outside it is refused for good, so
//! a job never runs with a parameter quietly dropped.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::types::{ModelEngine, Task};

/// The options of one job, keyed as the model spells them (`cfg_scale`, `top_k`).
pub type ModelOptions = BTreeMap<String, Value>;

/// The keys ACE Music's `POST /api/sessions` takes from a job.  The service checks their values
/// (`acemusic.options.validate_options`); the engine sets `batch`, and `music` and `concurrency`
/// are left out: the engine fetches one song made right away.
pub const ACE_MUSIC_KEYS: [&str; 11] = [
    "abc",
    "cfg_scale",
    "fixed_window",
    "flash_precision",
    "max_duration",
    "redo",
    "sampler",
    "sampling",
    "score_batch",
    "steps",
    "streaming",
];

/// The keys sd-cpp takes from a job, each mapped to its `sd-cli` flag (`engine::sdcpp`).
pub const SD_CPP_KEYS: [&str; 14] = [
    "cfg_scale",
    "clip_skip",
    "eta",
    "guidance",
    "img_cfg_scale",
    "rng",
    "sampler_rng",
    "sampling_method",
    "scheduler",
    "skip_layer_end",
    "skip_layer_start",
    "slg_scale",
    "steps",
    "timestep_shift",
];

/// The keys a torch mesh job takes: the stages of a chained pipeline (`engine::torch::chain`),
/// which checks each value and refuses a key its pipeline has no stage for.
pub const TORCH_MESH_KEYS: [&str; 12] = [
    "refine",
    "refine_guidance",
    "refine_latents",
    "refine_resolution",
    "refine_steps",
    "shape_guidance",
    "shape_resolution",
    "shape_steps",
    "texture_resolution",
    "texture_size",
    "texture_steps",
    "triangles",
];

/// A job whose options its engine does not take: a permanent failure, so a studio job ends
/// `retryable: false` (`runtime::is_permanent_failure`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct OptionRefusal(pub String);

/// The keys `engine` takes for `task`; none for an engine without pass-through.  The torch
/// engine takes options for its meshes only.
pub fn allowed_keys(engine: &ModelEngine, task: &Task) -> &'static [&'static str] {
    match (engine, task) {
        (ModelEngine::AceMusic, _) => &ACE_MUSIC_KEYS,
        (ModelEngine::SdCpp, _) => &SD_CPP_KEYS,
        (ModelEngine::Torch, Task::Mesh(_)) => &TORCH_MESH_KEYS,
        _ => &[],
    }
}

/// The options `task` carries; none for a kind without them.
pub fn of(task: &Task) -> Option<&ModelOptions> {
    match task {
        Task::Image(params) => Some(&params.options),
        Task::Music(params) => Some(&params.options),
        Task::Mesh(params) => Some(&params.options),
        _ => None,
    }
    .filter(|options| !options.is_empty())
}

/// Refuse options `engine` does not take, naming every such key and the keys it does take.
pub fn check(engine: &ModelEngine, task: &Task) -> Result<(), OptionRefusal> {
    let Some(options) = of(task) else {
        return Ok(());
    };
    let allowed = allowed_keys(engine, task);
    let unknown: Vec<&str> = options
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    let takes = if allowed.is_empty() {
        "takes no options".to_string()
    } else {
        format!("takes {}", allowed.join(", "))
    };
    Err(OptionRefusal(format!(
        "the {} engine does not take the option{} {}; it {takes}",
        engine.backend(),
        if unknown.len() == 1 { "" } else { "s" },
        unknown.join(", "),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ImageParams, LlmParams, MusicParams};
    use serde_json::json;

    fn options(pairs: &[(&str, Value)]) -> ModelOptions {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    fn music(pairs: &[(&str, Value)]) -> Task {
        Task::Music(MusicParams {
            caption: "jazz".into(),
            options: options(pairs),
            ..Default::default()
        })
    }

    fn image(pairs: &[(&str, Value)]) -> Task {
        Task::Image(ImageParams {
            prompt: "a fox".into(),
            options: options(pairs),
            ..Default::default()
        })
    }

    #[test]
    fn an_engine_takes_the_keys_on_its_allowlist() {
        let task = music(&[("redo", json!(32)), ("sampling", json!({ "music": {} }))]);
        assert_eq!(check(&ModelEngine::AceMusic, &task), Ok(()));
        let task = image(&[("scheduler", json!("karras")), ("clip_skip", json!(2))]);
        assert_eq!(check(&ModelEngine::SdCpp, &task), Ok(()));
    }

    #[test]
    fn a_key_outside_the_allowlist_is_refused_by_name() {
        let task = music(&[
            ("concurrency", json!(2)),
            ("redo", json!(12)),
            ("out", json!("/")),
        ]);
        let refusal = check(&ModelEngine::AceMusic, &task).unwrap_err();
        assert!(
            refusal
                .0
                .contains("the acemusic engine does not take the options concurrency, out"),
            "{refusal}"
        );
        assert!(refusal.0.contains("it takes abc, cfg_scale"), "{refusal}");
    }

    #[test]
    fn paths_and_outputs_are_never_on_an_allowlist() {
        for key in [
            "output",
            "out",
            "model",
            "lora_model_dir",
            "port",
            "batch",
            "music",
        ] {
            assert!(
                !ACE_MUSIC_KEYS.contains(&key) && !SD_CPP_KEYS.contains(&key),
                "{key}"
            );
        }
    }

    #[test]
    fn an_engine_without_pass_through_refuses_any_option() {
        let task = image(&[("steps", json!(4))]);
        let refusal = check(&ModelEngine::Torch, &task).unwrap_err();
        assert_eq!(
            refusal.0,
            "the torch engine does not take the option steps; it takes no options"
        );
    }

    #[test]
    fn a_task_without_options_passes_every_engine() {
        assert_eq!(check(&ModelEngine::Torch, &image(&[])), Ok(()));
        let llm = Task::Llm(LlmParams::default());
        assert_eq!(of(&llm), None);
        assert_eq!(check(&ModelEngine::LlamaCpp, &llm), Ok(()));
    }
}
