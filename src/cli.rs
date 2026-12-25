//! Clap CLI definitions, kept out of `main.rs` so they're testable.
use clap::{Parser, Subcommand};

/// `--version`: the crate version and the build variant (`cpu` or `cuda`).
#[cfg(feature = "cuda")]
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (cuda)");
/// `--version`: the crate version and the build variant (`cpu` or `cuda`).
#[cfg(not(feature = "cuda"))]
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (cpu)");

#[derive(Parser, Debug)]
#[command(
    name = "studio-worker",
    version = VERSION,
    about = "Studio worker — pull-based generation agent (image / llm / audio / video)"
)]
pub struct Cli {
    /// Override the path to config.toml.
    #[arg(long, global = true)]
    pub config: Option<String>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum Command {
    /// The daemon: local API, model host, studio session.  The tray UI starts it; hidden
    /// because it is not an install method (`docs/runtime/daemon-and-tray.md`).
    #[command(hide = true)]
    Run,
    /// Pre-set registration metadata before the next launch.
    ///
    /// On a fresh install you don't need this — the tray UI's daemon
    /// auto-registers itself.  Use it explicitly to:
    ///   * point the worker at a different studio (`--api-base-url`)
    ///   * clear local registration state after a rejection or
    ///     between studios (`--reset`)
    Register {
        #[arg(long)]
        api_base_url: Option<String>,
        #[arg(long)]
        reset: bool,
    },
    /// Print local config + last heartbeat info.
    Status,
    /// Finish an install: the tray UI's login entry, start the tray UI, print the
    /// studio-approval and local-API guidance.  The installers run it; idempotent.
    Setup,
    /// Set the VRAM threshold (GB) the worker reports.
    SetThreshold { gb: f32 },
    /// Print resolved config + relevant paths.
    Config,
    /// Check the release feed for a newer version (does not install).
    CheckUpdate,
    /// Launch the desktop UI (requires the `ui` cargo feature).
    Ui,
    /// A llama process: the daemon starts one per model it serves with llama.cpp, so a
    /// llama.cpp abort ends one job, never the daemon (`docs/engines/llama.md`).  Hidden: it
    /// speaks a protocol on stdin and stdout.
    #[command(hide = true)]
    LlamaServe,
    /// Judge the files in FOLDER as a release of TAG, the way a worker judges one before it installs
    /// it.  Hidden: the release workflow asks before it publishes (`docs/runtime/release-origin.md`).
    #[command(hide = true)]
    VerifyRelease {
        tag: String,
        folder: std::path::PathBuf,
    },
}

impl Command {
    /// Stable kebab-case label for the subcommand.  Used as the
    /// structured `command` field in the CLI startup breadcrumb so
    /// operators can filter `journalctl` by which subcommand a
    /// process is running.  Matches clap's derived subcommand names.
    pub fn name(&self) -> &'static str {
        match self {
            Command::Run => "run",
            Command::Setup => "setup",
            Command::Register { .. } => "register",
            Command::Status => "status",
            Command::SetThreshold { .. } => "set-threshold",
            Command::Config => "config",
            Command::CheckUpdate => "check-update",
            Command::Ui => "ui",
            Command::LlamaServe => "llama-serve",
            Command::VerifyRelease { .. } => "verify-release",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn version_names_the_build_variant() {
        let err = Cli::try_parse_from(["studio-worker", "--version"]).unwrap_err();
        let variant = crate::variant::Variant::current();
        assert_eq!(
            err.to_string().trim(),
            format!("studio-worker {} ({variant})", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn headless_install_commands_are_gone() {
        for args in [
            vec!["studio-worker", "install-service"],
            vec!["studio-worker", "uninstall-service"],
            vec!["studio-worker", "run", "--wait-for-lock"],
        ] {
            assert!(
                Cli::try_parse_from(&args).is_err(),
                "{args:?} must not parse"
            );
        }
    }

    #[test]
    fn run_is_the_hidden_daemon_entry() {
        use clap::CommandFactory;
        let help = Cli::command().render_long_help().to_string();
        assert!(
            !help.contains("\n  run "),
            "run is not offered in --help: {help}"
        );
        assert!(help.contains("setup"), "{help}");
        assert!(help.contains("ui"), "{help}");
    }

    #[test]
    fn parses_run() {
        let cli = Cli::parse_from(["studio-worker", "run"]);
        assert_eq!(cli.command, Command::Run);
        assert!(cli.config.is_none());
    }

    #[test]
    fn parses_run_with_config_override() {
        let cli = Cli::parse_from(["studio-worker", "--config", "/etc/x.toml", "run"]);
        assert_eq!(cli.config.as_deref(), Some("/etc/x.toml"));
        assert_eq!(cli.command, Command::Run);
    }

    #[test]
    fn parses_register_with_overrides() {
        let cli = Cli::parse_from([
            "studio-worker",
            "register",
            "--api-base-url",
            "https://example.invalid",
        ]);
        match cli.command {
            Command::Register {
                api_base_url,
                reset,
            } => {
                assert_eq!(api_base_url.as_deref(), Some("https://example.invalid"));
                assert!(!reset);
            }
            other => panic!("expected register, got {other:?}"),
        }
    }

    #[test]
    fn parses_register_with_reset() {
        let cli = Cli::parse_from(["studio-worker", "register", "--reset"]);
        match cli.command {
            Command::Register {
                api_base_url,
                reset,
            } => {
                assert!(api_base_url.is_none());
                assert!(reset);
            }
            other => panic!("expected register, got {other:?}"),
        }
    }

    #[test]
    fn parses_bare_register() {
        let cli = Cli::parse_from(["studio-worker", "register"]);
        assert!(matches!(
            cli.command,
            Command::Register {
                api_base_url: None,
                reset: false,
            }
        ));
    }

    #[test]
    fn parses_set_threshold_with_float() {
        let cli = Cli::parse_from(["studio-worker", "set-threshold", "12.5"]);
        match cli.command {
            Command::SetThreshold { gb } => assert!((gb - 12.5).abs() < 1e-6),
            other => panic!("expected set-threshold, got {other:?}"),
        }
    }

    #[test]
    fn name_is_stable_kebab_case_for_every_subcommand() {
        assert_eq!(Command::Run.name(), "run");
        assert_eq!(
            Command::Register {
                api_base_url: None,
                reset: false
            }
            .name(),
            "register"
        );
        assert_eq!(Command::Status.name(), "status");
        assert_eq!(Command::Setup.name(), "setup");
        assert_eq!(Command::SetThreshold { gb: 1.0 }.name(), "set-threshold");
        assert_eq!(Command::Config.name(), "config");
        assert_eq!(Command::CheckUpdate.name(), "check-update");
        assert_eq!(Command::Ui.name(), "ui");
        assert_eq!(
            Command::LlamaServe.name(),
            crate::llama_process::SERVE_COMMAND
        );
    }

    #[test]
    fn llama_serve_is_hidden() {
        use clap::CommandFactory;
        let help = Cli::command().render_long_help().to_string();
        assert!(!help.contains("llama-serve"), "{help}");
        let cli = Cli::parse_from(["studio-worker", "llama-serve"]);
        assert_eq!(cli.command, Command::LlamaServe);
    }

    #[test]
    fn parses_all_simple_subcommands() {
        let cases = [
            ("status", Command::Status),
            ("setup", Command::Setup),
            ("config", Command::Config),
            ("check-update", Command::CheckUpdate),
            ("ui", Command::Ui),
        ];
        for (name, expected) in cases {
            let cli = Cli::parse_from(["studio-worker", name]);
            assert_eq!(cli.command, expected, "parsing `{name}`");
        }
    }
}
