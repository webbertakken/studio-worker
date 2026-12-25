//! Persistent config at `ProjectDirs::from("gg", "minis", "minis-studio-worker").config_dir()`:
//! * Linux: `$XDG_CONFIG_HOME/minis-studio-worker/config.toml` (`~/.config/...` by default)
//! * macOS: `~/Library/Application Support/gg.minis.minis-studio-worker/config.toml`
//! * Windows: `%APPDATA%\minis\minis-studio-worker\config\config.toml`
//!
//! Every load/save emits a structured tracing breadcrumb so operators
//! can tell from `journalctl` which file the worker actually consulted
//! (and whether the file existed, was freshly bootstrapped with
//! defaults, or failed to read/parse).  The events deliberately omit
//! the secret fields
//! (`auth_token`, `registration_secret`) so logs can be shipped
//! off-box without leaking credentials.  See `tests/integration/config_tracing.rs`
//! for the regression contract.
//!
//! What lives here vs. what's stripped from the user-editable surface:
//!
//! * **Operator-facing**: `api_base_url`, `vram_threshold_gb`,
//!   `memory_max_gb`, `auto_start`, `start_minimised`, `only_when_idle`, `auto_update_*`,
//!   `models_root`.
//!   These are exposed in the tray UI's Config page (through the daemon's
//!   `PUT /daemon/config`).
//! * **Internal state, persisted but not user-editable**: `worker_id`,
//!   `auth_token`, `install_id`, `registration_request_id`,
//!   `registration_secret`.  The auto-register flow owns them; the UI
//!   hides them entirely.
//! * **Lending** (`[lending]`): the switches of the **Lend to Spinner** card and the credential
//!   of the main it joined, which `lending` alone writes (see `docs/runtime/lend-to-spinner.md`).
//! * **Engine selection**: removed.  The runtime always builds a
//!   `MultiEngine` containing every backend compiled into this binary
//!   and routes each job to the right one.

use anyhow::{anyhow, Context, Result};
use directories::{ProjectDirs, UserDirs};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Tracing target for config persistence events.  Stable so operators
/// can filter with `RUST_LOG=studio_worker::config=debug`.
const TRACE_TARGET: &str = "studio_worker::config";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Base URL of the studio API (e.g. `https://studio.minis.gg/`).
    pub api_base_url: String,
    /// Worker id, written on operator approval.  Cleared by
    /// `studio-worker register --reset`.  Internal — not surfaced as
    /// a user-editable widget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    /// Per-worker token issued at registration.  Internal — never
    /// surfaced in the UI and redacted from log events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<String>,
    /// The studio URL this worker moved away from, kept until its first welcome at the new
    /// `api_base_url` (docs/runtime/relocation.md).  Internal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relocated_from: Option<String>,
    /// VRAM threshold the worker reports as its max claim size, in GB.
    pub vram_threshold_gb: f32,
    /// The memory ceiling, in GB: the most memory the worker's processes may hold together
    /// (Linux, `studio-worker.scope`'s `MemoryMax`; see `docs/runtime/memory-ceiling.md`).
    #[serde(default = "default_memory_max_gb")]
    pub memory_max_gb: u32,
    /// Start the tray UI at login (its login entry is installed while
    /// true and removed while false).  Default `true`.
    #[serde(default = "default_auto_start")]
    pub auto_start: bool,
    /// Start the desktop UI minimised (taskbar only — not hidden, so
    /// the window stays reachable even when no tray host exists).
    /// Default `true`: a worker auto-started at login must not pop a
    /// window over the operator's session.
    #[serde(default = "default_start_minimised")]
    pub start_minimised: bool,
    /// Experimental: take studio work only while the person is away from
    /// this computer (see `presence.rs`).  Default `false`.
    #[serde(default)]
    pub only_when_idle: bool,
    /// Periodically check the release feed and auto-install newer
    /// versions when no job is running.
    #[serde(default = "default_auto_update_enabled")]
    pub auto_update_enabled: bool,
    /// How often (seconds) to check the release feed.
    #[serde(default = "default_auto_update_interval")]
    pub auto_update_interval_secs: u64,
    /// GitHub Releases feed for this binary.
    #[serde(default = "default_auto_update_feed")]
    pub auto_update_feed: String,
    /// Whether to upgrade to pre-release versions.
    #[serde(default)]
    pub auto_update_prerelease: bool,
    /// Root directory for downloaded model files (per-engine
    /// subdirectories: `llm/`, `stt/`, `tts/`, `image/`, `video/`).
    /// Defaults to `~/models` (resolved at load time).
    #[serde(default = "default_models_root_persisted")]
    pub models_root: PathBuf,
    /// Maximum number of WebSocket reconnect attempts before the
    /// worker gives up and exits non-zero (the tray UI then starts a new
    /// daemon after `SPAWN_GRACE`).  `0` = infinite, which is the default:
    /// a transient outage is better ridden out than restarted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ws_reconnect_attempts: Option<u32>,
    /// Preferred TCP port for the always-on local API
    /// (`127.0.0.1`).  `None` uses the built-in default; the
    /// `STUDIO_WORKER_LOCAL_API_PORT` env var overrides both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_api_port: Option<u16>,
    /// Port of the LAN streaming speech listener (`0.0.0.0`).  `None` uses
    /// the built-in default; `STUDIO_WORKER_STREAM_PORT` overrides both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_port: Option<u16>,
    /// Bearer token local API clients must present.  Generated once
    /// on first launch and persisted.  Internal — never surfaced in
    /// the UI and redacted from log events; local clients discover it
    /// via the owner-only `local-api.json` file next to this config.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_api_token: Option<String>,
    /// Per-install UUID written once on first launch.  Stable across
    /// worker restarts so the studio can dedup pending requests.
    /// Internal state, populated by the auto-register flow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_id: Option<String>,
    /// `requestId` returned by `POST /workers/register-request`.
    /// Cleared on approval / rejection.  Internal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_request_id: Option<String>,
    /// Bearer secret presented when polling the request status.
    /// Cleared on approval / rejection.  Internal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_secret: Option<String>,
    /// Lend to Spinner: its switches and the main this computer joined.  Last, for it is a table.
    #[serde(default, skip_serializing_if = "is_default")]
    pub lending: crate::lending::wire::LendingConfig,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

fn default_auto_update_enabled() -> bool {
    true
}
fn default_memory_max_gb() -> u32 {
    crate::memory_ceiling::DEFAULT_MEMORY_MAX_GB
}
fn default_auto_start() -> bool {
    true
}
fn default_start_minimised() -> bool {
    true
}
fn default_auto_update_interval() -> u64 {
    1800
}
fn default_auto_update_feed() -> String {
    "https://api.github.com/repos/webbertakken/studio-worker/releases".into()
}

/// Resolve `~/models` for the user running the worker.  Falls back to
/// `$TMPDIR/studio-worker-models` on the (extremely unusual) machines
/// where `directories` can't find a home directory.
pub fn default_models_root() -> PathBuf {
    models_root_from(home_dir())
}

/// The running user's home directory, if `directories` can resolve it.
/// Returns `None` on the home-less boxes the fallbacks below guard
/// against (containers, `DynamicUser=` systemd units, minimal images).
fn home_dir() -> Option<PathBuf> {
    UserDirs::new().map(|d| d.home_dir().to_path_buf())
}

/// Resolve the default models root given the running user's home dir.
/// Pure (the home dir is injected) so both the normal path and the
/// home-less fallback are unit-testable without touching the host.
fn models_root_from(home: Option<PathBuf>) -> PathBuf {
    match home {
        Some(home) => home.join("models"),
        None => std::env::temp_dir().join("studio-worker-models"),
    }
}

fn default_models_root_persisted() -> PathBuf {
    default_models_root()
}

/// Resolve a leading `~` to the running user's home dir.  Stops the
/// worker from creating a literal `~` directory on disk when the
/// config carries an unexpanded path (most commonly: a hand-edited
/// `models_root = "~/models"`).
fn expand_home(path: PathBuf) -> PathBuf {
    expand_home_with(path, home_dir())
}

/// Pure core of [`expand_home`]: the home dir is injected so the
/// home-less branches (where the path stays unexpanded) are testable
/// without depending on the host having a real home directory.
fn expand_home_with(path: PathBuf, home: Option<PathBuf>) -> PathBuf {
    let s = path.to_string_lossy();
    if s == "~" {
        return home.unwrap_or(path);
    }
    if let Some(rest) = s.strip_prefix("~/") {
        if let Some(home) = home {
            return home.join(rest);
        }
    }
    path
}

impl Default for Config {
    fn default() -> Self {
        Self {
            api_base_url: "https://studio.minis.gg/".into(),
            worker_id: None,
            auth_token: None,
            relocated_from: None,
            vram_threshold_gb: 12.0,
            memory_max_gb: default_memory_max_gb(),
            auto_start: default_auto_start(),
            start_minimised: default_start_minimised(),
            only_when_idle: false,
            auto_update_enabled: default_auto_update_enabled(),
            auto_update_interval_secs: default_auto_update_interval(),
            auto_update_feed: default_auto_update_feed(),
            auto_update_prerelease: false,
            models_root: default_models_root(),
            ws_reconnect_attempts: None,
            local_api_port: None,
            stream_port: None,
            local_api_token: None,
            install_id: None,
            registration_request_id: None,
            registration_secret: None,
            lending: Default::default(),
        }
    }
}

fn default_config_path() -> Result<PathBuf> {
    let dirs = ProjectDirs::from("gg", "minis", "minis-studio-worker")
        .ok_or_else(|| anyhow!("cannot resolve config directory"))?;
    Ok(dirs.config_dir().join("config.toml"))
}

/// Path to the local model catalog (`models.json`), next to the
/// **active** config file.  Deriving from the config path (rather
/// than the ProjectDirs singleton) keeps `--config` overrides — and
/// the test suites that use temp configs — fully isolated from the
/// real per-user state.
pub fn catalog_path_for(config_path: &Path) -> Option<PathBuf> {
    config_path.parent().map(|dir| dir.join("models.json"))
}

/// Path to the model residency file (`residency.json`), next to the
/// active config file, for the same isolation reason as [`catalog_path_for`].
pub fn residency_path_for(config_path: &Path) -> Option<PathBuf> {
    config_path.parent().map(|dir| dir.join("residency.json"))
}

/// Path to the job tally (`job-tally.json`), next to the active config
/// file, for the same isolation reason as [`catalog_path_for`].
pub fn job_tally_path_for(config_path: &Path) -> Option<PathBuf> {
    config_path.parent().map(|dir| dir.join("job-tally.json"))
}

/// Path to the local API discovery file (`local-api.json`), next to
/// the active config file.  Written on every successful bind so local
/// clients can find the URL + bearer token without parsing logs;
/// owner-only because it carries the token.  Sibling-of-config for
/// the same isolation reason as [`catalog_path_for`].
pub fn local_api_discovery_path_for(config_path: &Path) -> Option<PathBuf> {
    config_path.parent().map(|dir| dir.join("local-api.json"))
}

pub fn resolve_path(override_path: Option<&str>) -> Result<PathBuf> {
    if let Some(p) = override_path {
        Ok(PathBuf::from(p))
    } else {
        default_config_path()
    }
}

/// Lower a freshly-bootstrapped VRAM threshold to the card's detected
/// capacity.  Pure over the probe so it's testable without a GPU.
/// Only *lowers* (never raises) and only when the probe found real
/// VRAM (`> 0`): the default 12 GB on an 8 GB card would otherwise make
/// the worker advertise a budget it can't fit and OOM on the first
/// job.  A failed probe (0) leaves the default — the threshold is then
/// the only capacity signal we have.
pub fn clamp_initial_threshold(default_threshold: f32, detected_vram: f32) -> f32 {
    if detected_vram > 0.0 && default_threshold > detected_vram {
        detected_vram
    } else {
        default_threshold
    }
}

/// Read the config at `path` without ever writing it: defaults when it is
/// missing or unreadable.  For the tray UI, which reads a few window
/// preferences before the daemon answers but never owns the file.
pub fn peek(path: &Path) -> Config {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn load(override_path: Option<&str>) -> Result<(Config, PathBuf)> {
    let path = resolve_path(override_path)?;
    if !path.exists() {
        let mut cfg = Config::default();
        // First launch only: clamp the initial threshold to the GPU we
        // can see, so a small card doesn't over-advertise out of the
        // box.  The probe is cached (OnceLock) and returns 0 quickly on
        // hosts with no NVIDIA tooling, where the default stands.
        let detected = crate::sys::detect_vram_gb().unwrap_or(0.0);
        cfg.vram_threshold_gb = clamp_initial_threshold(cfg.vram_threshold_gb, detected);
        save(&cfg, &path)?;
        tracing::info!(
            target: TRACE_TARGET,
            op = "load",
            source = "default_created",
            config_path = %path.display(),
            api_base_url = %cfg.api_base_url,
            vram_threshold_gb = cfg.vram_threshold_gb,
            models_root = %cfg.models_root.display(),
            "config file missing — bootstrapped defaults"
        );
        return Ok((cfg, path));
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) => {
            // Mirror save()'s failure breadcrumb: an unreadable config
            // is never silent.  The io error names the path/cause only
            // (never file content), so it is safe to log verbatim.
            tracing::warn!(
                target: TRACE_TARGET,
                op = "load",
                config_path = %path.display(),
                error = %e,
                "failed to read config file"
            );
            return Err(e).with_context(|| format!("reading {}", path.display()));
        }
    };
    let mut cfg: Config = match toml::from_str(&text) {
        Ok(cfg) => cfg,
        Err(e) => {
            // Deliberately omit the parser detail: toml renders the
            // offending source span, which can echo a secret value
            // (e.g. an unterminated `auth_token = "...`).  The path +
            // category keep the failure operator-visible without
            // risking a credential leak in journalctl / Sentry.
            tracing::warn!(
                target: TRACE_TARGET,
                op = "load",
                config_path = %path.display(),
                "config file is not valid TOML"
            );
            return Err(e).context("parsing config.toml");
        }
    };
    cfg.models_root = expand_home(std::mem::take(&mut cfg.models_root));
    tracing::debug!(
        target: TRACE_TARGET,
        op = "load",
        source = "existing_file",
        config_path = %path.display(),
        api_base_url = %cfg.api_base_url,
        vram_threshold_gb = cfg.vram_threshold_gb,
        models_root = %cfg.models_root.display(),
        worker_id = cfg.worker_id.as_deref().unwrap_or("(unregistered)"),
        has_auth_token = cfg.auth_token.is_some(),
        "loaded config from disk"
    );
    Ok((cfg, path))
}

pub fn save(cfg: &Config, path: &Path) -> Result<()> {
    match write_config(cfg, path) {
        Ok(bytes) => {
            tracing::debug!(
                target: TRACE_TARGET,
                op = "save",
                config_path = %path.display(),
                vram_threshold_gb = cfg.vram_threshold_gb,
                    models_root = %cfg.models_root.display(),
                bytes = bytes,
                "persisted config to disk"
            );
            Ok(())
        }
        Err(e) => {
            // Log at the source so a failed persist is never silent,
            // regardless of whether the caller logs the returned Err
            // (the UI Save button discards it, the auto-register flow
            // logs it with extra context).  `error` carries an
            // IO / serialisation message + the path only — never the
            // config's secret fields — so this stays log-shippable.
            tracing::warn!(
                target: TRACE_TARGET,
                op = "save",
                config_path = %path.display(),
                error = %e,
                "failed to persist config to disk"
            );
            Err(e)
        }
    }
}

/// Side-effecting half of [`save`]: serialise + write, returning the
/// byte count on success.  Split out so `save` can log a structured
/// event on both the success and failure branch without duplicating
/// the happy path.
fn write_config(cfg: &Config, path: &Path) -> Result<usize> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let text = toml::to_string_pretty(cfg).with_context(|| "serialising config")?;
    let bytes = text.len();
    write_atomic(path, text.as_bytes())?;
    Ok(bytes)
}

/// Persist `bytes` to `path` atomically and owner-only.  The config
/// carries the worker's identity and registration secrets
/// (`auth_token`, `registration_secret`), so a plain `fs::write` is
/// unsafe on two counts:
///
/// * **Durability**: an interrupted write (crash, power loss, full
///   disk) truncates `path` to a half-written, unparseable file,
///   wiping the worker's registration and forcing a fresh operator
///   approval.  We stream into a temp file in the *same directory* (so
///   the final step is a same-filesystem rename, which is atomic) and
///   rename it over the target.  A failure leaves the previous config
///   intact and drops the temp file.
/// * **Confidentiality**: `fs::write` honours the umask and typically
///   lands `0644`, exposing the secrets to every other local user.
///   `tempfile` creates the temp file `0600` on Unix and `persist`
///   keeps that mode through the rename.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let mut tmp = tempfile::NamedTempFile::new_in(dir)
        .with_context(|| format!("creating temp file in {}", dir.display()))?;
    tmp.write_all(bytes)
        .with_context(|| "writing temp config")?;
    tmp.as_file()
        .sync_all()
        .with_context(|| "flushing temp config to disk")?;
    tmp.persist(path)
        .map_err(|e| anyhow!("atomically replacing {}: {}", path.display(), e.error))?;
    Ok(())
}

/// Names of the operator-editable fields that differ between `a` and `b`,
/// in declaration order.  Backs the tray UI's dirty-check and the daemon's
/// config-update breadcrumb, so both agree on what the operator can change.
pub fn changed_fields(a: &Config, b: &Config) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if a.api_base_url != b.api_base_url {
        fields.push("api_base_url");
    }
    if (a.vram_threshold_gb - b.vram_threshold_gb).abs() >= f32::EPSILON {
        fields.push("vram_threshold_gb");
    }
    if a.memory_max_gb != b.memory_max_gb {
        fields.push("memory_max_gb");
    }
    if a.auto_start != b.auto_start {
        fields.push("auto_start");
    }
    if a.start_minimised != b.start_minimised {
        fields.push("start_minimised");
    }
    if a.only_when_idle != b.only_when_idle {
        fields.push("only_when_idle");
    }
    if a.auto_update_enabled != b.auto_update_enabled {
        fields.push("auto_update_enabled");
    }
    if a.auto_update_interval_secs != b.auto_update_interval_secs {
        fields.push("auto_update_interval_secs");
    }
    if a.auto_update_feed != b.auto_update_feed {
        fields.push("auto_update_feed");
    }
    if a.auto_update_prerelease != b.auto_update_prerelease {
        fields.push("auto_update_prerelease");
    }
    if a.models_root != b.models_root {
        fields.push("models_root");
    }
    fields
}

/// Wrap a Config in a mutex for use across the runtime.
pub type SharedConfig = std::sync::Arc<Mutex<Config>>;

pub fn shared(cfg: Config) -> SharedConfig {
    std::sync::Arc::new(Mutex::new(cfg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn start_up_toggles_default_on_for_configs_predating_them() {
        // Operators upgrading from a config.toml written before the
        // fields existed get the defaults.
        let cfg: Config = toml::from_str(
            r#"
            api_base_url = "https://studio.minis.gg/"
            vram_threshold_gb = 12.0
            "#,
        )
        .unwrap();
        assert!(cfg.start_minimised);
        assert!(cfg.auto_start);
        assert!(!cfg.only_when_idle);
        assert!(cfg.auto_update_enabled);
        assert_eq!(cfg.memory_max_gb, 32);
    }

    #[test]
    fn the_memory_ceiling_defaults_to_32_gb_and_survives_a_load_and_save() {
        assert_eq!(Config::default().memory_max_gb, 32);
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "api_base_url = \"https://studio.minis.gg/\"\nvram_threshold_gb = 8.0\nmemory_max_gb = 24\n",
        )
        .unwrap();
        let (cfg, _) = load(Some(&path.to_string_lossy())).unwrap();
        assert_eq!(cfg.memory_max_gb, 24);
        save(&cfg, &path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("memory_max_gb = 24"), "{text}");
    }

    #[test]
    fn changed_fields_names_the_memory_ceiling() {
        let a = Config::default();
        let b = Config {
            memory_max_gb: 48,
            ..a.clone()
        };
        assert_eq!(changed_fields(&a, &b), ["memory_max_gb"]);
    }

    #[test]
    fn start_up_toggles_default_on_for_a_fresh_config() {
        let cfg = Config::default();
        assert!(cfg.start_minimised);
        assert!(cfg.auto_start);
        assert!(cfg.auto_update_enabled);
        assert!(!cfg.only_when_idle, "experimental, off by default");
    }

    #[test]
    fn auto_start_off_survives_a_load_and_save() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "api_base_url = \"https://studio.minis.gg/\"\nvram_threshold_gb = 8.0\nauto_start = false\n",
        )
        .unwrap();
        let (cfg, _) = load(Some(&path.to_string_lossy())).unwrap();
        assert!(!cfg.auto_start);
        save(&cfg, &path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("auto_start = false"), "{text}");
    }

    #[test]
    fn changed_fields_names_auto_start() {
        let a = Config::default();
        let b = Config {
            auto_start: false,
            ..a.clone()
        };
        assert_eq!(changed_fields(&a, &b), ["auto_start"]);
    }

    #[test]
    fn peek_reads_without_writing_and_falls_back_to_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert!(peek(&path).start_minimised);
        assert!(!path.exists(), "peek never creates the file");
        std::fs::write(
            &path,
            "api_base_url = \"https://x/\"\nvram_threshold_gb = 1.0\nstart_minimised = false\n",
        )
        .unwrap();
        assert!(!peek(&path).start_minimised);
        std::fs::write(&path, "not toml [").unwrap();
        assert!(peek(&path).start_minimised);
    }

    #[test]
    fn changed_fields_names_only_the_differing_editable_fields() {
        let base = Config::default();
        let mut edited = base.clone();
        edited.vram_threshold_gb = base.vram_threshold_gb + 8.0;
        edited.models_root = PathBuf::from("/tmp/other-models");
        edited.worker_id = Some("not-editable".into());
        assert_eq!(
            changed_fields(&base, &edited),
            vec!["vram_threshold_gb", "models_root"]
        );
        assert!(changed_fields(&base, &base).is_empty());
    }

    #[test]
    fn default_values_are_sensible() {
        let cfg = Config::default();
        assert_eq!(cfg.api_base_url, "https://studio.minis.gg/");
        assert!(
            cfg.start_minimised,
            "the UI must start minimised by default"
        );
        assert!(cfg.auto_update_enabled);
        assert_eq!(cfg.auto_update_interval_secs, 1800);
        assert!(!cfg.auto_update_prerelease);
        assert!(cfg.auto_update_feed.contains("webbertakken/studio-worker"));
        assert_eq!(cfg.vram_threshold_gb, 12.0);
        assert!(cfg.worker_id.is_none());
        assert!(cfg.auth_token.is_none());
        // Models root defaults to ~/models (or a temp fallback on
        // headless boxes without UserDirs).
        let m = cfg.models_root.to_string_lossy().to_string();
        assert!(m.ends_with("models") || m.contains("studio-worker-models"));
    }

    #[test]
    fn clamp_initial_threshold_lowers_to_a_small_card_only() {
        // 12 GB default on an 8 GB card → clamped to 8.
        assert_eq!(clamp_initial_threshold(12.0, 8.0), 8.0);
        // A big card leaves the conservative default alone.
        assert_eq!(clamp_initial_threshold(12.0, 24.0), 12.0);
        // Exact match: no change (boundary).
        assert_eq!(clamp_initial_threshold(12.0, 12.0), 12.0);
        // Failed probe (0): the default stands — it's our only signal.
        assert_eq!(clamp_initial_threshold(12.0, 0.0), 12.0);
    }

    #[test]
    fn resolve_path_uses_override_when_provided() {
        let path = resolve_path(Some("/tmp/test-config.toml")).unwrap();
        assert_eq!(path, PathBuf::from("/tmp/test-config.toml"));
    }

    #[test]
    fn resolve_path_defaults_when_no_override() {
        let path = resolve_path(None).unwrap();
        let s = path.to_string_lossy();
        assert!(
            s.contains("minis-studio-worker") || s.contains("minis.gg.minis-studio-worker"),
            "unexpected default path: {s}"
        );
        assert!(s.ends_with("config.toml"));
    }

    #[test]
    fn load_creates_default_when_file_missing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sub").join("config.toml");
        let path_str = path.to_string_lossy().to_string();
        let (cfg, returned_path) = load(Some(&path_str)).unwrap();
        assert_eq!(returned_path, path);
        assert_eq!(cfg.api_base_url, "https://studio.minis.gg/");
        // File should have been written.
        assert!(path.exists());
    }

    #[test]
    fn round_trip_via_save_and_load_preserves_fields() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cfg = Config {
            worker_id: Some("w-123".into()),
            auth_token: Some("tok-xyz".into()),
            vram_threshold_gb: 24.0,
            auto_update_prerelease: true,
            models_root: PathBuf::from("/tmp/test-models"),
            ..Config::default()
        };
        save(&cfg, &path).unwrap();

        let path_str = path.to_string_lossy().to_string();
        let (loaded, _) = load(Some(&path_str)).unwrap();
        assert_eq!(loaded.api_base_url, cfg.api_base_url);
        assert_eq!(loaded.worker_id, cfg.worker_id);
        assert_eq!(loaded.auth_token, cfg.auth_token);
        assert_eq!(loaded.vram_threshold_gb, cfg.vram_threshold_gb);
        assert_eq!(loaded.auto_update_prerelease, cfg.auto_update_prerelease);
        assert_eq!(loaded.models_root, cfg.models_root);
    }

    #[test]
    fn local_api_fields_round_trip_and_default_to_none() {
        // Configs predating the local API auth fields must load with
        // both unset (token generated later, port falling back to the
        // built-in default).
        let cfg: Config = toml::from_str(
            r#"
            api_base_url = "https://studio.minis.gg/"
            vram_threshold_gb = 12.0
            "#,
        )
        .unwrap();
        assert!(cfg.local_api_token.is_none());
        assert!(cfg.local_api_port.is_none());

        // And once set, both persist across save/load.
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cfg = Config {
            local_api_token: Some("tok-local-abc".into()),
            local_api_port: Some(4123),
            ..Config::default()
        };
        save(&cfg, &path).unwrap();
        let (loaded, _) = load(Some(&path.to_string_lossy())).unwrap();
        assert_eq!(loaded.local_api_token.as_deref(), Some("tok-local-abc"));
        assert_eq!(loaded.local_api_port, Some(4123));
    }

    #[test]
    fn load_and_save_tracing_never_leaks_the_local_api_token() {
        // The config tracing breadcrumbs deliberately name individual
        // fields; the local API token must never be one of them, or a
        // shipped journal would hand every reader GPU access.
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cfg = Config {
            local_api_token: Some("super-secret-local-token".into()),
            ..Config::default()
        };
        let out = crate::test_support::capture({
            let path = path.clone();
            move || {
                save(&cfg, &path).unwrap();
                let _ = load(Some(&path.to_string_lossy())).unwrap();
            }
        });
        assert!(
            !out.contains("super-secret-local-token"),
            "config tracing must not carry the local API token: {out}"
        );
    }

    #[test]
    fn catalog_and_discovery_paths_are_siblings_of_the_active_config() {
        // Deriving from the config path (not a ProjectDirs singleton)
        // is what keeps `--config` runs and test suites from touching
        // the real user's `models.json` / `local-api.json`.
        let cfg = Path::new("/tmp/custom-dir/config.toml");
        assert_eq!(
            catalog_path_for(cfg),
            Some(PathBuf::from("/tmp/custom-dir/models.json"))
        );
        assert_eq!(
            local_api_discovery_path_for(cfg),
            Some(PathBuf::from("/tmp/custom-dir/local-api.json"))
        );
        assert_eq!(
            residency_path_for(cfg),
            Some(PathBuf::from("/tmp/custom-dir/residency.json"))
        );
        // A parentless path yields None rather than a panic.
        assert_eq!(catalog_path_for(Path::new("/")), None);
    }

    #[test]
    fn shared_wraps_in_arc_mutex() {
        let cfg = Config::default();
        let shared = shared(cfg.clone());
        let guard = shared.lock();
        assert_eq!(guard.api_base_url, cfg.api_base_url);
    }

    #[test]
    fn load_returns_error_on_malformed_toml() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "this :: is = not = toml = :").unwrap();
        let path_str = path.to_string_lossy().to_string();
        let err = load(Some(&path_str)).unwrap_err();
        assert!(err.to_string().contains("parsing config.toml"));
    }

    #[test]
    fn load_strips_legacy_engine_fields_silently() {
        // Older configs had `engine`, `engines`, `auto_enabled`, `label`.
        // serde::Deserialize on the new struct should ignore them (they
        // aren't in the schema any more); the worker keeps running.
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let legacy = r#"
            api_base_url = "https://example.invalid"
            vram_threshold_gb = 8.0
            engine = "multi"
            engines = ["llama", "synthetic"]
            auto_enabled = false
            label = "alice's rig"
        "#;
        std::fs::write(&path, legacy).unwrap();
        let (cfg, _) = load(Some(&path.to_string_lossy())).unwrap();
        assert_eq!(cfg.api_base_url, "https://example.invalid");
        assert_eq!(cfg.vram_threshold_gb, 8.0);
    }

    #[test]
    fn load_expands_leading_tilde_in_models_root() {
        // Users who hand-edit `config.toml` often write `~/models`;
        // the worker must expand it, not create a literal `~` dir.
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let raw = r#"
            api_base_url = "https://x.invalid"
            vram_threshold_gb = 4.0
            auto_update_enabled = false
            auto_update_interval_secs = 1
            auto_update_feed = "https://x.invalid"
            auto_update_prerelease = false
            models_root = "~/models-test"
        "#;
        std::fs::write(&path, raw).unwrap();
        let (cfg, _) = load(Some(&path.to_string_lossy())).unwrap();
        assert!(
            cfg.models_root.is_absolute(),
            "~/ should expand to an absolute path, got {}",
            cfg.models_root.display()
        );
        assert!(cfg.models_root.ends_with("models-test"));
    }

    #[test]
    fn expand_home_leaves_absolute_paths_alone() {
        let p = PathBuf::from("/tmp/anywhere");
        assert_eq!(expand_home(p.clone()), p);
    }

    #[test]
    fn expand_home_handles_bare_tilde() {
        let expanded = expand_home(PathBuf::from("~"));
        assert!(
            expanded.is_absolute() || expanded == Path::new("~"),
            "bare ~ expands to home (or stays put on weird boxes), got {}",
            expanded.display()
        );
    }

    // The injected-home seams below pin the home-less fallback paths
    // (containers, `DynamicUser=` systemd units, minimal images where
    // `UserDirs::new()` returns `None`) without depending on the host's
    // real home directory.

    #[test]
    fn models_root_from_uses_home_when_available() {
        let home = PathBuf::from("/home/someuser");
        assert_eq!(models_root_from(Some(home.clone())), home.join("models"));
    }

    #[test]
    fn models_root_from_falls_back_to_tmp_without_home() {
        assert_eq!(
            models_root_from(None),
            std::env::temp_dir().join("studio-worker-models")
        );
    }

    #[test]
    fn expand_home_with_bare_tilde_uses_injected_home() {
        let home = PathBuf::from("/home/x");
        assert_eq!(
            expand_home_with(PathBuf::from("~"), Some(home.clone())),
            home
        );
    }

    #[test]
    fn expand_home_with_bare_tilde_without_home_stays_put() {
        assert_eq!(
            expand_home_with(PathBuf::from("~"), None),
            PathBuf::from("~")
        );
    }

    #[test]
    fn expand_home_with_prefix_joins_injected_home() {
        let home = PathBuf::from("/home/x");
        assert_eq!(
            expand_home_with(PathBuf::from("~/models"), Some(home.clone())),
            home.join("models")
        );
    }

    #[test]
    fn expand_home_with_prefix_without_home_stays_unexpanded() {
        let p = PathBuf::from("~/models");
        assert_eq!(expand_home_with(p.clone(), None), p);
    }

    #[test]
    fn expand_home_with_leaves_absolute_paths_alone() {
        let p = PathBuf::from("/tmp/anywhere");
        assert_eq!(
            expand_home_with(p.clone(), Some(PathBuf::from("/home/x"))),
            p
        );
    }

    #[cfg(unix)]
    #[test]
    fn save_writes_config_owner_only_because_it_holds_secrets() {
        // config.toml persists `auth_token` + `registration_secret`.
        // A plain `fs::write` honours the umask and typically lands
        // `0644`, exposing those credentials to every other local
        // user.  The atomic temp-file write must leave the file
        // owner-only (`0600`).
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cfg = Config {
            auth_token: Some("super-secret-token".into()),
            registration_secret: Some("reg-secret".into()),
            ..Config::default()
        };
        save(&cfg, &path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(
            mode & 0o077,
            0,
            "secrets-bearing config must not be group/world-accessible; got mode {mode:o}"
        );
    }

    #[test]
    fn save_atomically_replaces_existing_config_without_temp_litter() {
        // A second save must fully replace the file (no stale fields
        // from a longer previous version) and leave no temp-file
        // siblings behind from the write-then-rename dance.
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");

        let big = Config {
            api_base_url: "https://a-very-long-host-name.example.invalid/studio/".into(),
            worker_id: Some("worker-with-a-longish-id-000000".into()),
            ..Config::default()
        };
        save(&big, &path).unwrap();

        let small = Config {
            api_base_url: "https://x/".into(),
            ..Config::default()
        };
        save(&small, &path).unwrap();

        let (loaded, _) = load(Some(&path.to_string_lossy())).unwrap();
        assert_eq!(loaded.api_base_url, "https://x/");
        assert!(
            loaded.worker_id.is_none(),
            "a replacing save must not leave the previous worker_id behind"
        );

        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            names,
            vec!["config.toml".to_string()],
            "atomic save must leave only the target file, found: {names:?}"
        );
    }
}
