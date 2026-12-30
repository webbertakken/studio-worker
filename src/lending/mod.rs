//! Lend this computer's processor to a Spinner on the network (Windows).
//!
//! [`Lending`] is what the rest of the daemon holds: what the person wants, and where lending
//! stands.  The [`keeper`] brings it about on a thread of its own: it joins the main, sees to WSL
//! and its environment, and runs Spinner's lender program in it.
//!
//! Spec: docs/runtime/lend-to-spinner.md.

pub mod awake;
pub mod keeper;
pub mod lender_code;
pub mod lent_runs;
pub mod main_link;
pub mod mishaps;
pub mod program;
pub mod readings;
pub mod road;
pub mod wire;
pub mod wsl;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::config::{Config, SharedConfig};
use lender_code::{LenderCode, LenderCodeError};
use road::RoadAccess;
use wire::{LendingChange, LendingConfig, LendingPhase, LendingStatus};
use wsl::Wsl;

pub(crate) const TRACE_TARGET: &str = "studio_worker::lending";

/// What the lender program says beside its states.
pub fn lender_log_path(config_path: &Path) -> PathBuf {
    crate::stt_stream::tls::dir_for(config_path).join("lender.log")
}

/// Where the Linux environment keeps its disk: the local data folder, which no profile carries
/// to another computer, or beside a config of one's own.
pub fn environment_folder(config_path: &Path) -> PathBuf {
    let beside = crate::stt_stream::tls::dir_for(config_path);
    directories::ProjectDirs::from("gg", "minis", "minis-studio-worker")
        .filter(|dirs| dirs.config_dir() == beside)
        .map(|dirs| dirs.data_local_dir().to_path_buf())
        .unwrap_or(beside)
        .join("spinner-lender")
}

/// Why a wish was not taken.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LendingRefusal {
    #[error("{0}")]
    NoCode(#[from] LenderCodeError),
    #[error("this computer has joined {0} already; turn lending off first")]
    Joined(String),
    #[error("{0}")]
    NotNow(&'static str),
    #[error("the change could not be saved: {0}")]
    NotSaved(String),
}

/// What the person wants and where lending stands.  Cheap to clone.
#[derive(Clone)]
pub struct Lending(Arc<Shared>);

struct Shared {
    cfg: SharedConfig,
    config_path: PathBuf,
    wsl: Wsl,
    desk: Mutex<Desk>,
    /// Told at every wish.
    wished: Condvar,
}

/// Between the person's side and the keeper's.
#[derive(Default)]
struct Desk {
    phase: LendingPhase,
    jobs: u32,
    detail: Option<String>,
    /// Counts the wishes, so the keeper knows whether one came.
    wishes: u64,
    code: Option<LenderCode>,
    /// WSL may be installed.
    install: bool,
    /// The environment may go.
    remove: bool,
}

impl Lending {
    pub fn new(cfg: SharedConfig, config_path: PathBuf, wsl: Wsl) -> Self {
        Self(Arc::new(Shared {
            cfg,
            config_path,
            wsl,
            desk: Mutex::default(),
            wished: Condvar::new(),
        }))
    }

    pub fn status(&self) -> LendingStatus {
        let LendingConfig {
            on,
            only_when_idle,
            main,
            image: _,
            mishaps_told: _,
            mishaps_look: _,
        } = self.kept();
        let environment = self.0.wsl.takes_room();
        let desk = self.0.desk.lock();
        LendingStatus {
            on,
            only_when_idle,
            through_studio: main.as_ref().is_some_and(|main| main.through_studio),
            main: main.map(|main| main.name),
            phase: desk.phase,
            jobs: desk.jobs,
            detail: desk.detail.clone(),
            environment,
        }
    }

    /// Take what the person changed.  Nothing changes when any of it is refused.
    pub fn change(&self, change: &LendingChange) -> Result<LendingStatus, LendingRefusal> {
        let code = change.code.as_deref().map(LenderCode::parse).transpose()?;
        if let (Some(_), Some(main)) = (&code, self.kept().main) {
            return Err(LendingRefusal::Joined(main.name));
        }
        self.keep(|lending| {
            lending.on = change.on.unwrap_or(lending.on);
            lending.only_when_idle = change.only_when_idle.unwrap_or(lending.only_when_idle);
        })
        .map_err(LendingRefusal::NotSaved)?;
        tracing::info!(
            target: TRACE_TARGET,
            op = "lending",
            step = "wish",
            change = ?change,
            "the person changed lending"
        );
        self.wish(|desk| {
            if code.is_some() {
                desk.code = code;
            }
            if change.on == Some(false) {
                desk.code = None;
            }
        });
        Ok(self.status())
    }

    /// The person agrees to WSL being installed.
    pub fn install_wsl(&self) -> Result<(), LendingRefusal> {
        if self.0.desk.lock().phase != LendingPhase::NeedsWsl {
            return Err(LendingRefusal::NotNow("nothing asks for WSL now"));
        }
        self.wish(|desk| desk.install = true);
        Ok(())
    }

    /// The person wants the Linux environment gone.
    pub fn remove_environment(&self) -> Result<(), LendingRefusal> {
        if self.kept().on {
            return Err(LendingRefusal::NotNow("turn lending off first"));
        }
        self.wish(|desk| desk.remove = true);
        Ok(())
    }

    fn wish(&self, note: impl FnOnce(&mut Desk)) {
        let mut desk = self.0.desk.lock();
        note(&mut desk);
        desk.wishes += 1;
        self.0.wished.notify_all();
    }

    // --- The keeper's side ---------------------------------------------------------------

    fn kept(&self) -> LendingConfig {
        self.0.cfg.lock().lending.clone()
    }

    /// Change what is kept, on disk and in memory; neither when the disk refuses.
    fn keep(&self, change: impl FnOnce(&mut LendingConfig)) -> Result<(), String> {
        // Held while it is written: another writer in between would bring back the old values.
        let mut cfg = self.0.cfg.lock();
        let mut next: Config = cfg.clone();
        change(&mut next.lending);
        if next.lending != cfg.lending {
            crate::config::save(&next, &self.0.config_path).map_err(|e| e.to_string())?;
            *cfg = next;
        }
        Ok(())
    }

    /// What opens the road through the studio for this computer.
    fn road(&self) -> Option<RoadAccess> {
        RoadAccess::of(&self.0.cfg.lock())
    }

    fn wishes(&self) -> u64 {
        self.0.desk.lock().wishes
    }

    /// Wait until a wish comes that is newer than `seen`, for `patience` at most.
    /// Whether one came.
    fn wait_for_a_wish(&self, seen: u64, patience: Duration) -> bool {
        let until = Instant::now() + patience;
        let mut desk = self.0.desk.lock();
        while desk.wishes == seen {
            if self.0.wished.wait_until(&mut desk, until).timed_out() {
                break;
            }
        }
        desk.wishes != seen
    }

    fn take<T: Default>(&self, wish: impl FnOnce(&mut Desk) -> &mut T) -> T {
        std::mem::take(wish(&mut self.0.desk.lock()))
    }

    fn show(&self, phase: LendingPhase, jobs: u32, detail: Option<String>) {
        let mut desk = self.0.desk.lock();
        let is_news = desk.phase != phase;
        desk.phase = phase;
        desk.jobs = jobs;
        desk.detail = detail;
        if is_news {
            tracing::info!(
                target: TRACE_TARGET,
                op = "lending",
                step = "phase",
                phase = ?phase,
                jobs,
                detail = desk.detail.as_deref(),
                "lending goes on"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsl::Tools;

    fn lending_in(dir: &Path) -> Lending {
        let tools = Tools::find(Some(dir.into())).unwrap();
        Lending::new(
            crate::config::shared(Config::default()),
            dir.join("config.toml"),
            Wsl::new(tools, dir.join("environment")),
        )
    }

    #[test]
    fn it_is_off_until_someone_turns_it_on() {
        let dir = tempfile::tempdir().unwrap();
        let lending = lending_in(dir.path());
        assert_eq!(lending.status(), LendingStatus::default());

        let on = LendingChange {
            on: Some(true),
            ..LendingChange::default()
        };
        assert!(lending.change(&on).unwrap().on);
        let away = LendingChange {
            only_when_idle: Some(true),
            ..LendingChange::default()
        };
        let status = lending.change(&away).unwrap();
        assert!(status.on && status.only_when_idle);
        let saved = crate::config::peek(&dir.path().join("config.toml")).lending;
        assert!(saved.on && saved.only_when_idle);
    }

    #[test]
    fn a_text_that_is_no_code_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let lending = lending_in(dir.path());
        let refused = lending
            .change(&LendingChange {
                on: Some(true),
                code: Some("hello".into()),
                ..LendingChange::default()
            })
            .unwrap_err();
        assert_eq!(refused, LendingRefusal::NoCode(LenderCodeError::NotOne));
        assert!(!lending.status().on);
        assert_eq!(lending.wishes(), 0);
    }

    #[test]
    fn a_change_that_cannot_be_saved_is_not_made() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a-file"), "").unwrap();
        let lending = Lending::new(
            crate::config::shared(Config::default()),
            dir.path().join("a-file").join("config.toml"),
            lending_in(dir.path()).0.wsl.clone(),
        );
        let refused = lending
            .change(&LendingChange {
                on: Some(true),
                ..LendingChange::default()
            })
            .unwrap_err();
        assert!(matches!(refused, LendingRefusal::NotSaved(_)));
        assert!(!lending.status().on);
    }

    #[test]
    fn what_nothing_asks_for_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let lending = lending_in(dir.path());
        assert!(matches!(
            lending.install_wsl(),
            Err(LendingRefusal::NotNow(_))
        ));
        lending.show(LendingPhase::NeedsWsl, 0, None);
        lending.install_wsl().unwrap();
        assert!(lending.take(|desk| &mut desk.install));
        assert!(!lending.take(|desk| &mut desk.install), "asked once");

        lending.remove_environment().unwrap();
        lending.keep(|kept| kept.on = true).unwrap();
        assert!(matches!(
            lending.remove_environment(),
            Err(LendingRefusal::NotNow(_))
        ));
    }

    #[test]
    fn a_wait_ends_with_a_wish_or_with_patience() {
        let dir = tempfile::tempdir().unwrap();
        let lending = lending_in(dir.path());
        let seen = lending.wishes();
        assert!(!lending.wait_for_a_wish(seen, Duration::from_millis(1)));
        let elsewhere = lending.clone();
        let waiting =
            std::thread::spawn(move || elsewhere.wait_for_a_wish(seen, Duration::from_secs(20)));
        lending.wish(|_| {});
        assert!(waiting.join().unwrap());
        assert!(lending.wait_for_a_wish(seen, Duration::ZERO));
    }

    #[test]
    fn a_config_of_ones_own_keeps_everything_beside_it() {
        let config = Path::new("/somewhere/else/config.toml");
        assert_eq!(
            environment_folder(config),
            Path::new("/somewhere/else/spinner-lender")
        );
        assert_eq!(
            lender_log_path(config),
            Path::new("/somewhere/else/lender.log")
        );
        let usual = crate::config::resolve_path(None).unwrap();
        let own = directories::ProjectDirs::from("gg", "minis", "minis-studio-worker").unwrap();
        assert_eq!(
            environment_folder(&usual),
            own.data_local_dir().join("spinner-lender"),
            "the disk does not roam with the profile"
        );
    }
}
