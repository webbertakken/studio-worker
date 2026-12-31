//! Keeps the worker on the newest release (docs/runtime/daemon-and-tray.md#updates).
//!
//! The daemon checks the release feed every [`CHECK_INTERVAL`] and installs what it finds; nobody
//! can turn that off, and it does not depend on the studio.  The tray UI's "Check for updates" and
//! "Install" go through the same [`Updater`], by way of its [`UpdateDesk`], so there is one install
//! at a time and one account of how it goes.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use jiff::Timestamp;
use parking_lot::Mutex;
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::job_gate::{JobGate, JobReservation};
use crate::release_origin::{ProvenRelease, Prover, Unproven};
use crate::runtime::{push_log_with_observers, WorkerObservers};
use crate::types::{GithubRelease, LogEntry};
use crate::{update, AGENT_VERSION};

const TRACE_TARGET: &str = "studio_worker::updater";
/// The updater's name in the worker's log.
const LOG_CATEGORY: &str = "auto-update";

/// The worker's releases.
pub const RELEASE_FEED: &str = "https://api.github.com/repos/webbertakken/studio-worker/releases";

/// How often the daemon checks for a newer release, and installs it.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(1800);

/// How often the wait between checks looks for a request or a stop.
const TICK: Duration = Duration::from_millis(250);

/// Where the worker is with its updates: `update` in `GET /daemon/status`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "phase",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum UpdateStatus {
    /// Not checked since the daemon started.
    #[default]
    Idle,
    Checking,
    UpToDate {
        checked_at: Timestamp,
    },
    /// A newer version is there; the next check at the latest installs it.
    Available {
        version: String,
    },
    /// The install starts once the running job ends; new jobs are turned away meanwhile.
    WaitingForJob {
        version: String,
    },
    Installing {
        version: String,
    },
    /// Installed; the daemon starts again on it.
    Restarting {
        version: String,
    },
    CheckFailed {
        reason: String,
    },
    /// A newer version is there, and nothing shows that this repository built it: it is left alone.
    Unproven {
        version: String,
        reason: String,
    },
    InstallFailed {
        version: String,
        reason: String,
    },
}

impl UpdateStatus {
    /// Whether the updater is at work, so another request has nothing to add.
    pub fn in_progress(&self) -> bool {
        matches!(
            self,
            Self::Checking
                | Self::WaitingForJob { .. }
                | Self::Installing { .. }
                | Self::Restarting { .. }
        )
    }
}

/// What the updater is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateRequest {
    /// Look for a newer version and say so.
    Check,
    /// Look for a newer version and install it.
    Install,
}

/// Where requests are handed in and progress is read.  Cheap to clone.
#[derive(Clone, Default)]
pub struct UpdateDesk {
    status: Arc<Mutex<UpdateStatus>>,
    request: Arc<Mutex<Option<UpdateRequest>>>,
}

impl UpdateDesk {
    pub fn status(&self) -> UpdateStatus {
        self.status.lock().clone()
    }

    /// Hand in `request`; the updater takes it within a moment.  Changes nothing while it is
    /// already at work.  Answers the status the request leaves.
    pub fn ask(&self, request: UpdateRequest) -> UpdateStatus {
        let mut status = self.status.lock();
        let accepted = !status.in_progress();
        if accepted {
            *status = UpdateStatus::Checking;
            *self.request.lock() = Some(request);
        }
        tracing::info!(
            target: TRACE_TARGET,
            op = "ask",
            request = ?request,
            accepted,
            "update asked for"
        );
        status.clone()
    }

    fn take(&self) -> Option<UpdateRequest> {
        self.request.lock().take()
    }

    fn set(&self, status: UpdateStatus) {
        *self.status.lock() = status;
    }
}

/// How an update found while a job runs waits for it.  While `pending` is set, the WS session turns
/// new offers away as `busy` and the keeper of lending takes no job, so what runs is the last
/// before the install.
#[derive(Clone)]
pub struct UpdateDrain {
    pub pending: Arc<AtomicBool>,
    /// Lent jobs run, or may start at any moment.
    pub lent_jobs: Arc<AtomicBool>,
    /// How often the free job slot is tried while waiting.
    pub poll: Duration,
    /// How long to wait for the running job before giving up until the next check.
    pub limit: Duration,
}

/// A job slot tried every 5 s.  Safe range 1..=30 s.
pub const UPDATE_DRAIN_POLL: Duration = Duration::from_secs(5);
/// Longer than a studio job takes (image jobs end within minutes; a clue batch within 20); past it
/// the update gives up until the next check.  Safe range 10..=60 min.
pub const UPDATE_DRAIN_LIMIT: Duration = Duration::from_secs(30 * 60);

impl UpdateDrain {
    pub fn new(pending: Arc<AtomicBool>) -> Self {
        Self {
            pending,
            lent_jobs: Arc::default(),
            poll: UPDATE_DRAIN_POLL,
            limit: UPDATE_DRAIN_LIMIT,
        }
    }

    pub fn with_lent_jobs(self, lent_jobs: Arc<AtomicBool>) -> Self {
        Self { lent_jobs, ..self }
    }

    pub fn with_timing(self, poll: Duration, limit: Duration) -> Self {
        Self {
            poll,
            limit,
            ..self
        }
    }

    /// The job slot, when no lent job runs either.
    fn free_slot(&self, gate: &JobGate) -> Option<JobReservation> {
        if self.lent_jobs.load(Ordering::SeqCst) {
            return None;
        }
        gate.try_reserve()
    }

    /// The job slot once the running jobs end; `None` past the limit or at a stop.
    fn wait_for_slot(&self, gate: &JobGate, stop: &AtomicBool) -> Option<JobReservation> {
        let started = Instant::now();
        loop {
            if let Some(slot) = self.free_slot(gate) {
                return Some(slot);
            }
            if stop.load(Ordering::SeqCst) || started.elapsed() >= self.limit {
                return None;
            }
            std::thread::sleep(self.poll);
        }
    }
}

/// When the updater looks up by itself.
#[derive(Debug, Clone, Copy)]
pub struct UpdateSchedule {
    /// `None`: only when asked.
    pub every: Option<Duration>,
    pub tick: Duration,
}

impl Default for UpdateSchedule {
    /// Every [`CHECK_INTERVAL`]; a debug build only when asked, so a release never replaces the
    /// build a developer is running.
    fn default() -> Self {
        Self {
            every: (!cfg!(debug_assertions)).then_some(CHECK_INTERVAL),
            tick: TICK,
        }
    }
}

/// Puts a release's binary in place of this one: [`update::apply`].
pub type Installer = Arc<dyn Fn(&ProvenRelease) -> Result<()> + Send + Sync>;

/// Checks the feed, has the release proven, waits for the running job, installs.  Cheap to clone.
#[derive(Clone)]
pub struct Updater {
    pub desk: UpdateDesk,
    pub feed: String,
    /// The version that runs.
    pub current: Version,
    pub prover: Prover,
    pub gate: JobGate,
    pub drain: UpdateDrain,
    /// Set when the daemon stops; ends the wait for a job.
    pub stop: Arc<AtomicBool>,
    /// The queue shipped to the studio.
    pub logs: Arc<Mutex<Vec<LogEntry>>>,
    pub observers: WorkerObservers,
    pub install: Installer,
    /// What went wrong since the worker was last up to date, so nothing is told again every half hour.
    troubles: Arc<Mutex<HashSet<String>>>,
}

impl Updater {
    /// The daemon's updater.
    pub fn new(
        desk: UpdateDesk,
        gate: JobGate,
        stop: Arc<AtomicBool>,
        logs: Arc<Mutex<Vec<LogEntry>>>,
        observers: WorkerObservers,
    ) -> Self {
        Self {
            desk,
            feed: RELEASE_FEED.into(),
            current: current_version(),
            prover: Prover::default(),
            gate,
            drain: UpdateDrain::new(observers.update_pending.clone())
                .with_lent_jobs(observers.lent_jobs.clone()),
            stop,
            logs,
            observers,
            install: Arc::new(update::apply),
            troubles: Arc::default(),
        }
    }

    /// Check on `schedule` and on request until the daemon stops.  `restart` starts the daemon
    /// again once a newer binary is in place; it is not expected to return.
    pub fn spawn(
        self,
        schedule: UpdateSchedule,
        restart: impl Fn() + Send + 'static,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut last = tokio::time::Instant::now();
            while !self.stop.load(Ordering::SeqCst) {
                let due = schedule.every.is_some_and(|every| last.elapsed() >= every);
                let request = match self.desk.take() {
                    Some(request) => request,
                    None if due => UpdateRequest::Install,
                    None => {
                        tokio::time::sleep(schedule.tick).await;
                        continue;
                    }
                };
                // A check that was asked for leaves the schedule alone.
                if request == UpdateRequest::Install {
                    last = tokio::time::Instant::now();
                }
                if let UpdateStatus::Restarting { .. } = self.carry_out(request).await {
                    self.stop.store(true, Ordering::SeqCst);
                    restart();
                }
            }
        })
    }

    /// Carry out `request`; answers, and leaves on the desk, how it ended.
    pub async fn carry_out(&self, request: UpdateRequest) -> UpdateStatus {
        let updater = self.clone();
        let ended = tokio::task::spawn_blocking(move || updater.attempt(request))
            .await
            .unwrap_or_else(|e| UpdateStatus::CheckFailed {
                reason: e.to_string(),
            });
        // A worker that was updated takes nothing more: it is about to start again.
        if !matches!(ended, UpdateStatus::Restarting { .. }) {
            self.drain.pending.store(false, Ordering::SeqCst);
        }
        self.desk.set(ended.clone());
        ended
    }

    fn attempt(&self, request: UpdateRequest) -> UpdateStatus {
        self.desk.set(UpdateStatus::Checking);
        let current = &self.current;
        let releases = match update::fetch_releases(&self.feed) {
            Ok(releases) => releases,
            Err(e) => {
                // The whole chain: its first link only names the address, the last one the cause.
                let reason = format!("{e:#}");
                self.log_trouble("warn", &format!("check failed: {reason}"));
                return UpdateStatus::CheckFailed { reason };
            }
        };
        let newer = update::newer_releases(&releases, current);
        if newer.is_empty() {
            self.troubles.lock().clear();
            self.log("info", &format!("up to date at {current}"));
            return UpdateStatus::UpToDate {
                checked_at: Timestamp::now(),
            };
        }
        match self.newest_proven(&newer) {
            Ok((latest, release)) => match request {
                UpdateRequest::Check => {
                    self.log("info", &format!("update available {current} -> {latest}"));
                    UpdateStatus::Available {
                        version: latest.to_string(),
                    }
                }
                UpdateRequest::Install => self.install_once_free(latest, &release),
            },
            Err(unproven) => unproven,
        }
    }

    /// The newest of `newer` that this repository built.  One that is not leaves the ones before it
    /// in play, so nobody holds a worker back by publishing something else; when nobody can tell,
    /// the next check asks again.
    fn newest_proven<'a>(
        &self,
        newer: &'a [(Version, &GithubRelease)],
    ) -> Result<(&'a Version, ProvenRelease), UpdateStatus> {
        let mut refused = None;
        for (version, release) in newer {
            let reason = match self.prover.prove(release) {
                Ok(proven) => return Ok((version, proven)),
                Err(reason) => reason,
            };
            if refused.is_none() {
                self.log_trouble(
                    "warn",
                    &format!(
                        "update {} -> {version} was not installed: {reason}; this worker goes on as \
                         it is and looks again at the next check",
                        self.current
                    ),
                );
                refused = Some(UpdateStatus::Unproven {
                    version: version.to_string(),
                    reason: reason.to_string(),
                });
            }
            if matches!(reason, Unproven::NoAnswer(_)) {
                break;
            }
        }
        Err(refused.unwrap_or_default())
    }

    /// Install `latest` when no job runs.  The one-job slot is held during the install, so an offer
    /// arriving meanwhile is turned away and the restart never ends a job.  A running job is waited
    /// for, never skipped: a worker that is busy all day would stay on an old version.
    fn install_once_free(&self, latest: &Version, release: &ProvenRelease) -> UpdateStatus {
        let current = &self.current;
        let version = latest.to_string();
        self.drain.pending.store(true, Ordering::SeqCst);
        let slot = self.drain.free_slot(&self.gate).or_else(|| {
            self.desk.set(UpdateStatus::WaitingForJob {
                version: version.clone(),
            });
            self.log(
                "info",
                &format!(
                    "update {current} -> {latest} waits for the running job to end; new offers are \
                     turned away until then (at most {} min)",
                    self.drain.limit.as_secs() / 60
                ),
            );
            self.drain.wait_for_slot(&self.gate, &self.stop)
        });
        let Some(_slot) = slot else {
            self.log(
                "warn",
                &format!(
                    "update {current} -> {latest} gave up waiting for the running job; offers flow \
                     again, and the next check tries again"
                ),
            );
            return UpdateStatus::Available { version };
        };
        self.desk.set(UpdateStatus::Installing {
            version: version.clone(),
        });
        self.log(
            "info",
            &format!("update available {current} -> {latest}; applying"),
        );
        match (self.install)(release) {
            Ok(()) => {
                self.log("info", "binary replaced; restart pending");
                UpdateStatus::Restarting { version }
            }
            Err(e) => {
                // "update blocked by the OS: …" when the OS refused the swap.
                let reason = crate::self_install::describe_failure(&e);
                self.log_trouble("error", &reason);
                crate::error_reports::update_failed(&reason);
                UpdateStatus::InstallFailed { version, reason }
            }
        }
    }

    fn log(&self, level: &str, message: &str) {
        push_log_with_observers(
            &self.logs,
            Some(&self.observers),
            level,
            LOG_CATEGORY,
            message,
            None,
        );
    }

    /// Say `message` unless it was told since the worker was last up to date.
    fn log_trouble(&self, level: &str, message: &str) {
        if self.troubles.lock().insert(message.into()) {
            self.log(level, message);
        } else {
            tracing::debug!(target: TRACE_TARGET, op = "trouble", message, "still the same");
        }
    }
}

fn current_version() -> Version {
    Version::parse(AGENT_VERSION).expect("Cargo takes no other version")
}

/// `studio-worker check-update`: check `feed` once and print the outcome.
pub async fn check_update(feed: &str) -> Result<()> {
    let feed = feed.to_string();
    let outcome =
        tokio::task::spawn_blocking(move || update::check(&feed, &current_version())).await??;
    println!("{}", format_check_outcome(&outcome));
    Ok(())
}

pub fn format_check_outcome(outcome: &update::CheckOutcome) -> String {
    match outcome {
        update::CheckOutcome::UpToDate { current } => format!("up to date: {current}"),
        update::CheckOutcome::NewerAvailable { current, latest } => {
            format!("update available: {current} -> {latest}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_taken_once_and_changes_nothing_while_the_updater_works() {
        let desk = UpdateDesk::default();
        assert_eq!(desk.status(), UpdateStatus::Idle);
        assert_eq!(desk.ask(UpdateRequest::Check), UpdateStatus::Checking);
        assert_eq!(desk.ask(UpdateRequest::Install), UpdateStatus::Checking);
        assert_eq!(desk.take(), Some(UpdateRequest::Check));
        assert_eq!(desk.take(), None);

        let installing = UpdateStatus::Installing {
            version: "1.0.0".into(),
        };
        desk.set(installing.clone());
        assert_eq!(desk.ask(UpdateRequest::Install), installing);
        assert_eq!(desk.take(), None);

        desk.set(UpdateStatus::InstallFailed {
            version: "1.0.0".into(),
            reason: "no".into(),
        });
        desk.ask(UpdateRequest::Install);
        assert_eq!(desk.take(), Some(UpdateRequest::Install));
    }

    #[test]
    fn the_status_names_its_phase_on_the_wire() {
        let json = |status: UpdateStatus| serde_json::to_value(status).unwrap();
        assert_eq!(
            json(UpdateStatus::WaitingForJob {
                version: "1.2.3".into()
            }),
            serde_json::json!({ "phase": "waitingForJob", "version": "1.2.3" })
        );
        let checked = json(UpdateStatus::UpToDate {
            checked_at: Timestamp::now(),
        });
        assert!(checked["checkedAt"].is_string(), "{checked}");
    }

    #[test]
    fn a_check_runs_every_half_hour_in_a_shipped_build() {
        assert_eq!(CHECK_INTERVAL.as_secs(), 1800);
        let expected = (!cfg!(debug_assertions)).then_some(CHECK_INTERVAL);
        assert_eq!(UpdateSchedule::default().every, expected);
    }

    #[test]
    fn an_outcome_reads_as_one_line() {
        let current = Version::new(1, 2, 3);
        assert_eq!(
            format_check_outcome(&update::CheckOutcome::UpToDate {
                current: current.clone()
            }),
            "up to date: 1.2.3"
        );
        assert_eq!(
            format_check_outcome(&update::CheckOutcome::NewerAvailable {
                current,
                latest: Version::new(2, 0, 0)
            }),
            "update available: 1.2.3 -> 2.0.0"
        );
    }
}
