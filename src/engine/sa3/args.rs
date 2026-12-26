//! What `sa3-generate` is asked: the request checked, the source's files mapped to flags by role,
//! the argument list, and what a failed run says.  Pure.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::types::{ModelCliDefaults, ModelFileRole};

/// Steps when the source names none.  sa3's own default.
pub const STEPS_FALLBACK: u32 = 8;

/// The model's files by what `sa3-generate` reads them as.
#[derive(Debug, Clone, PartialEq)]
pub struct Components {
    pub tokenizer: PathBuf,
    pub text_encoder: PathBuf,
    pub conditioner: Option<PathBuf>,
    pub diffusion_model: PathBuf,
    pub autoencoder: PathBuf,
}

impl Components {
    /// Pick each component by its role; a missing required one is named.
    pub fn from_files(files: &[(ModelFileRole, PathBuf)]) -> Result<Self> {
        let find = |role: ModelFileRole| {
            files
                .iter()
                .find(|(r, _)| *r == role)
                .map(|(_, p)| p.clone())
        };
        let need = |role: ModelFileRole, name: &str| {
            find(role)
                .ok_or_else(|| crate::sound::Refusal(format!("the source has no {name} file")))
        };
        Ok(Self {
            tokenizer: need(ModelFileRole::Tokenizer, "tokenizer")?,
            text_encoder: need(ModelFileRole::TextEncoder, "text-encoder")?,
            conditioner: find(ModelFileRole::Conditioner),
            diffusion_model: need(ModelFileRole::DiffusionModel, "diffusion-model")?,
            autoencoder: need(ModelFileRole::Vae, "vae (autoencoder)")?,
        })
    }
}

/// The length to ask the model for: whole seconds, rounded up.  Stable Audio 3 is trained with
/// `seconds_total` a whole number (`math.ceil(n_samples / sample_rate)` in its data pipeline);
/// conditioned on a fraction it makes steady noise (`docs/engines/sa3.md#whole-seconds`).  The
/// sound is cut to the asked length afterwards, as a training clip was padded to its whole seconds.
pub fn whole_seconds(seconds: f32) -> f32 {
    seconds.ceil()
}

/// What `sa3-generate` adds to the length of a start when it tells the model how long the sound is.
const TOLD_BESIDE_A_START: f32 = 0.5;

/// The length to lay a start out to, so that the model is told whole seconds for a varied sound too.
pub fn start_seconds(seconds: f32) -> f32 {
    whole_seconds(seconds + TOLD_BESIDE_A_START) - TOLD_BESIDE_A_START
}

/// One run of `sa3-generate`.
#[derive(Debug, Clone, PartialEq)]
pub struct Generation<'a> {
    pub prompt: &'a str,
    /// What the tool makes: the asked length, plus the overlap of a loop.
    pub seconds: f32,
    pub seed: u64,
    pub out: &'a Path,
    /// The sound to vary; the words alone when absent.
    pub start: Option<Start<'a>>,
}

/// A sound the model starts from instead of noise.
#[derive(Debug, Clone, PartialEq)]
pub struct Start<'a> {
    /// A WAV of the length to make: the tool makes a varied sound as long as its start.
    pub wav: &'a Path,
    /// How much noise is laid over it, above 0 to 1.
    pub denoise: f32,
}

/// The arguments of one run.
pub fn generate_args(
    components: &Components,
    generation: &Generation,
    defaults: &ModelCliDefaults,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    let mut push = |flag: &str, value: OsString| {
        args.push(flag.into());
        args.push(value);
    };
    push("--tok", components.tokenizer.clone().into());
    push("--t5", components.text_encoder.clone().into());
    if let Some(cond) = &components.conditioner {
        push("--cond", cond.clone().into());
    }
    push("--dit", components.diffusion_model.clone().into());
    push("--same", components.autoencoder.clone().into());
    push("--prompt", generation.prompt.into());
    match &generation.start {
        // The tool refuses a `--duration` beside `--init`.
        Some(start) => {
            push("--init", start.wav.into());
            push("--init-noise-level", format!("{}", start.denoise).into());
        }
        None => push("--duration", format!("{}", generation.seconds).into()),
    }
    push("--seed", generation.seed.to_string().into());
    let steps = if defaults.steps == 0 {
        STEPS_FALLBACK
    } else {
        defaults.steps
    };
    push("--steps", steps.to_string().into());
    if defaults.cfg_scale > 0.0 {
        push("--cfg-scale", format!("{}", defaults.cfg_scale).into());
    }
    push("--out", generation.out.into());
    args
}

/// Why a run failed, from its exit and the tail of its output: the tool's last `error:` line, else
/// its last line.
pub fn failure(exit: &str, tail: &str) -> String {
    let lines: Vec<&str> = tail
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let said = lines
        .iter()
        .rev()
        .find(|l| l.to_ascii_lowercase().contains("error"))
        .or(lines.last());
    match said {
        Some(line) => format!("sa3-generate exited with {exit}: {line}"),
        None => format!("sa3-generate exited with {exit} and said nothing"),
    }
}

/// A seed for a task that names none: random, and small enough for any client to repeat.
pub fn random_seed() -> u64 {
    // Without randomness every unseeded sound would be the same; the clock still varies it.
    let n = getrandom::u32().unwrap_or_else(|_| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or_default()
    });
    u64::from(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Vec<(ModelFileRole, PathBuf)> {
        vec![
            (ModelFileRole::Vae, "/m/same.gguf".into()),
            (ModelFileRole::DiffusionModel, "/m/dit.gguf".into()),
            (ModelFileRole::Conditioner, "/m/cond.gguf".into()),
            (ModelFileRole::TextEncoder, "/m/t5.gguf".into()),
            (ModelFileRole::Tokenizer, "/m/vocab.gguf".into()),
        ]
    }

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_start_is_laid_out_to_the_next_half_second() {
        assert_eq!(start_seconds(0.35), 0.5);
        assert_eq!(start_seconds(0.5), 0.5);
        assert_eq!(start_seconds(1.0), 1.5);
        assert_eq!(start_seconds(2.75), 3.5);
    }

    #[test]
    fn the_model_is_asked_whole_seconds_rounded_up() {
        assert_eq!(whole_seconds(0.5), 1.0);
        assert_eq!(whole_seconds(1.0), 1.0);
        assert_eq!(whole_seconds(1.25), 2.0);
        assert_eq!(whole_seconds(2.5), 3.0);
        assert_eq!(whole_seconds(60.0), 60.0);
    }

    #[test]
    fn components_are_picked_by_role_whatever_their_order() {
        let c = Components::from_files(&files()).unwrap();
        assert_eq!(c.tokenizer, PathBuf::from("/m/vocab.gguf"));
        assert_eq!(c.text_encoder, PathBuf::from("/m/t5.gguf"));
        assert_eq!(c.conditioner, Some(PathBuf::from("/m/cond.gguf")));
        assert_eq!(c.diffusion_model, PathBuf::from("/m/dit.gguf"));
        assert_eq!(c.autoencoder, PathBuf::from("/m/same.gguf"));
    }

    #[test]
    fn a_missing_required_component_is_named_and_the_conditioner_is_optional() {
        let mut no_cond = files();
        no_cond.retain(|(r, _)| *r != ModelFileRole::Conditioner);
        assert_eq!(Components::from_files(&no_cond).unwrap().conditioner, None);
        for (role, name) in [
            (ModelFileRole::Tokenizer, "tokenizer"),
            (ModelFileRole::TextEncoder, "text-encoder"),
            (ModelFileRole::DiffusionModel, "diffusion-model"),
            (ModelFileRole::Vae, "vae"),
        ] {
            let mut f = files();
            f.retain(|(r, _)| *r != role);
            let err = Components::from_files(&f).unwrap_err();
            assert!(err.to_string().contains(name), "{err}");
        }
    }

    #[test]
    fn the_arguments_name_every_component_and_the_generation() {
        let c = Components::from_files(&files()).unwrap();
        let out = PathBuf::from("/tmp/j/sound.wav");
        let generation = Generation {
            prompt: "a diesel truck idling",
            seconds: 6.25,
            seed: 42,
            out: &out,
            start: None,
        };
        let defaults = ModelCliDefaults {
            steps: 12,
            cfg_scale: 1.5,
            ..Default::default()
        };
        assert_eq!(
            strings(&generate_args(&c, &generation, &defaults)),
            [
                "--tok",
                "/m/vocab.gguf",
                "--t5",
                "/m/t5.gguf",
                "--cond",
                "/m/cond.gguf",
                "--dit",
                "/m/dit.gguf",
                "--same",
                "/m/same.gguf",
                "--prompt",
                "a diesel truck idling",
                "--duration",
                "6.25",
                "--seed",
                "42",
                "--steps",
                "12",
                "--cfg-scale",
                "1.5",
                "--out",
                "/tmp/j/sound.wav",
            ]
        );
    }

    #[test]
    fn without_steps_or_guidance_the_tools_defaults_hold_and_no_conditioner_is_no_flag() {
        let mut f = files();
        f.retain(|(r, _)| *r != ModelFileRole::Conditioner);
        let c = Components::from_files(&f).unwrap();
        let out = PathBuf::from("o.wav");
        let args = strings(&generate_args(
            &c,
            &Generation {
                prompt: "x",
                seconds: 1.0,
                seed: 1,
                out: &out,
                start: None,
            },
            &ModelCliDefaults::default(),
        ));
        assert!(!args.contains(&"--cond".to_string()));
        assert!(!args.contains(&"--cfg-scale".to_string()));
        let steps = args.iter().position(|a| a == "--steps").unwrap();
        assert_eq!(args[steps + 1], "8");
    }

    #[test]
    fn a_start_sound_takes_the_place_of_the_duration() {
        let components = Components::from_files(&files()).unwrap();
        let args = strings(&generate_args(
            &components,
            &Generation {
                prompt: "x",
                seconds: 1.0,
                seed: 1,
                out: Path::new("/tmp/out.wav"),
                start: Some(Start {
                    wav: Path::new("/tmp/start.wav"),
                    denoise: 0.35,
                }),
            },
            &ModelCliDefaults::default(),
        ));
        let after = |flag: &str| &args[args.iter().position(|a| a == flag).unwrap() + 1];
        assert_eq!(after("--init"), "/tmp/start.wav");
        assert_eq!(after("--init-noise-level"), "0.35");
        assert!(!args.contains(&"--duration".to_string()));
    }

    #[test]
    fn a_failure_names_the_tools_last_error_line() {
        let tail = "[sa3] loading dit\nerror: SAME-S encoding f32 does not match DiT f16\nbye\n";
        assert_eq!(
            failure("exit 1", tail),
            "sa3-generate exited with exit 1: error: SAME-S encoding f32 does not match DiT f16"
        );
        assert_eq!(
            failure("signal 9", "step 3/8\n"),
            "sa3-generate exited with signal 9: step 3/8"
        );
        assert_eq!(
            failure("exit 1", "\n \n"),
            "sa3-generate exited with exit 1 and said nothing"
        );
    }

    #[test]
    fn random_seeds_vary_and_fit_in_32_bits() {
        let seeds: std::collections::HashSet<u64> = (0..8).map(|_| random_seed()).collect();
        assert!(seeds.len() > 1);
        assert!(seeds.iter().all(|s| *s <= u64::from(u32::MAX)));
    }
}
