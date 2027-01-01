//! Studio worker — pull-based image / LLM / audio / video generation
//! agent for minis.gg.  This file is the thinnest possible CLI entry
//! point; all logic lives in the library so it's testable.

use anyhow::Result;
use clap::Parser;
use studio_worker::{cli, config, error_reports, run_cli, telemetry};
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

fn main() -> Result<()> {
    let cli_args = cli::Cli::parse();
    // A llama process speaks its protocol on stdout: it installs its own logging, which sends
    // every event to the daemon instead (`docs/engines/llama.md`).
    if cli_args.command == cli::Command::LlamaServe {
        return studio_worker::llama_process::serve::run_stdio();
    }

    // Before anything else, so a terminal that an older Windows opened is gone at once.
    #[cfg(windows)]
    let left_console = cli_args.command == cli::Command::Ui && studio_worker::console::leave_own();

    // Errors are told until the person turned that off, which no unreadable config may undo.
    let answer = config::resolve_path(cli_args.config.as_deref())
        .map_or(Some(false), |path| error_reports::answer_in(&path));
    let reflex = error_reports::start(answer);

    // Install the tracing subscriber first so that the telemetry init
    // banner (and any warning about an invalid `SENTRY_DSN`) actually
    // surfaces.  The `sentry-tracing` layer is added now too; it uses
    // `Hub::current()` at event-emission time, so events emitted
    // before `sentry::init` simply have nowhere to go — events emitted
    // after will flow to Sentry.
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(studio_worker::DEFAULT_LOG_FILTER));
    tracing_subscriber::registry()
        .with(env_filter)
        .with(tracing_subscriber::fmt::layer().with_target(false))
        .with(studio_worker::ui_log::layer())
        .with(telemetry::tracing_layer())
        .with(error_reports::layer(reflex))
        .with(studio_worker::job_log::JobLogLayer::global())
        .with(studio_worker::job_log::WorkerLogLayer::global())
        .init();
    error_reports::say_so(answer);

    #[cfg(windows)]
    if left_console {
        tracing::info!(
            op = "console",
            "left the console Windows opened for the tray UI"
        );
    }

    // rustls 0.23+ no longer auto-installs a process-wide
    // `CryptoProvider` based on crate features.  Without this call,
    // the first WSS / HTTPS handshake panics with "Could not
    // automatically determine the process-level CryptoProvider".
    // `install_default` is a one-shot; we ignore the Err that would
    // come back from a redundant install on a hypothetical second
    // invocation.
    let _ = studio_worker::net::ring_provider().install_default();

    // Initialise Sentry.  When no `SENTRY_DSN` is set this is a no-op
    // and `_sentry_guard` is `None`.  Kept in a binding so the guard's
    // `Drop` flushes pending events on shutdown.
    let _sentry_guard = telemetry::init();

    // A Windows auto-update parks the previous binary as
    // `<exe>.old` (a running exe can be renamed but not overwritten);
    // remove the leftover now that we're the fresh binary.
    studio_worker::update::cleanup_parked_artifact_for_current_exe();

    let runtime = tokio::runtime::Runtime::new()?;
    let result = runtime.block_on(run_cli(cli_args));
    if let Err(e) = &result {
        tracing::error!("{e:#}");
        error_reports::command_failed(e);
    }
    error_reports::before_exit();
    result
}
