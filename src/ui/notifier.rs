//! OS-native desktop notifications gated on per-event toggles.
//!
//! `Notifier` is a trait so tests can substitute a `CapturingNotifier`
//! and assert what would have been shown without invoking the real
//! `notify-rust` D-Bus / NSUserNotification / WinRT path.

use std::sync::Arc;

use parking_lot::Mutex;

use crate::runtime::{JobOutcome, RecentJob};

/// Per-event desktop-notification toggles.  Surfaced on the Config
/// page under This window and stored with the window's other
/// preferences in `ui.toml` (see `ui::prefs`), not in the daemon's
/// `Config`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NotificationPrefs {
    pub on_completion: bool,
    pub on_failure: bool,
}

pub trait Notifier {
    fn show(&self, title: &str, body: &str);
}

#[derive(Default)]
pub struct CapturingNotifier {
    pub captured: Arc<Mutex<Vec<(String, String)>>>,
}

impl Notifier for CapturingNotifier {
    fn show(&self, title: &str, body: &str) {
        self.captured.lock().push((title.into(), body.into()));
    }
}

/// Tracing target for desktop-notification events.  Stable so
/// operators can filter with
/// `RUST_LOG=studio_worker::ui::notifier=debug`.
const TRACE_TARGET: &str = "studio_worker::ui::notifier";

/// Emit a structured breadcrumb for a desktop-notification attempt.
/// Pulled out of [`DesktopNotifier::show`] so both branches are
/// observable AND unit-testable without a real D-Bus / WinRT /
/// NSUserNotification round-trip.  Success logs at `debug` so an
/// operator can confirm the notifier actually fired; failure logs at
/// `warn` with a structured `error` field, matching the rest of the
/// worker's logging convention (the old inline call swallowed the
/// success case entirely and string-interpolated the error).
fn log_show_outcome(title: &str, result: Result<(), String>) {
    match result {
        Ok(()) => tracing::debug!(
            target: TRACE_TARGET,
            op = "show",
            title = %title,
            "desktop notification shown"
        ),
        Err(e) => tracing::warn!(
            target: TRACE_TARGET,
            op = "show",
            title = %title,
            error = %e,
            "desktop notification failed"
        ),
    }
}

#[cfg(feature = "ui")]
pub struct DesktopNotifier;

#[cfg(feature = "ui")]
impl Notifier for DesktopNotifier {
    fn show(&self, title: &str, body: &str) {
        show_apart(title.into(), body.into(), show_on_desktop);
    }
}

#[cfg(feature = "ui")]
#[cfg_attr(coverage_nightly, coverage(off))]
fn show_on_desktop(title: &str, body: &str) -> Result<(), String> {
    notify_rust::Notification::new()
        .summary(title)
        .body(body)
        .appname("studio-worker")
        .show()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Run `show` on a thread of its own.  The window runs inside `main`'s tokio runtime, and on Linux
/// D-Bus blocks on a runtime of its own, which panics there.
#[cfg(feature = "ui")]
fn show_apart(
    title: String,
    body: String,
    show: impl FnOnce(&str, &str) -> Result<(), String> + Send + 'static,
) {
    let shown = title.clone();
    let started = std::thread::Builder::new()
        .name("notification".into())
        .spawn(move || log_show_outcome(&shown, show(&shown, &body)));
    if let Err(e) = started {
        log_show_outcome(&title, Err(e.to_string()));
    }
}

/// Decision the gate makes for a single recent-job entry.  Pure data
/// so we can assert on it without running a real notifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyDecision {
    Skip,
    Show { title: String, body: String },
}

pub fn decide(prefs: NotificationPrefs, recent: &RecentJob) -> NotifyDecision {
    let allow = match &recent.outcome {
        JobOutcome::Completed => prefs.on_completion,
        JobOutcome::Failed { .. } => prefs.on_failure,
    };
    if !allow {
        return NotifyDecision::Skip;
    }
    let title = match &recent.outcome {
        JobOutcome::Completed => "studio-worker — job completed".into(),
        JobOutcome::Failed { .. } => "studio-worker — job failed".into(),
    };
    let body = match &recent.outcome {
        JobOutcome::Completed => format!("{} · {}", recent.kind.as_str(), recent.model),
        JobOutcome::Failed { reason } => {
            format!("{} · {} — {reason}", recent.kind.as_str(), recent.model)
        }
    };
    NotifyDecision::Show { title, body }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::JobOutcome;
    use crate::types::TaskKind;
    use jiff::Timestamp;

    fn completed_job() -> RecentJob {
        let now = Timestamp::now();
        RecentJob {
            job_id: "j-1".into(),
            kind: TaskKind::Image,
            model: "synthetic".into(),
            prompt: "a tree".into(),
            outcome: JobOutcome::Completed,
            started_at: now,
            finished_at: now,
            source: crate::runtime::JobSource::Studio,
        }
    }

    fn failed_job(reason: &str) -> RecentJob {
        let mut j = completed_job();
        j.outcome = JobOutcome::Failed {
            reason: reason.into(),
        };
        j
    }

    #[test]
    fn decide_skips_both_when_prefs_disabled() {
        let prefs = NotificationPrefs::default();
        assert_eq!(decide(prefs, &completed_job()), NotifyDecision::Skip);
        assert_eq!(decide(prefs, &failed_job("x")), NotifyDecision::Skip);
    }

    #[test]
    fn decide_emits_completion_when_toggle_on() {
        let prefs = NotificationPrefs {
            on_completion: true,
            on_failure: false,
        };
        match decide(prefs, &completed_job()) {
            NotifyDecision::Show { title, body } => {
                assert!(title.contains("completed"));
                assert!(body.contains("image"));
                assert!(body.contains("synthetic"));
            }
            other => panic!("expected Show, got {other:?}"),
        }
    }

    #[test]
    fn decide_emits_failure_with_reason() {
        let prefs = NotificationPrefs {
            on_completion: false,
            on_failure: true,
        };
        match decide(prefs, &failed_job("boom")) {
            NotifyDecision::Show { title, body } => {
                assert!(title.contains("failed"));
                assert!(body.contains("boom"));
            }
            other => panic!("expected Show, got {other:?}"),
        }
    }

    #[cfg(feature = "ui")]
    #[tokio::test]
    async fn a_notification_may_block_on_a_runtime_of_its_own() {
        let (says, said) = std::sync::mpsc::channel();
        show_apart("t".into(), "b".into(), move |title, body| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let shown = runtime.block_on(async { format!("{title} {body}") });
            says.send(shown).unwrap();
            Ok(())
        });
        let shown = said.recv_timeout(std::time::Duration::from_secs(10));
        assert_eq!(shown.unwrap(), "t b");
    }

    #[test]
    fn capturing_notifier_records_calls() {
        let n = CapturingNotifier::default();
        n.show("t", "b");
        n.show("t2", "b2");
        let captured = n.captured.lock();
        assert_eq!(captured.len(), 2);
        assert_eq!(captured[1], ("t2".into(), "b2".into()));
    }

    // -----------------------------------------------------------------
    // log_show_outcome — the structured breadcrumb the real
    // `DesktopNotifier` emits.  Without these, a desktop notification
    // that silently fails (no D-Bus session on a headless box) or one
    // that fired correctly leaves no operator-visible trail, and the
    // logging diverges from the rest of the worker's `target` / `op` /
    // `error` convention.
    // -----------------------------------------------------------------

    #[test]
    fn log_show_outcome_emits_debug_breadcrumb_on_success() {
        let logs = crate::test_support::capture(|| {
            log_show_outcome("studio-worker \u{2014} job completed", Ok(()));
        });
        assert!(logs.contains("DEBUG"), "expected DEBUG level, got: {logs}");
        assert!(
            logs.contains("studio_worker::ui::notifier"),
            "expected notifier target, got: {logs}"
        );
        assert!(logs.contains("op=\"show\""), "expected op field: {logs}");
        assert!(
            logs.contains("desktop notification shown"),
            "expected success message: {logs}"
        );
    }

    #[test]
    fn log_show_outcome_emits_warn_with_structured_error_on_failure() {
        let logs = crate::test_support::capture(|| {
            log_show_outcome(
                "studio-worker \u{2014} job failed",
                Err("no d-bus session".into()),
            );
        });
        assert!(logs.contains("WARN"), "expected WARN level, got: {logs}");
        // `error = %e` renders via Display (no quotes), matching the
        // worker's `error = %e` logging convention.
        assert!(
            logs.contains("error=no d-bus session"),
            "expected structured error field, got: {logs}"
        );
        assert!(
            logs.contains("desktop notification failed"),
            "expected failure message: {logs}"
        );
    }
}
