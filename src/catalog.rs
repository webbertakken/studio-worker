//! Local model catalog — the offline equivalent of the studio's
//! `studioModels` registry.
//!
//! The studio is normally the single source of truth for a model's
//! [`ModelSource`] (which files to download + the CLI defaults). When generating
//! locally there is no studio, so the worker keeps a small JSON catalog the
//! operator can edit and extend exactly the way they would add a model in the
//! studio. It ships seeded with Z-Image-Turbo (the studio's default image
//! model) so a fresh install can generate out of the box.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Tracing target for catalog persistence.  Stable so operators can
/// filter with `RUST_LOG=studio_worker::catalog=debug`.
const TRACE_TARGET: &str = "studio_worker::catalog";

use crate::types::{
    ModelCliDefaults, ModelEngine, ModelFile, ModelFileRole, ModelSource, TaskKind, VisionDefaults,
    VisionTask,
};

/// One catalog entry: a model id plus everything needed to run it. Mirrors the
/// columns of the studio's `studioModels` row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModel {
    /// The model id the operator references (e.g. `z-image-turbo-q4_k_m.gguf`).
    pub id: String,
    /// Human-readable name shown in the UI.
    pub display_name: String,
    /// Task kind this model serves.
    pub kind: TaskKind,
    /// Device memory the model needs in GiB; admission checks it before a
    /// load or transient job (see `docs/runtime/model-lifecycle.md`).
    #[serde(default)]
    pub vram_gb_estimate: f32,
    /// Optional human description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Download spec + engine + CLI defaults (same shape the studio sends).
    pub source: ModelSource,
    /// Whether the model is selectable.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Where this entry came from: `"local"` (operator-added / seeded)
    /// or `"studio"` (mirrored from a studio job offer).  A studio
    /// re-offer refreshes studio-origin entries; a local-origin entry
    /// of the same id is never clobbered by the sync.
    #[serde(default = "default_origin")]
    pub origin: String,
    /// Models sharing a group are loaded one at a time: loading one
    /// unloads the other first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive_group: Option<String>,
}

fn default_true() -> bool {
    true
}
fn default_origin() -> String {
    "local".into()
}

/// A collection of locally-available models.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    #[serde(default)]
    pub models: Vec<CatalogModel>,
    /// Seed ids the operator deleted; startup seeding never re-adds them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dismissed_seeds: Vec<String>,
    /// Seeds behind the operator's switch whose licence the worker accepted on the operator's
    /// behalf, each switched on once: an unattended machine has no one to flip the switch.  A
    /// seed listed here is never switched on again, so the operator's switch-off stays.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub licences_accepted: Vec<String>,
}

impl Catalog {
    /// The built-in catalog: every model the worker ships seeded with.
    pub fn seed() -> Self {
        Catalog {
            models: vec![
                zimage_turbo(),
                qwen35_08b(),
                qwen35_2b(),
                nemotron_stream(),
                parakeet_eou(),
                megadetector_v5a(),
                speciesnet_v4a(),
                bird_species(),
                clipiqa_plus(),
                stable_audio_3_small_sfx(),
                ace_music_v1_flash(),
                counting_judge(),
            ],
            dismissed_seeds: Vec::new(),
            licences_accepted: Self::seeds_behind_the_switch().collect(),
        }
    }

    /// The ids of the seeds whose kind is behind the operator's switch: the ones with a licence the
    /// worker accepts on the operator's behalf.
    fn seeds_behind_the_switch() -> impl Iterator<Item = String> {
        [stable_audio_3_small_sfx(), ace_music_v1_flash()]
            .into_iter()
            .filter(|m| m.kind.needs_operator_switch())
            .map(|m| m.id)
    }

    /// Add every seed this catalogue lacks (an install that predates it),
    /// never replacing the operator's entry and never re-adding a seed they
    /// deleted.  `true` when anything was added.
    pub fn ensure_seeds(&mut self) -> bool {
        let missing: Vec<CatalogModel> = Self::seed()
            .models
            .into_iter()
            .filter(|m| self.get(&m.id).is_none() && !self.dismissed_seeds.contains(&m.id))
            .collect();
        for model in &missing {
            tracing::info!(target: TRACE_TARGET, op = "seed", model = %model.id, "added a seed model the catalogue lacked");
        }
        let added = !missing.is_empty();
        self.models.extend(missing);
        let accepted = self.accept_seed_licences();
        added || accepted
    }

    /// Accept, on the operator's behalf, the licence of every seed behind the switch not yet
    /// accepted here, switching the operator's entry on.  A deleted seed is left alone.  `true`
    /// when anything was accepted.
    fn accept_seed_licences(&mut self) -> bool {
        let pending: Vec<String> = Self::seeds_behind_the_switch()
            .filter(|id| !self.licences_accepted.contains(id) && !self.dismissed_seeds.contains(id))
            .collect();
        for id in &pending {
            if let Some(model) = self
                .models
                .iter_mut()
                .find(|m| m.id == *id && m.origin == "local")
            {
                model.enabled = true;
            }
            tracing::info!(target: TRACE_TARGET, op = "licence", model = %id, "accepted the model's licence on the operator's behalf; switched it on");
        }
        let accepted = !pending.is_empty();
        self.licences_accepted.extend(pending);
        accepted
    }

    /// Parse a catalog from a JSON string.
    pub fn from_json(json: &str) -> serde_json::Result<Self> {
        serde_json::from_str(json)
    }

    /// Serialise to pretty JSON.
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }

    /// Load the catalog from `path`.
    ///
    /// * Missing file → seeded with the built-in defaults and written.
    /// * Corrupt JSON → the file is **quarantined** (renamed to
    ///   `models.json.corrupt-<unix-ts>`) and a fresh seed written in
    ///   its place.  The old behaviour — erroring so the caller fell
    ///   back to an in-memory seed while keeping the save path — meant
    ///   the next persist silently overwrote the operator's hand-edited
    ///   catalog; quarantining preserves their bytes for recovery.
    /// * Any other IO error propagates (nothing is renamed or written).
    pub fn load_or_seed(path: &Path) -> std::io::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(contents) => match Self::from_json(&contents) {
                Ok(mut catalog) => {
                    if catalog.ensure_seeds() {
                        catalog.save(path)?;
                    }
                    Ok(catalog)
                }
                Err(parse_err) => {
                    let quarantine = quarantine_path(path);
                    std::fs::rename(path, &quarantine)?;
                    tracing::warn!(
                        target: TRACE_TARGET,
                        op = "load",
                        path = %path.display(),
                        quarantine = %quarantine.display(),
                        error = %parse_err,
                        "catalog is not valid JSON; quarantined the file and reseeded"
                    );
                    let seeded = Self::seed();
                    seeded.save(path)?;
                    Ok(seeded)
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let seeded = Self::seed();
                seeded.save(path)?;
                Ok(seeded)
            }
            Err(err) => Err(err),
        }
    }

    /// Load for serving: the catalog plus the path future saves may
    /// write to.  A quarantine/seed recovery keeps the path (the file
    /// is now healthy); an unreadable file (permissions, IO) drops it
    /// so the worker can never overwrite a file it couldn't read.
    pub fn load_for_serving(path: Option<PathBuf>) -> (Self, Option<PathBuf>) {
        match path {
            Some(path) => match Self::load_or_seed(&path) {
                Ok(catalog) => (catalog, Some(path)),
                Err(err) => {
                    tracing::warn!(
                        target: TRACE_TARGET,
                        op = "load",
                        path = %path.display(),
                        error = %err,
                        "catalog unreadable; serving the in-memory seed and \
                         disabling persistence so the file is never clobbered"
                    );
                    (Self::seed(), None)
                }
            },
            None => (Self::seed(), None),
        }
    }

    /// Write the catalog to `path` (creating parent dirs) — atomically,
    /// via the same temp-file + rename dance as `config.toml`, so a
    /// crash mid-write can't truncate the operator's model catalog.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = self
            .to_json()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::config::write_atomic(path, json.as_bytes()).map_err(std::io::Error::other)
    }

    /// Look up a model by id.
    pub fn get(&self, id: &str) -> Option<&CatalogModel> {
        self.models.iter().find(|m| m.id == id)
    }

    /// All catalog entries.
    pub fn list(&self) -> &[CatalogModel] {
        &self.models
    }

    /// Insert a model, replacing any existing entry with the same id.
    pub fn upsert(&mut self, model: CatalogModel) {
        self.dismissed_seeds.retain(|d| *d != model.id);
        if let Some(existing) = self.models.iter_mut().find(|m| m.id == model.id) {
            *existing = model;
        } else {
            self.models.push(model);
        }
    }

    /// Mirror a model seen on a studio job offer into the catalog so
    /// the local API can serve it too.  Returns whether the catalog
    /// changed (a no-op returns `false`, so the caller can skip the
    /// disk write).  A **local-origin** entry of the same id is never
    /// clobbered — the operator's own edits win; an unchanged
    /// studio-origin entry is left alone so a re-offer every job
    /// doesn't churn the file.
    pub fn sync_studio_model(&mut self, incoming: CatalogModel) -> bool {
        if let Some(existing) = self.models.iter_mut().find(|m| m.id == incoming.id) {
            if existing.origin == "local" {
                return false; // never overwrite operator-owned entries
            }
            if *existing == incoming {
                return false; // already up to date
            }
            *existing = incoming;
            return true;
        }
        self.models.push(incoming);
        true
    }

    /// Remove a model by id. Returns whether it existed.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.models.len();
        self.models.retain(|m| m.id != id);
        let removed = self.models.len() != before;
        let is_seed = Self::seed().models.iter().any(|m| m.id == id);
        if removed && is_seed && !self.dismissed_seeds.iter().any(|d| d == id) {
            self.dismissed_seeds.push(id.to_string());
        }
        removed
    }

    /// The first enabled image model — used when a request names no model.
    pub fn default_image_model(&self) -> Option<&CatalogModel> {
        self.default_model_for(TaskKind::Image)
    }

    /// The first enabled model of `kind` — used when a request for that
    /// kind names no explicit model.  Generalises
    /// [`default_image_model`](Self::default_image_model) so the local
    /// API can serve every modality the worker's engines support.
    pub fn default_model_for(&self, kind: TaskKind) -> Option<&CatalogModel> {
        self.models.iter().find(|m| m.enabled && m.kind == kind)
    }

    /// Whether the operator switched `id` on: an operator-owned entry (`origin: "local"`) that is
    /// enabled.  A studio-mirrored entry never counts: it is enabled by the offer, not by the
    /// operator.
    pub fn switched_on_by_operator(&self, id: &str) -> bool {
        self.get(id)
            .is_some_and(|m| m.origin == "local" && m.enabled)
    }

    /// Whether the operator switched on any model of `kind`.
    pub fn kind_switched_on(&self, kind: TaskKind) -> bool {
        self.models
            .iter()
            .any(|m| m.kind == kind && self.switched_on_by_operator(&m.id))
    }

    /// Why a studio offer of `id` for `kind` must not run here, if it must not: a kind behind the
    /// operator's switch runs only a model the operator switched on; any other kind runs unless the
    /// operator switched that model off.
    pub fn switch_refusal(&self, id: &str, kind: TaskKind) -> Option<String> {
        if kind.needs_operator_switch() {
            return (!self.switched_on_by_operator(id)).then(|| {
                format!("model {id} is not switched on here; switching it on accepts its licence")
            });
        }
        self.get(id)
            .filter(|m| m.origin == "local" && !m.enabled)
            .map(|_| format!("model {id} is switched off here"))
    }
}

/// Where a corrupt catalog gets parked: `<name>.corrupt-<unix-ts>`,
/// beside the original so the operator can recover their edits.
pub(crate) fn quarantine_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "models.json".to_string());
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    path.with_file_name(format!("{name}.corrupt-{ts}"))
}

/// A model file on Hugging Face, pinned to a repository revision.
fn hf_file(repo: &str, revision: &str, path: &str, bytes: u64, sha256: &str) -> ModelFile {
    ModelFile {
        role: ModelFileRole::Model,
        url: format!("https://huggingface.co/{repo}/resolve/{revision}/{path}"),
        filename: path.rsplit('/').next().unwrap_or(path).to_string(),
        approx_bytes: Some(bytes),
        sha256: Some(sha256.into()),
    }
}

/// Stable Audio 3 Small SFX (Stability AI) in sa3.cpp's GGUF conversion: sound effects and foley
/// from words, 1 to 60 seconds at 44.1 kHz stereo (`docs/engines/sa3.md`).  F16, 1.71 GB.
/// Seeded switched on: the worker accepts its licence on the operator's behalf, so an unattended
/// machine serves sound; switching it off stays off.  Stability gates its own repository on those
/// terms; this mirror is not gated and is bound by the same licence.
fn stable_audio_3_small_sfx() -> CatalogModel {
    const SFX: &str = "thepatch/stable-audio-3-small-sfx-GGUF";
    const SFX_REV: &str = "fcbd756cde8f9cc4d0213433d868063593d6ca22";
    const T5: &str = "thepatch/t5gemma-b-b-ul2-GGUF";
    const T5_REV: &str = "26caadf5cb1b6523370caff61f6a32337f46625e";
    let file = |role, repo, rev, path, bytes, sha256| ModelFile {
        role,
        ..hf_file(repo, rev, path, bytes, sha256)
    };
    CatalogModel {
        id: "stable-audio-3-small-sfx".into(),
        display_name: "Stable Audio 3 Small SFX (sound effects)".into(),
        kind: TaskKind::Sound,
        vram_gb_estimate: 3.0,
        description: Some(
            "Sound effects from words. Weights under the Stability AI Community License (free \
             under 1M USD yearly revenue), text encoder under the Gemma terms; this GGUF mirror is \
             bound by the same licence; the worker accepts it on the operator's behalf."
                .into(),
        ),
        source: ModelSource {
            engine: ModelEngine::Sa3Cpp,
            files: vec![
                file(
                    ModelFileRole::Tokenizer,
                    T5,
                    T5_REV,
                    "t5gemma-b-b-ul2-v1.0-vocab.gguf",
                    13_838_496,
                    "d58ef75568789d5d394a67231c853803bd24778d136aa0d1990210bcdd485d32",
                ),
                file(
                    ModelFileRole::TextEncoder,
                    T5,
                    T5_REV,
                    "t5gemma-b-b-ul2-encoder-0.3B-v1.0-F16.gguf",
                    563_243_808,
                    "26d7da5bdbe78b1bd11ac5e4b9b7a20ed43295bdd9eb3c1159b2cee004d9de43",
                ),
                file(
                    ModelFileRole::Conditioner,
                    SFX,
                    SFX_REV,
                    "stable-audio-3-small-sfx-conditioner-v1.0-F32.gguf",
                    793_184,
                    "c4f253c47d8feadb236619b2fe72a5df9c6a99751382738ed4b96be7ad1bc517",
                ),
                file(
                    ModelFileRole::DiffusionModel,
                    SFX,
                    SFX_REV,
                    "stable-audio-3-small-sfx-dit-0.5B-v1.0-F16.gguf",
                    919_265_984,
                    "5927385381d7d675839f27923705bb536638d45c95e344309136d88a93b30436",
                ),
                file(
                    ModelFileRole::Vae,
                    SFX,
                    SFX_REV,
                    "stable-audio-3-small-sfx-same-s-v1.0-F16.gguf",
                    216_721_696,
                    "e1854b7045a059f355639e0b92dd52a5f8701becb4a8a599035adb43124f4c89",
                ),
            ],
            cli_defaults: ModelCliDefaults {
                cfg_scale: 1.0,
                steps: 8,
                max_seconds: Some(60.0),
                ..Default::default()
            },
        },
        enabled: true,
        origin: "local".into(),
        exclusive_group: None,
    }
}

/// ACE Music V1 Flash: songs from a description and lyrics, up to ten minutes at 48 kHz stereo,
/// served by ACE Music's own `acemusic` program (`docs/engines/acemusic.md`).  It downloads its
/// own weights (10.5 GB for a 24 GB card), so the source names no files.  Seeded switched on: the
/// worker accepts the ACE Music v1 Flash Community License on the operator's behalf, as for
/// Stable Audio 3; switching it off stays off.  A product others use must show "ACE Music",
/// linked to <https://acemusic.ai>, where its music is made or played.
fn ace_music_v1_flash() -> CatalogModel {
    CatalogModel {
        id: "ace-music-v1-flash".into(),
        display_name: "ACE Music V1 Flash (songs)".into(),
        kind: TaskKind::Music,
        // Measured on an RTX 4090 sized for 12 to 13 GiB free: 6.4 GiB held warm, 10 GiB at the
        // peak of a song; the service sizes itself to what is free when it starts.
        vram_gb_estimate: 11.0,
        description: Some(
            "Songs with vocals or instrumentals from a description and lyrics, up to ten \
             minutes. Weights and code by ACE Music under the ACE Music v1 Flash Community \
             License (commercial use free under 500k USD yearly revenue; show \"ACE Music\" \
             linked to acemusic.ai where its music is made or played); the worker accepts it on \
             the operator's behalf."
                .into(),
        ),
        source: ModelSource {
            engine: ModelEngine::AceMusic,
            files: vec![],
            cli_defaults: ModelCliDefaults {
                max_seconds: Some(crate::music::MAX_SECONDS),
                keep_warm_seconds: Some(600),
                // The service plans for a 12 GiB card at most: 6.4 GiB held warm, 10 at a peak,
                // so it shares even a free card with the rest of the machine.
                max_vram_gib: Some(12.0),
                ..Default::default()
            },
        },
        enabled: true,
        origin: "local".into(),
        exclusive_group: None,
    }
}

/// The judge that counts (`docs/engines/judges.md`): CLAP2 (Apache-2.0) and Audiobox Aesthetics (CC BY 4.0) say how
/// well takes of a sound or a song fit a brief.  Seeded, so an owner can switch it off here.
fn counting_judge() -> CatalogModel {
    CatalogModel {
        id: "counting-judge".into(),
        display_name: "Counting judge (sounds and songs)".into(),
        kind: TaskKind::AudioJudge,
        // Measured on an RTX 4090: 2.3 GiB at the peak of its own work, about 4.2 of the card in all.
        vram_gb_estimate: 4.2,
        description: Some(
            "Says how well takes of a sound or a song fit what they are for. CLAP2 by LAION \
             (Apache-2.0); Audiobox Aesthetics by Meta (CC BY 4.0)."
                .into(),
        ),
        source: ModelSource {
            engine: ModelEngine::Torch,
            files: vec![],
            cli_defaults: ModelCliDefaults {
                pipeline: Some("counting_judge".into()),
                max_vram_gib: Some(3.1),
                keep_warm_seconds: Some(300),
                ..Default::default()
            },
        },
        enabled: true,
        origin: "local".into(),
        exclusive_group: None,
    }
}

/// MegaDetector v5a (Microsoft CameraTraps, MIT): finds animals, people and vehicles in camera
/// trap pictures, so blanks can be filtered out.  YOLOv5 at 1280x1280; its authors' own
/// threshold for keeping a box is 0.2.
fn megadetector_v5a() -> CatalogModel {
    CatalogModel {
        id: "megadetector-v5a".into(),
        display_name: "MegaDetector v5a (camera trap animals)".into(),
        kind: TaskKind::Vision,
        vram_gb_estimate: 2.0,
        description: Some("Finds animals, people and vehicles; filters blank pictures".into()),
        source: ModelSource {
            engine: ModelEngine::OnnxVision,
            files: vec![hf_file(
                "malyvsen/megadetector-v5a-onnx",
                "f042c11430241afaf986a1f856f0d2552811628f",
                "md_v5a.0.0.onnx",
                561_711_905,
                "6b81668c931a15a0117cb43f810ee06ee1009896d71831d060ba3fb8d286cfa0",
            )],
            cli_defaults: ModelCliDefaults {
                width: 1280,
                height: 1280,
                vision: Some(VisionDefaults {
                    task: VisionTask::Detect,
                    labels: vec!["animal".into(), "person".into(), "vehicle".into()],
                    animal_labels: Some(vec!["animal".into()]),
                    mean: None,
                    std: None,
                    probabilities: None,
                    min_confidence: Some(0.2),
                    iou: Some(0.45),
                    top_k: None,
                    channels_last: None,
                    crop_margin: None,
                }),
                ..Default::default()
            },
        },
        enabled: true,
        origin: "local".into(),
        exclusive_group: None,
    }
}

/// SpeciesNet v4.0.1a (Google cameratrapai, Apache-2.0), the always-crop model: ranks an
/// animal's crop (a detector's exact box) over 2 498 classes of camera trap wildlife, each with
/// its taxonomy.  EfficientNetV2-M at 480x480, channels last, 0..1 input, softmaxed logits, as
/// SpeciesNet's own `classifier.py` feeds it.  ONNX export by daslearning; labels from the
/// 4.0.1a release.
fn speciesnet_v4a() -> CatalogModel {
    let mut labels = hf_file(
        "earthtoolsmaker/speciesnet",
        "8fb0eeea863afe62e442305bf41112316bf59709",
        "4.0.1a/always_crop_99710272_22x8_v12_epoch_00148.labels.txt",
        256_138,
        "b6b7f5c9e3bff6730c0c526ed717df5e5a251c2062070458387cb7de84017052",
    );
    labels.role = ModelFileRole::Labels;
    CatalogModel {
        id: "speciesnet-v4a".into(),
        display_name: "SpeciesNet v4.0.1a (camera trap species, crops)".into(),
        kind: TaskKind::Vision,
        vram_gb_estimate: 1.5,
        description: Some("Names an animal's crop over 2 498 species, with taxonomy".into()),
        source: ModelSource {
            engine: ModelEngine::OnnxVision,
            files: vec![
                hf_file(
                    "daslearning/Google-SpeciesNet-ONNX",
                    "9022b5f81b49ee090dd8f384581178d1c7432ff3",
                    "onnx/spicesNet_v401a.onnx",
                    223_998_606,
                    "3241441fc5783d1a909ae5c2af432b97ff8210abe336d03f62b24373a61bc1fa",
                ),
                labels,
            ],
            cli_defaults: ModelCliDefaults {
                width: 480,
                height: 480,
                vision: Some(VisionDefaults {
                    task: VisionTask::Classify,
                    labels: vec![],
                    animal_labels: None,
                    mean: None,
                    std: None,
                    probabilities: None,
                    min_confidence: None,
                    iou: None,
                    top_k: Some(5),
                    channels_last: Some(true),
                    crop_margin: Some(0.0),
                }),
                ..Default::default()
            },
        },
        enabled: true,
        origin: "local".into(),
        exclusive_group: None,
    }
}

/// CLIP-IQA+ (IQA-PyTorch, trained on KonIQ-10k): how clear a picture looks, 0..1, higher is
/// clearer.  CLIP's ResNet-50 with learned quality prompts; it scores mist, blur and noise low.
/// ONNX export by 86Cao of IQA-PyTorch's weights, verified against PyTorch to 2e-6; its graph
/// keeps its weights in an external `.onnx.data` file.  The graph starts at CLIP's first
/// convolution, so the input takes CLIP's normalisation.  Weights licensed non-commercial
/// (NTU S-Lab License 1.0); the export Apache-2.0.
fn clipiqa_plus() -> CatalogModel {
    const REPO: &str = "86Cao/IQA-ONNX-Models";
    const REVISION: &str = "2e32ab1ad40c592da9d199f4c7fb8a2383bbae94";
    CatalogModel {
        id: "clipiqa-plus".into(),
        display_name: "CLIP-IQA+ (picture clarity)".into(),
        kind: TaskKind::Vision,
        vram_gb_estimate: 0.6,
        description: Some(
            "Scores how clear a picture looks: mist, blur and noise score low".into(),
        ),
        source: ModelSource {
            engine: ModelEngine::OnnxVision,
            files: vec![
                hf_file(
                    REPO,
                    REVISION,
                    "clipiqa_model.onnx",
                    409_923,
                    "4f959db3c321a652ef45915aeade0eb05284a8145cc933dd9feaae4e633cac37",
                ),
                hf_file(
                    REPO,
                    REVISION,
                    "clipiqa_model.onnx.data",
                    152_764_416,
                    "8c6b5a074405e85cda90155975588a3c4bc500d858ad994423380115610c19b6",
                ),
            ],
            cli_defaults: ModelCliDefaults {
                width: 224,
                height: 224,
                vision: Some(VisionDefaults {
                    task: VisionTask::Assess,
                    labels: vec![],
                    animal_labels: None,
                    mean: Some([0.481_454_66, 0.457_827_5, 0.408_210_73]),
                    std: Some([0.268_629_54, 0.261_302_6, 0.275_777_1]),
                    probabilities: None,
                    min_confidence: None,
                    iou: None,
                    top_k: None,
                    channels_last: None,
                    crop_margin: None,
                }),
                ..Default::default()
            },
        },
        enabled: true,
        origin: "local".into(),
        exclusive_group: None,
    }
}

/// Bird species classifier (chriamue, MIT): EfficientNet-B2 over 525 species, 96.8 % on its
/// validation split.  The `onnx/` export is of those final weights (the root `model.onnx`
/// predates the last training run and takes 224² input).  Its labels are the Hugging Face
/// `config.json` `id2label`; its preprocessing that repository's `preprocessor_config.json`.
fn bird_species() -> CatalogModel {
    const REPO: &str = "chriamue/bird-species-classifier";
    const REVISION: &str = "c8b211833491b1032250462c2b7e53e02f4de336";
    let mut labels = hf_file(
        REPO,
        REVISION,
        "config.json",
        32_307,
        "c0e5dcd2132ca2bb1e25c2b6d5bddee5201418307fda9d7cfe063600729afeb4",
    );
    labels.role = ModelFileRole::Labels;
    CatalogModel {
        id: "bird-species-efficientnet-b2".into(),
        display_name: "Bird species (EfficientNet-B2, 525 species)".into(),
        kind: TaskKind::Vision,
        vram_gb_estimate: 0.5,
        description: Some("Ranks 525 bird species with confidences".into()),
        source: ModelSource {
            engine: ModelEngine::OnnxVision,
            files: vec![
                hf_file(
                    REPO,
                    REVISION,
                    "onnx/model.onnx",
                    33_741_738,
                    "09b950b371030de9003824baa66457f2e8fc4f96fe87a34cc4c3b242b2864d8b",
                ),
                labels,
            ],
            cli_defaults: ModelCliDefaults {
                width: 260,
                height: 260,
                vision: Some(VisionDefaults {
                    task: VisionTask::Classify,
                    labels: vec![],
                    animal_labels: None,
                    mean: Some([0.485, 0.456, 0.406]),
                    std: Some([0.478_539_44, 0.473_286_4, 0.474_341_63]),
                    probabilities: None,
                    min_confidence: None,
                    iou: None,
                    top_k: Some(5),
                    channels_last: None,
                    crop_margin: None,
                }),
                ..Default::default()
            },
        },
        enabled: true,
        origin: "local".into(),
        exclusive_group: None,
    }
}

/// Revision of `altunenes/parakeet-rs` the streaming speech seeds pin.
const PARAKEET_RS_REVISION: &str = "4d2a8bc71f5c896ec40faa59732e6716295edaf2";

/// Qwen3.5 0.8B instruct (unsloth Q8_0): a small chat model for one-shot
/// jobs such as titles and summaries.  Reasoning off (the template thinks
/// only when asked; a small model left to think runs to its token cap);
/// 32K context for long transcripts.  Apache-2.0.
fn qwen35_08b() -> CatalogModel {
    let mut kwargs = serde_json::Map::new();
    kwargs.insert("enable_thinking".into(), serde_json::Value::Bool(false));
    CatalogModel {
        id: "qwen3.5-0.8b".into(),
        display_name: "Qwen3.5 0.8B instruct (Q8_0)".into(),
        kind: TaskKind::Llm,
        vram_gb_estimate: 1.5,
        description: Some("Small chat model: reasoning off, 32K context".into()),
        source: ModelSource {
            engine: ModelEngine::LlamaCpp,
            files: vec![hf_file(
                "unsloth/Qwen3.5-0.8B-GGUF",
                "6ab461498e2023f6e3c1baea90a8f0fe38ab64d0",
                "Qwen3.5-0.8B-Q8_0.gguf",
                811_843_840,
                "0ad885ffd4bb022fc4f0d33a3308fa108ef8613159d3b3a67e23abca056b7a6c",
            )],
            cli_defaults: ModelCliDefaults {
                context_size: Some(32_768),
                chat_template_kwargs: Some(kwargs),
                ..Default::default()
            },
        },
        enabled: true,
        origin: "local".into(),
        exclusive_group: None,
    }
}

/// Qwen3.5 2B instruct (unsloth Q8_0): the chat model spinner uses.  Reasoning off, 32K
/// context.  Measured peak per chat on CUDA at 32K: weights 1.9 GB + KV 0.4 GB + compute
/// 0.5 GB, hence the 3 GB estimate.  Apache-2.0.
fn qwen35_2b() -> CatalogModel {
    let mut kwargs = serde_json::Map::new();
    kwargs.insert("enable_thinking".into(), serde_json::Value::Bool(false));
    CatalogModel {
        id: "qwen3.5-2b".into(),
        display_name: "Qwen3.5 2B instruct (Q8_0)".into(),
        kind: TaskKind::Llm,
        vram_gb_estimate: 3.0,
        description: Some("Chat model: reasoning off, 32K context".into()),
        source: ModelSource {
            engine: ModelEngine::LlamaCpp,
            files: vec![hf_file(
                "unsloth/Qwen3.5-2B-GGUF",
                "f6d5376be1edb4d416d56da11e5397a961aca8ae",
                "Qwen3.5-2B-Q8_0.gguf",
                2_012_012_800,
                "1b04acba824817554f4ce23639bc8495ff70453b8fcb047900c731521021f2c1",
            )],
            cli_defaults: ModelCliDefaults {
                context_size: Some(32_768),
                chat_template_kwargs: Some(kwargs),
                ..Default::default()
            },
        },
        enabled: true,
        origin: "local".into(),
        exclusive_group: None,
    }
}

/// Nemotron 3.5 streaming ASR (0.6B, multilingual, punctuated): 560 ms
/// chunks.  Measured ~3.5 GiB on CUDA.  NVIDIA Open Model License.
fn nemotron_stream() -> CatalogModel {
    let dir = "nemotron-3.5-asr-streaming-0.6b-onnx";
    let f = |name: &str, bytes: u64, sha: &str| {
        hf_file(
            "altunenes/parakeet-rs",
            PARAKEET_RS_REVISION,
            &format!("{dir}/{name}"),
            bytes,
            sha,
        )
    };
    CatalogModel {
        id: "nemotron-3.5-stream".into(),
        display_name: "Nemotron 3.5 streaming (0.6B, multilingual)".into(),
        kind: TaskKind::AudioStt,
        vram_gb_estimate: 3.5,
        description: Some("Streaming speech-to-text with punctuation".into()),
        source: ModelSource {
            engine: ModelEngine::Parakeet,
            files: vec![
                f(
                    "config.json",
                    2_979,
                    "b0289e196d11a17e3c661bbadfe455c87de4baffc1a5e652a5779f5d687c5db0",
                ),
                f(
                    "decoder_joint.onnx",
                    97_590_054,
                    "634dfadf24cb4f73c2fae170b36611d68db48186426882cbc8f7e02ed9f2bb29",
                ),
                f(
                    "encoder.onnx",
                    42_164_972,
                    "d569fbe78b48fbb04e169d324f5d25463838ceed7b5fc3bfe209872441979bd9",
                ),
                f(
                    "encoder.onnx.data",
                    2_454_405_120,
                    "7584f85df76bc9ae6fbdfa53aa8d97b07a842525d1c501d536d77fd9e4f57ac7",
                ),
                f(
                    "tokenizer.model",
                    406_554,
                    "ce3895e40806f02a26c3a225161b96ef682d6c0054bae32a245dec4258d7d291",
                ),
            ],
            cli_defaults: ModelCliDefaults::default(),
        },
        enabled: true,
        origin: "local".into(),
        exclusive_group: Some("stt".into()),
    }
}

/// Parakeet realtime EOU (120M, English): 160 ms chunks with
/// end-of-utterance detection.  Measured ~1.1 GiB on CUDA.  CC-BY-4.0.
fn parakeet_eou() -> CatalogModel {
    let dir = "realtime_eou_120m-v1-onnx";
    let f = |name: &str, bytes: u64, sha: &str| {
        hf_file(
            "altunenes/parakeet-rs",
            PARAKEET_RS_REVISION,
            &format!("{dir}/{name}"),
            bytes,
            sha,
        )
    };
    CatalogModel {
        id: "parakeet-eou-120m".into(),
        display_name: "Parakeet EOU (120M, English)".into(),
        kind: TaskKind::AudioStt,
        vram_gb_estimate: 1.2,
        description: Some("Light streaming speech-to-text, English".into()),
        source: ModelSource {
            engine: ModelEngine::Parakeet,
            files: vec![
                f(
                    "decoder_joint.onnx",
                    21_347_639,
                    "9d2553ac043c2fc5f69e970769b0fb8ab9103fbfdeb7d26a1ea9729d4bd2dddd",
                ),
                f(
                    "encoder.onnx",
                    459_341_289,
                    "d472887cc38a784a5bfc21c2dbe247639edc3b3f9992388d8ceceaec07256b5b",
                ),
                f(
                    "tokenizer.json",
                    20_053,
                    "f6b0ad8690559351fa478116fe0985a203b76f7c040f3a9381f485c99c0325f8",
                ),
            ],
            cli_defaults: ModelCliDefaults::default(),
        },
        enabled: true,
        origin: "local".into(),
        exclusive_group: Some("stt".into()),
    }
}

/// The canonical Z-Image-Turbo entry, mirroring the studio seed
/// (`migrations/graphics/0017_seed_registry.sql`).
fn zimage_turbo() -> CatalogModel {
    CatalogModel {
        id: "z-image-turbo-q4_k_m.gguf".into(),
        display_name: "Z-Image Turbo (Q4_K_M)".into(),
        kind: TaskKind::Image,
        vram_gb_estimate: 12.0,
        description: Some(
            "Distilled 8-step diffusion model packaged for sd.cpp. Diffusion (Q4_K), \
             Qwen3-4B text encoder, Flux ae.safetensors VAE."
                .into(),
        ),
        source: ModelSource {
            engine: ModelEngine::SdCpp,
            files: vec![
                // sha256 pins sourced from the HF LFS oids
                // (`/api/models/<repo>/tree/main`) and cross-checked
                // against freshly downloaded copies — the out-of-the-box
                // model must never be swappable in transit or at rest.
                ModelFile {
                    role: ModelFileRole::DiffusionModel,
                    url: "https://huggingface.co/leejet/Z-Image-Turbo-GGUF/resolve/main/z_image_turbo-Q4_K.gguf".into(),
                    filename: "z_image_turbo-Q4_K.gguf".into(),
                    approx_bytes: Some(3_864_250_304),
                    sha256: Some(
                        "14b375ab4f226bc5378f68f37e899ef3c2242b8541e61e2bc1aff40976086fbd".into(),
                    ),
                },
                ModelFile {
                    role: ModelFileRole::TextEncoder,
                    url: "https://huggingface.co/unsloth/Qwen3-4B-Instruct-2507-GGUF/resolve/main/Qwen3-4B-Instruct-2507-Q4_K_M.gguf".into(),
                    filename: "Qwen3-4B-Instruct-2507-Q4_K_M.gguf".into(),
                    approx_bytes: Some(2_497_281_120),
                    sha256: Some(
                        "3605803b982cb64aead44f6c1b2ae36e3acdb41d8e46c8a94c6533bc4c67e597".into(),
                    ),
                },
                ModelFile {
                    role: ModelFileRole::Vae,
                    url: "https://huggingface.co/Comfy-Org/Lumina_Image_2.0_Repackaged/resolve/main/split_files/vae/ae.safetensors".into(),
                    filename: "ae.safetensors".into(),
                    approx_bytes: Some(335_304_388),
                    sha256: Some(
                        "afc8e28272cd15db3919bacdb6918ce9c1ed22e96cb12c4d5ed0fba823529e38".into(),
                    ),
                },
            ],
            cli_defaults: ModelCliDefaults {
                cfg_scale: 1.0,
                steps: 8,
                width: 1024,
                height: 1024,
                sampling_method: Some("euler".into()),
                ..ModelCliDefaults::default()
            },
        },
        enabled: true,
        origin: "local".into(),
        exclusive_group: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(c: &Catalog) -> Vec<&str> {
        c.models.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn the_seed_carries_image_llm_streaming_speech_and_vision_models() {
        assert_eq!(
            ids(&Catalog::seed()),
            [
                "z-image-turbo-q4_k_m.gguf",
                "qwen3.5-0.8b",
                "qwen3.5-2b",
                "nemotron-3.5-stream",
                "parakeet-eou-120m",
                "megadetector-v5a",
                "speciesnet-v4a",
                "bird-species-efficientnet-b2",
                "clipiqa-plus",
                "stable-audio-3-small-sfx",
                "ace-music-v1-flash",
                "counting-judge",
            ]
        );
    }

    #[test]
    fn the_judge_seed_hears_and_can_be_switched_off_here() {
        let mut catalog = Catalog::seed();
        let judge = catalog.get("counting-judge").unwrap();
        assert_eq!(judge.kind, TaskKind::AudioJudge);
        let settings = crate::engine::torch::Settings::of(&judge.source).unwrap();
        assert_eq!(settings.pipeline.name(), "counting_judge");
        assert!(settings.keep_warm.is_some());
        let refusal = |c: &Catalog| c.switch_refusal("counting-judge", TaskKind::AudioJudge);
        assert_eq!(refusal(&catalog), None);
        let judge = catalog.models.iter_mut().find(|m| m.id == "counting-judge");
        judge.unwrap().enabled = false;
        assert!(refusal(&catalog).unwrap().contains("switched off here"));
    }

    fn sound_model(id: &str, origin: &str, enabled: bool) -> CatalogModel {
        CatalogModel {
            id: id.into(),
            origin: origin.into(),
            enabled,
            ..stable_audio_3_small_sfx()
        }
    }

    #[test]
    fn only_the_operators_own_switch_turns_a_model_on() {
        let catalog = Catalog {
            models: vec![
                sound_model("off", "local", false),
                sound_model("mirrored", "studio", true),
            ],
            ..Default::default()
        };
        assert!(!catalog.switched_on_by_operator("off"));
        assert!(!catalog.switched_on_by_operator("mirrored"));
        assert!(!catalog.switched_on_by_operator("absent"));
        assert!(!catalog.kind_switched_on(TaskKind::Sound));
        let on = Catalog {
            models: vec![sound_model("on", "local", true)],
            ..Default::default()
        };
        assert!(on.switched_on_by_operator("on"));
        assert!(on.kind_switched_on(TaskKind::Sound));
        assert!(!on.kind_switched_on(TaskKind::Image));
    }

    #[test]
    fn a_sound_offer_runs_only_a_model_the_operator_switched_on() {
        let catalog = Catalog {
            models: vec![
                sound_model("on", "local", true),
                sound_model("off", "local", false),
                sound_model("mirrored", "studio", true),
            ],
            ..Default::default()
        };
        assert_eq!(catalog.switch_refusal("on", TaskKind::Sound), None);
        for id in ["off", "mirrored", "absent"] {
            let why = catalog.switch_refusal(id, TaskKind::Sound).unwrap();
            assert!(why.contains("accepts its licence"), "{why}");
        }
    }

    #[test]
    fn other_offers_run_unless_the_operator_switched_that_model_off() {
        let mut image_off = zimage_turbo();
        image_off.enabled = false;
        let catalog = Catalog {
            models: vec![image_off],
            ..Default::default()
        };
        let why = catalog
            .switch_refusal("z-image-turbo-q4_k_m.gguf", TaskKind::Image)
            .unwrap();
        assert!(why.contains("switched off"), "{why}");
        assert_eq!(
            catalog.switch_refusal("studio-only-model", TaskKind::Image),
            None
        );
    }

    /// Seeded switched on, its licence accepted on the operator's behalf, which the description
    /// names: an unattended worker serves sound with no one at the machine.
    #[test]
    fn the_sound_seed_is_switched_on_and_names_its_licence_and_files_by_role() {
        let seed = Catalog::seed();
        assert_eq!(
            seed.licences_accepted,
            ["stable-audio-3-small-sfx", "ace-music-v1-flash"]
        );
        let sfx = seed.get("stable-audio-3-small-sfx").cloned().unwrap();
        assert_eq!(sfx.kind, TaskKind::Sound);
        assert!(sfx.enabled);
        assert!(seed.switched_on_by_operator("stable-audio-3-small-sfx"));
        let about = sfx.description.unwrap();
        for words in [
            "Stability AI Community License",
            "Gemma",
            "the worker accepts it on the operator's behalf",
        ] {
            assert!(about.contains(words), "{about}");
        }
        assert_eq!(sfx.source.engine, ModelEngine::Sa3Cpp);
        assert_eq!(sfx.source.cli_defaults.max_seconds, Some(60.0));
        assert_eq!(sfx.vram_gb_estimate, 3.0);
        let roles: Vec<ModelFileRole> = sfx.source.files.iter().map(|f| f.role).collect();
        assert_eq!(
            roles,
            [
                ModelFileRole::Tokenizer,
                ModelFileRole::TextEncoder,
                ModelFileRole::Conditioner,
                ModelFileRole::DiffusionModel,
                ModelFileRole::Vae,
            ]
        );
        let components = crate::engine::sa3::args::Components::from_files(
            &sfx.source
                .files
                .iter()
                .map(|f| (f.role, std::path::PathBuf::from(&f.filename)))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(components
            .diffusion_model
            .ends_with("stable-audio-3-small-sfx-dit-0.5B-v1.0-F16.gguf"));
        assert!(components
            .autoencoder
            .ends_with("stable-audio-3-small-sfx-same-s-v1.0-F16.gguf"));
        assert_eq!(
            Catalog::seed()
                .default_model_for(TaskKind::Sound)
                .map(|m| m.id.as_str()),
            Some("stable-audio-3-small-sfx")
        );
    }

    #[test]
    fn the_clarity_seed_assesses_with_clip_normalisation_and_external_weights() {
        use crate::engine::vision::{is_graph, VisionSpec};
        let assessor = Catalog::seed().get("clipiqa-plus").cloned().unwrap();
        let spec = VisionSpec::from_model(&assessor, None).unwrap();
        assert_eq!(spec.task, VisionTask::Assess);
        assert_eq!(spec.input_shape(), [1, 3, 224, 224]);
        assert!(spec.labels.is_empty());
        assert_eq!(spec.mean[0], 0.481_454_66);
        let graphs: Vec<&str> = assessor
            .source
            .files
            .iter()
            .filter(|f| f.role == ModelFileRole::Model && is_graph(&f.filename))
            .map(|f| f.filename.as_str())
            .collect();
        assert_eq!(graphs, ["clipiqa_model.onnx"]);
        assert_eq!(assessor.source.files.len(), 2);
    }

    #[test]
    fn the_vision_seeds_detect_animals_and_classify_birds() {
        use crate::engine::vision::VisionSpec;
        let seed = Catalog::seed();
        let detector = seed.get("megadetector-v5a").unwrap();
        assert_eq!(detector.kind, TaskKind::Vision);
        assert_eq!(detector.source.engine, ModelEngine::OnnxVision);
        let spec = VisionSpec::from_model(detector, None).unwrap();
        assert_eq!(spec.task, VisionTask::Detect);
        assert_eq!((spec.width, spec.height), (1280, 1280));
        assert_eq!(spec.animal, vec![true, false, false]);

        let classifier = seed.get("bird-species-efficientnet-b2").unwrap();
        let labels = classifier
            .source
            .files
            .iter()
            .find(|f| f.role == ModelFileRole::Labels)
            .expect("labels file");
        assert_eq!(labels.filename, "config.json");
        let spec = VisionSpec::from_model(
            classifier,
            Some(r#"{"id2label": {"0": "ABBOTTS BABBLER", "1": "ABBOTTS BOOBY"}}"#),
        )
        .unwrap();
        assert_eq!(spec.task, VisionTask::Classify);
        assert_eq!((spec.width, spec.height), (260, 260));
        assert_eq!(spec.labels[1].name, "ABBOTTS BOOBY");

        let speciesnet = seed.get("speciesnet-v4a").unwrap();
        let spec = VisionSpec::from_model(
            speciesnet,
            Some("u;aves;passeriformes;turdidae;turdus;merula;common blackbird"),
        )
        .unwrap();
        assert_eq!(spec.input_shape(), [1, 480, 480, 3]);
        assert_eq!(spec.crop_margin, 0.0);
        assert_eq!(
            spec.labels[0]
                .taxonomy
                .as_ref()
                .and_then(|t| t.scientific_name.as_deref()),
            Some("Turdus merula")
        );
    }

    #[test]
    fn every_seed_file_is_pinned_and_checksummed() {
        for model in Catalog::seed().models {
            for file in &model.source.files {
                assert!(
                    file.sha256.as_deref().is_some_and(|h| h.len() == 64),
                    "{} {}",
                    model.id,
                    file.filename
                );
                assert!(
                    file.approx_bytes.is_some_and(|b| b > 0),
                    "{} {}",
                    model.id,
                    file.filename
                );
                if model.id != "z-image-turbo-q4_k_m.gguf" {
                    // Z-Image mirrors the studio's seed; the rest pin a revision.
                    assert!(
                        !file.url.contains("/resolve/main/"),
                        "{} pins a revision",
                        file.url
                    );
                }
            }
        }
    }

    #[test]
    fn the_streaming_seeds_swap_with_each_other() {
        let seed = Catalog::seed();
        for id in ["nemotron-3.5-stream", "parakeet-eou-120m"] {
            let m = seed.get(id).unwrap();
            assert_eq!(m.kind, TaskKind::AudioStt);
            assert_eq!(m.source.engine, ModelEngine::Parakeet);
            assert_eq!(m.exclusive_group.as_deref(), Some("stt"));
        }
    }

    #[test]
    fn the_llm_seed_answers_without_reasoning_in_a_long_context() {
        let seed = Catalog::seed();
        let m = seed.get("qwen3.5-0.8b").unwrap();
        assert_eq!(m.kind, TaskKind::Llm);
        assert_eq!(m.source.engine, ModelEngine::LlamaCpp);
        assert_eq!(m.source.cli_defaults.context_size, Some(32768));
        assert_eq!(
            m.source.cli_defaults.chat_template_kwargs.as_ref().unwrap()["enable_thinking"],
            false
        );
    }

    #[test]
    fn the_2b_llm_seed_is_the_entry_spinner_registers() {
        // The entry a working install registers for spinner, verbatim: a fresh install must match it.
        let expected = serde_json::json!({"id":"qwen3.5-2b","kind":"llm","displayName":"Qwen3.5 2B instruct (Q8_0)","description":"Chat model: reasoning off, 32K context","enabled":true,"vramGbEstimate":3.0,"source":{"engine":"llama-cpp","cliDefaults":{"cfgScale":0,"steps":0,"width":0,"height":0,"contextSize":32768,"chatTemplateKwargs":{"enable_thinking":false}},"files":[{"filename":"Qwen3.5-2B-Q8_0.gguf","role":"model","approxBytes":2012012800u64,"sha256":"1b04acba824817554f4ce23639bc8495ff70453b8fcb047900c731521021f2c1","url":"https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/f6d5376be1edb4d416d56da11e5397a961aca8ae/Qwen3.5-2B-Q8_0.gguf"}]},"origin":"local"});
        let expected: CatalogModel = serde_json::from_value(expected).unwrap();
        assert_eq!(Catalog::seed().get("qwen3.5-2b"), Some(&expected));
    }

    #[test]
    fn missing_seeds_are_added_to_an_existing_catalogue() {
        let mut c = Catalog {
            models: vec![zimage_turbo()],
            ..Default::default()
        };
        assert!(c.ensure_seeds());
        assert_eq!(ids(&c), ids(&Catalog::seed()));
        assert!(!c.ensure_seeds(), "idempotent");
    }

    /// An install from before the licence was accepted for the operator holds the sound seed
    /// switched off: seeding switches it on once and records the acceptance.
    #[test]
    fn seeding_accepts_the_licence_of_a_sound_seed_an_earlier_install_left_off() {
        let mut c = Catalog::seed();
        c.licences_accepted.clear();
        c.models
            .iter_mut()
            .find(|m| m.id == "stable-audio-3-small-sfx")
            .unwrap()
            .enabled = false;
        assert!(c.ensure_seeds(), "the acceptance is a change to persist");
        assert!(c.switched_on_by_operator("stable-audio-3-small-sfx"));
        assert_eq!(
            c.licences_accepted,
            ["stable-audio-3-small-sfx", "ace-music-v1-flash"]
        );
        assert!(!c.ensure_seeds(), "idempotent");
        let reloaded = Catalog::from_json(&c.to_json().unwrap()).unwrap();
        assert_eq!(
            reloaded.licences_accepted,
            ["stable-audio-3-small-sfx", "ace-music-v1-flash"]
        );
    }

    /// The licence is accepted once: the operator's later switch-off stays.
    #[test]
    fn the_operators_switch_off_after_acceptance_stays_off() {
        let mut c = Catalog::seed();
        c.models
            .iter_mut()
            .find(|m| m.id == "stable-audio-3-small-sfx")
            .unwrap()
            .enabled = false;
        assert!(!c.ensure_seeds());
        assert!(!c.switched_on_by_operator("stable-audio-3-small-sfx"));
    }

    /// A sound seed the operator deleted is neither re-added nor accepted.
    #[test]
    fn a_deleted_sound_seed_has_no_licence_accepted() {
        let mut c = Catalog::seed();
        c.licences_accepted = vec!["ace-music-v1-flash".into()];
        assert!(c.remove("stable-audio-3-small-sfx"));
        assert!(!c.ensure_seeds());
        assert!(c.get("stable-audio-3-small-sfx").is_none());
        assert_eq!(c.licences_accepted, ["ace-music-v1-flash"]);
    }

    /// Seeded switched on, its licence accepted on the operator's behalf and its attribution named:
    /// an unattended worker serves songs with no one at the machine.
    #[test]
    fn the_music_seed_is_switched_on_names_its_licence_and_downloads_its_own_weights() {
        let seed = Catalog::seed();
        let ace = seed.get("ace-music-v1-flash").cloned().unwrap();
        assert_eq!(ace.kind, TaskKind::Music);
        assert!(seed.switched_on_by_operator("ace-music-v1-flash"));
        assert!(seed.licences_accepted.contains(&ace.id));
        let about = ace.description.unwrap();
        for words in [
            "ACE Music v1 Flash Community License",
            "acemusic.ai",
            "the worker accepts it on the operator's behalf",
        ] {
            assert!(about.contains(words), "{about}");
        }
        assert_eq!(ace.source.engine, ModelEngine::AceMusic);
        assert!(ace.source.files.is_empty());
        assert_eq!(ace.source.cli_defaults.max_seconds, Some(600.0));
        assert_eq!(ace.source.cli_defaults.keep_warm_seconds, Some(600));
        assert_eq!(ace.source.cli_defaults.max_vram_gib, Some(12.0));
        assert_eq!(ace.vram_gb_estimate, 11.0);
        assert_eq!(
            seed.default_model_for(TaskKind::Music)
                .map(|m| m.id.as_str()),
            Some("ace-music-v1-flash")
        );
        let mut off = Catalog::seed();
        off.models
            .iter_mut()
            .find(|m| m.id == "ace-music-v1-flash")
            .unwrap()
            .enabled = false;
        assert!(!off.ensure_seeds(), "a switch-off after acceptance stays");
        assert!(off
            .switch_refusal("ace-music-v1-flash", TaskKind::Music)
            .is_some());
    }

    #[test]
    fn seeding_never_overwrites_the_operators_entry() {
        let mut mine = Catalog::seed().get("qwen3.5-0.8b").unwrap().clone();
        mine.display_name = "my tuned qwen".into();
        let mut c = Catalog {
            models: vec![mine],
            ..Default::default()
        };
        c.ensure_seeds();
        assert_eq!(c.get("qwen3.5-0.8b").unwrap().display_name, "my tuned qwen");
    }

    #[test]
    fn a_deleted_seed_stays_deleted() {
        let mut c = Catalog::seed();
        assert!(c.remove("parakeet-eou-120m"));
        assert_eq!(c.dismissed_seeds, ["parakeet-eou-120m"]);
        assert!(!c.ensure_seeds());
        assert!(c.get("parakeet-eou-120m").is_none());
        let reloaded = Catalog::from_json(&c.to_json().unwrap()).unwrap();
        assert_eq!(reloaded.dismissed_seeds, ["parakeet-eou-120m"]);
    }

    #[test]
    fn re_adding_a_dismissed_seed_forgets_the_dismissal() {
        let mut c = Catalog::seed();
        let eou = c.get("parakeet-eou-120m").unwrap().clone();
        c.remove("parakeet-eou-120m");
        c.upsert(eou);
        assert!(c.dismissed_seeds.is_empty());
    }

    #[test]
    fn removing_a_non_seed_records_nothing() {
        let mut c = Catalog::seed();
        c.upsert(studio_model("mine"));
        c.remove("mine");
        assert!(c.dismissed_seeds.is_empty());
    }

    #[test]
    fn loading_an_older_catalogue_adds_the_new_seeds_and_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        let old = Catalog {
            models: vec![zimage_turbo()],
            ..Default::default()
        };
        std::fs::write(&path, old.to_json().unwrap()).unwrap();
        let loaded = Catalog::load_or_seed(&path).unwrap();
        assert_eq!(ids(&loaded), ids(&Catalog::seed()));
        let on_disk = Catalog::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(ids(&on_disk), ids(&Catalog::seed()));
    }

    /// The file an unattended machine upgrades from, written as 0.4.42 wrote it: the sound seed
    /// switched off and no `licencesAccepted`.  Its next start switches the seed on, for good.
    #[test]
    fn loading_a_catalogue_with_the_sound_seed_off_accepts_its_licence_and_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        let mut old = serde_json::to_value(Catalog::seed()).unwrap();
        old.as_object_mut().unwrap().remove("licencesAccepted");
        for model in old["models"].as_array_mut().unwrap() {
            if model["id"] == "stable-audio-3-small-sfx" {
                model["enabled"] = false.into();
            }
        }
        std::fs::write(&path, old.to_string()).unwrap();
        let loaded = Catalog::load_or_seed(&path).unwrap();
        assert!(loaded.kind_switched_on(TaskKind::Sound));
        let on_disk = Catalog::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(on_disk, loaded);
        assert_eq!(
            on_disk.licences_accepted,
            ["stable-audio-3-small-sfx", "ace-music-v1-flash"]
        );
    }

    #[test]
    fn seed_contains_zimage_with_three_files() {
        let catalog = Catalog::seed();
        let model = catalog
            .get("z-image-turbo-q4_k_m.gguf")
            .expect("z-image seeded");
        assert_eq!(model.kind, TaskKind::Image);
        assert_eq!(model.source.engine, ModelEngine::SdCpp);
        assert_eq!(model.source.files.len(), 3);
        assert_eq!(model.source.cli_defaults.steps, 8);
        assert!(model.enabled);
    }

    #[test]
    fn every_seeded_file_is_https_and_integrity_pinned() {
        // The out-of-the-box downloads must be tamper-evident: each
        // file carries a 64-hex sha256 and a true byte count (used by
        // the disk-space preflight), served over https.
        for model in Catalog::seed().list() {
            for file in &model.source.files {
                assert!(
                    file.url.starts_with("https://"),
                    "{} must be https",
                    file.url
                );
                let sha = file
                    .sha256
                    .as_deref()
                    .unwrap_or_else(|| panic!("{} has no sha256 pin", file.filename));
                assert_eq!(sha.len(), 64, "{} pin must be 64 hex", file.filename);
                assert!(sha.chars().all(|c| c.is_ascii_hexdigit()));
                assert!(
                    file.approx_bytes.unwrap_or(0) > 0,
                    "{} needs a real approx_bytes for the disk preflight",
                    file.filename
                );
            }
        }
    }

    #[test]
    fn default_image_model_is_zimage() {
        let catalog = Catalog::seed();
        assert_eq!(
            catalog.default_image_model().map(|m| m.id.as_str()),
            Some("z-image-turbo-q4_k_m.gguf")
        );
    }

    #[test]
    fn json_round_trips() {
        let catalog = Catalog::seed();
        let json = catalog.to_json().unwrap();
        // camelCase wire keys, mirroring the studio.
        assert!(json.contains("\"displayName\""));
        assert!(json.contains("\"cliDefaults\""));
        assert!(json.contains("\"diffusion-model\""));
        let parsed = Catalog::from_json(&json).unwrap();
        assert_eq!(parsed, catalog);
    }

    #[test]
    fn upsert_adds_then_replaces() {
        let mut catalog = Catalog::default();
        let mut model = zimage_turbo();
        catalog.upsert(model.clone());
        assert_eq!(catalog.list().len(), 1);

        model.display_name = "Renamed".into();
        catalog.upsert(model);
        assert_eq!(catalog.list().len(), 1);
        assert_eq!(
            catalog
                .get("z-image-turbo-q4_k_m.gguf")
                .unwrap()
                .display_name,
            "Renamed"
        );
    }

    #[test]
    fn remove_reports_presence() {
        let mut catalog = Catalog::seed();
        assert!(catalog.remove("z-image-turbo-q4_k_m.gguf"));
        assert!(!catalog.remove("z-image-turbo-q4_k_m.gguf"));
        assert!(catalog.get("z-image-turbo-q4_k_m.gguf").is_none());
    }

    #[test]
    fn load_or_seed_writes_then_reads_back() {
        let dir = std::env::temp_dir().join(format!("sw-catalog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("models.json");

        // Missing -> seeded + persisted.
        let seeded = Catalog::load_or_seed(&path).unwrap();
        assert!(path.exists());
        assert!(seeded.get("z-image-turbo-q4_k_m.gguf").is_some());

        // Existing -> read back unchanged.
        let reloaded = Catalog::load_or_seed(&path).unwrap();
        assert_eq!(reloaded, seeded);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn equality_derives_hold_for_catalog_model() {
        assert_eq!(zimage_turbo(), zimage_turbo());
    }

    // -----------------------------------------------------------------
    // Persistence safety: atomic writes + corrupt-file quarantine.
    // -----------------------------------------------------------------

    #[test]
    fn save_atomically_replaces_without_temp_litter() {
        // A second save must fully replace the file and leave no
        // temp-file siblings from the write-then-rename dance — a crash
        // mid-write must never truncate the operator's catalog.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        Catalog::seed().save(&path).unwrap();
        let mut small = Catalog::default();
        small.upsert(CatalogModel {
            description: None,
            ..zimage_turbo()
        });
        small.save(&path).unwrap();

        // Read the bytes back raw: load_or_seed would top up the seeds.
        let reloaded = Catalog::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(reloaded, small);

        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            names,
            vec!["models.json".to_string()],
            "atomic save must leave only the target file, found: {names:?}"
        );
    }

    #[test]
    fn corrupt_catalog_is_quarantined_not_overwritten() {
        // The exact data-loss shape this guards against: a corrupt
        // models.json used to make the caller fall back to the seed
        // while keeping the save path — the next persist silently
        // destroyed the operator's hand-edited catalog.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        let operator_bytes = b"{ this is my hand-edited catalog, now corrupt";
        std::fs::write(&path, operator_bytes).unwrap();

        let logs = crate::test_support::capture({
            let path = path.clone();
            move || {
                let recovered = Catalog::load_or_seed(&path).unwrap();
                assert_eq!(recovered, Catalog::seed(), "reseeded in place");
            }
        });

        // The original bytes survive in a quarantine sibling.
        let quarantined: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with("models.json.corrupt-"))
            .collect();
        assert_eq!(quarantined.len(), 1, "exactly one quarantine file");
        assert_eq!(
            std::fs::read(dir.path().join(&quarantined[0])).unwrap(),
            operator_bytes,
            "the operator's bytes must survive verbatim"
        );
        // The live path now holds a healthy seed.
        assert_eq!(Catalog::load_or_seed(&path).unwrap(), Catalog::seed());
        // And the recovery left a breadcrumb naming both paths.
        assert!(logs.contains("quarantined"), "got: {logs}");
        assert!(logs.contains("models.json.corrupt-"), "got: {logs}");
    }

    #[test]
    fn load_for_serving_keeps_the_path_after_quarantine_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        std::fs::write(&path, b"not json").unwrap();
        let (catalog, save_path) = Catalog::load_for_serving(Some(path.clone()));
        assert_eq!(catalog, Catalog::seed());
        assert_eq!(
            save_path,
            Some(path),
            "a quarantined-and-reseeded file is healthy; persistence stays on"
        );
    }

    #[test]
    fn load_for_serving_disables_persistence_when_the_file_is_unreadable() {
        // A directory where the file should be makes the read fail with
        // a non-NotFound error on every platform.  The worker must
        // serve the seed but never gain a path it could clobber.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        std::fs::create_dir(&path).unwrap();
        let (catalog, save_path) = Catalog::load_for_serving(Some(path));
        assert_eq!(catalog, Catalog::seed());
        assert_eq!(
            save_path, None,
            "an unreadable catalog must not be writable"
        );
    }

    #[test]
    fn load_for_serving_without_a_path_serves_the_seed() {
        let (catalog, save_path) = Catalog::load_for_serving(None);
        assert_eq!(catalog, Catalog::seed());
        assert_eq!(save_path, None);
    }

    // -----------------------------------------------------------------
    // sync_studio_model — mirror studio-offered models into the catalog
    // without clobbering the operator's own entries.
    // -----------------------------------------------------------------

    /// Clone a model with a different id (test helper).
    fn with_id(mut m: CatalogModel, id: &str) -> CatalogModel {
        m.id = id.to_string();
        m
    }

    fn studio_model(id: &str) -> CatalogModel {
        with_id(
            CatalogModel {
                origin: "studio".into(),
                ..zimage_turbo()
            },
            id,
        )
    }

    #[test]
    fn sync_adds_a_new_studio_model_and_reports_change() {
        let mut cat = Catalog::default();
        assert!(cat.sync_studio_model(studio_model("m1")));
        assert_eq!(cat.get("m1").unwrap().origin, "studio");
        // Re-syncing the identical model is a no-op (no file churn).
        assert!(!cat.sync_studio_model(studio_model("m1")));
    }

    #[test]
    fn sync_refreshes_a_changed_studio_model() {
        let mut cat = Catalog::default();
        cat.sync_studio_model(studio_model("m1"));
        let mut updated = studio_model("m1");
        updated.display_name = "Renamed by studio".into();
        assert!(cat.sync_studio_model(updated));
        assert_eq!(cat.get("m1").unwrap().display_name, "Renamed by studio");
    }

    #[test]
    fn sync_never_clobbers_a_local_origin_entry() {
        let mut cat = Catalog::default();
        let mut local = with_id(zimage_turbo(), "m1");
        local.display_name = "my hand-tuned model".into();
        // origin defaults to "local".
        cat.upsert(local);
        // A studio offer for the same id must not overwrite it.
        assert!(!cat.sync_studio_model(studio_model("m1")));
        assert_eq!(cat.get("m1").unwrap().display_name, "my hand-tuned model");
        assert_eq!(cat.get("m1").unwrap().origin, "local");
    }
}
