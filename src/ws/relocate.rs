//! The WS session's side of a studio move (docs/runtime/relocation.md): after each welcome it
//! confirms a pending move and probes an announced studio; before the session loop reads a
//! failed session it returns an unwelcomed move to the URL it left.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;

use crate::config::{self, SharedConfig};
use crate::http::ApiClient;
use crate::relocation::{self, Announcement, Cooldown};
use crate::runtime::{push_log_with_observers, WorkerObservers};
use crate::types::LogEntry;

/// Where a session's logs go: the ship queue and the UI's ring.
pub(crate) struct Logs<'a> {
    pub logs: &'a Arc<Mutex<Vec<LogEntry>>>,
    pub observers: &'a WorkerObservers,
}

impl Logs<'_> {
    fn say(&self, level: &str, message: &str) {
        push_log_with_observers(
            self.logs,
            Some(self.observers),
            level,
            "relocation",
            message,
            None,
        );
    }
}

/// Save the config where the daemon loaded it, so a move survives a restart.
fn persist(cfg: &SharedConfig, logs: &Logs<'_>) {
    let path = logs.observers.config_path.lock().clone();
    let Some(path) = path else {
        logs.say(
            "warn",
            "the config path is unknown; the studio move is kept in memory only",
        );
        return;
    };
    let snapshot = cfg.lock().clone();
    if let Err(error) = config::save(&snapshot, &path) {
        logs.say(
            "error",
            &format!(
                "could not save the studio move to {}: {error:#}",
                path.display()
            ),
        );
    }
}

/// After a welcome: confirm a move this welcome completes, then act on the studio's
/// announcement.  True when the worker moved and the session should reconnect to the new URL.
pub(crate) async fn after_welcome(
    cfg: &SharedConfig,
    logs: &Logs<'_>,
    busy: &AtomicBool,
    cooldown: &Mutex<Cooldown>,
    canonical_url: Option<&str>,
) -> bool {
    let (current, confirmed) = {
        let mut guard = cfg.lock();
        let confirmed = relocation::confirm(&mut guard);
        (guard.api_base_url.clone(), confirmed)
    };
    if confirmed {
        logs.say(
            "info",
            &format!("moved to {current}: the studio there welcomed this worker"),
        );
        persist(cfg, logs);
    }
    match relocation::read_announcement(&current, canonical_url) {
        Announcement::Stay => false,
        Announcement::Refused(url) => {
            logs.say(
                "warn",
                &format!("the studio announced {url}, which is not https; staying on {current}"),
            );
            false
        }
        Announcement::Probe(url) => {
            if busy.load(Ordering::SeqCst) || !cooldown.lock().allows(&url, Instant::now()) {
                return false;
            }
            probe_and_move(cfg, logs, &current, url).await
        }
    }
}

async fn probe_and_move(cfg: &SharedConfig, logs: &Logs<'_>, current: &str, url: String) -> bool {
    let (worker_id, auth_token) = {
        let guard = cfg.lock();
        (
            guard.worker_id.clone().unwrap_or_default(),
            guard.auth_token.clone().unwrap_or_default(),
        )
    };
    let target = url.clone();
    let answer =
        tokio::task::spawn_blocking(move || ApiClient::new(target)?.probe(&worker_id, &auth_token))
            .await;
    match answer {
        Ok(Ok(true)) => {
            relocation::move_to(&mut cfg.lock(), &url);
            logs.say(
                "info",
                &format!(
                    "the studio moved to {url}, which knows this worker; moving from {current}"
                ),
            );
            persist(cfg, logs);
            true
        }
        Ok(Ok(false)) => {
            logs.say(
                "info",
                &format!(
                    "the studio announced {url}, which does not know this worker yet; staying"
                ),
            );
            false
        }
        Ok(Err(error)) => {
            logs.say(
                "warn",
                &format!("could not reach the announced studio {url} ({error:#}); staying"),
            );
            false
        }
        Err(error) => {
            logs.say(
                "warn",
                &format!("the probe of {url} did not finish ({error}); staying"),
            );
            false
        }
    }
}

/// A session that failed before its first welcome at a URL the worker just moved to: go back to
/// the URL it left, and leave the new one alone for a while.  True when it fell back.
pub(crate) fn fall_back_if_unwelcomed(
    cfg: &SharedConfig,
    logs: &Logs<'_>,
    cooldown: &Mutex<Cooldown>,
    failed_before_welcome: bool,
) -> bool {
    if !failed_before_welcome {
        return false;
    }
    let (given_up, back_to) = {
        let mut guard = cfg.lock();
        let given_up = relocation::fall_back(&mut guard);
        (given_up, guard.api_base_url.clone())
    };
    let Some(given_up) = given_up else {
        return false;
    };
    cooldown.lock().note_fallback(&given_up, Instant::now());
    logs.say(
        "warn",
        &format!("the new studio {given_up} did not welcome this worker; back to {back_to}"),
    );
    persist(cfg, logs);
    true
}
