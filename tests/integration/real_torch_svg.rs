//! Real image-to-SVG E2E: pictures through the torch engine on this machine's GPU, provisioning
//! the environment and the weights on first use (`docs/engines/torch.md`, "The svg kind").
//!
//! Skipped unless `RUN_REAL_ENGINE_TESTS=1`.  Everything lands under `STUDIO_WORKER_MODELS_ROOT`
//! (else `~/models`).  The pictures come from the environment, so none is committed:
//!
//! - `SVG_PICTURES`: pictures to draw, comma-separated;
//! - `SVG_OUT`: a directory the drawings are copied to (optional);
//! - `SVG_TEMPERATURE`: a sampling temperature (optional; greedy when absent);
//! - `SVG_BUDGET_GIB`: a device-memory budget, to measure one (optional; the registry's 13.5).
//!
//! Run it through PM2: the first run builds the environment and downloads 6.7 GB.

use std::path::{Path, PathBuf};

use studio_worker::engine::torch::TorchEngine;
use studio_worker::engine::Engine;
use studio_worker::types::{
    ModelCliDefaults, ModelEngine, ModelSource, SvgParams, Task, TaskResult,
};

/// The registry's `unlimited-svg` row (budget measured on an RTX 4090).
fn source() -> ModelSource {
    ModelSource {
        engine: ModelEngine::Torch,
        files: vec![],
        cli_defaults: ModelCliDefaults {
            cfg_scale: 1.0,
            steps: 1,
            width: 2048,
            height: 2048,
            pipeline: Some("unlimited_svg".into()),
            max_vram_gib: Some(
                std::env::var("SVG_BUDGET_GIB")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(13.5),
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

#[test]
fn pictures_become_passive_drawings_of_their_size() {
    if std::env::var_os("RUN_REAL_ENGINE_TESTS").is_none() {
        eprintln!("[real_torch_svg] skipped: set RUN_REAL_ENGINE_TESTS=1 and SVG_PICTURES");
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "studio_worker=info".into()))
        .with_ansi(false)
        .with_test_writer()
        .try_init();
    let pictures = std::env::var("SVG_PICTURES").expect("SVG_PICTURES must name pictures");
    let models_root = std::env::var("STUDIO_WORKER_MODELS_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| studio_worker::config::default_models_root());
    let temperature = std::env::var("SVG_TEMPERATURE")
        .ok()
        .and_then(|v| v.parse().ok());
    let engine = TorchEngine::new(&models_root);
    for picture in pictures.split(',').map(str::trim).map(PathBuf::from) {
        let started = std::time::Instant::now();
        let task = Task::Svg(SvgParams {
            image_url: data_url(&picture),
            temperature,
            ext: "svg".into(),
        });
        let result = engine
            .dispatch_with_source("unlimited-svg", task, &source())
            .unwrap_or_else(|e| panic!("{}: {e:#}", picture.display()));
        let TaskResult::Svg { bytes, ext } = result else {
            panic!("expected a drawing")
        };
        assert_eq!(ext, "svg");
        studio_worker::svg::check(&bytes).expect("a passive drawing");
        let size = image::image_dimensions(&picture).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.contains(&format!("width=\"{}\" height=\"{}\"", size.0, size.1)),
            "sized in the picture's pixels"
        );
        eprintln!(
            "[real_torch_svg] {}: {} bytes in {:.0} s",
            picture.display(),
            bytes.len(),
            started.elapsed().as_secs_f32()
        );
        if let Ok(out) = std::env::var("SVG_OUT") {
            std::fs::create_dir_all(&out).unwrap();
            let name = picture.file_stem().unwrap().to_string_lossy();
            std::fs::write(PathBuf::from(out).join(format!("{name}.svg")), &bytes).unwrap();
        }
    }
}
