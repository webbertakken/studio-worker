//! Real Ideogram 4.6 dev E2E: a picture from words, and an edit of a reference picture, through the
//! torch engine on this machine's GPU, provisioning the environment and the weights on first use
//! (`docs/engines/torch.md`, "The image kind").
//!
//! Skipped unless `RUN_REAL_ENGINE_TESTS=1`.  Everything lands under `STUDIO_WORKER_MODELS_ROOT`
//! (else `~/models`).  The weights are gated: a read token of an account that accepted Ideogram's
//! licence must be at `<models root>/hf-cache/token`.  Nothing is committed; the inputs come from
//! the environment:
//!
//! - `IMAGE_PROMPT`: what to draw (optional; a default scene);
//! - `IMAGE_REFERENCES`: pictures to edit, comma-separated (optional), with `IMAGE_EDIT`, the edit;
//! - `IMAGE_OUT`: a directory the pictures are copied to (optional);
//! - `IMAGE_BUDGET_GIB`: a device-memory budget, to measure one (optional; the registry's).
//!
//! Run it through PM2: the first run builds the environment and downloads 21 GB.

use std::path::{Path, PathBuf};

use studio_worker::engine::torch::TorchEngine;
use studio_worker::engine::Engine;
use studio_worker::types::{
    ImageParams, ModelCliDefaults, ModelEngine, ModelSource, Task, TaskResult,
};

/// The registry's `ideogram-4.6-dev` row.
fn source() -> ModelSource {
    ModelSource {
        engine: ModelEngine::Torch,
        files: vec![],
        cli_defaults: ModelCliDefaults {
            cfg_scale: 1.0,
            steps: 12,
            width: 1024,
            height: 1024,
            pipeline: Some("ideogram46".into()),
            max_vram_gib: Some(
                std::env::var("IMAGE_BUDGET_GIB")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(14.0),
            ),
            ..Default::default()
        },
    }
}

fn data_url(path: &Path) -> String {
    use base64::Engine as _;
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    let media = studio_worker::engine::download::sniff_image_extension(&bytes).expect("a picture");
    format!(
        "data:image/{};base64,{}",
        if media == "jpg" { "jpeg" } else { media },
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    )
}

fn make(engine: &TorchEngine, name: &str, params: ImageParams) {
    let started = std::time::Instant::now();
    let size = (params.width, params.height);
    let result = engine
        .dispatch_with_source("ideogram-4.6-dev", Task::Image(params), &source())
        .unwrap_or_else(|e| panic!("{name}: {e:#}"));
    let TaskResult::Image { bytes, ext } = result else {
        panic!("expected a picture")
    };
    assert_eq!(ext, "webp");
    let picture = image::load_from_memory(&bytes).expect("a picture");
    assert_eq!((picture.width(), picture.height()), size);
    eprintln!(
        "[real_torch_image] {name}: {} bytes in {:.0} s",
        bytes.len(),
        started.elapsed().as_secs_f32()
    );
    if let Ok(out) = std::env::var("IMAGE_OUT") {
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(PathBuf::from(out).join(format!("{name}.webp")), &bytes).unwrap();
    }
}

#[test]
fn words_and_edits_become_pictures_of_the_size_asked() {
    if std::env::var_os("RUN_REAL_ENGINE_TESTS").is_none() {
        eprintln!("[real_torch_image] skipped: set RUN_REAL_ENGINE_TESTS=1");
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "studio_worker=info".into()))
        .with_ansi(false)
        .with_test_writer()
        .try_init();
    let models_root = std::env::var("STUDIO_WORKER_MODELS_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| studio_worker::config::default_models_root());
    let engine = TorchEngine::new(&models_root);
    let prompt = std::env::var("IMAGE_PROMPT").unwrap_or_else(|_| {
        "a cosy cluttered workshop with a red bicycle, shelves of jars and a sleeping cat".into()
    });
    make(
        &engine,
        "words",
        ImageParams {
            prompt,
            width: 1024,
            height: 768,
            seed: Some(7),
            ext: "webp".into(),
            ..Default::default()
        },
    );
    let edit = std::env::var("IMAGE_EDIT")
        .unwrap_or_else(|_| "remove the cat, keep everything else the same".into());
    for reference in std::env::var("IMAGE_REFERENCES")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
    {
        let (width, height) = image::image_dimensions(&reference).unwrap();
        // The studio's own clamp: the long edge at most 1024, sides floored to 32.
        let scale = (1024.0 / width.max(height) as f32).min(1.0);
        let floor = |side: u32| ((side as f32 * scale) as u32 / 32 * 32).max(256);
        make(
            &engine,
            &reference.file_stem().unwrap().to_string_lossy(),
            ImageParams {
                prompt: edit.clone(),
                ref_image_url: Some(data_url(&reference)),
                width: floor(width),
                height: floor(height),
                seed: Some(7),
                ext: "webp".into(),
                ..Default::default()
            },
        );
    }
}
