//! Cross-platform system-tray host.
//!
//! The tray is best-effort on every OS: the window UI works without it.
//!
//! * **Linux** uses [`ksni`] — a pure-Rust StatusNotifierItem service
//!   over zbus — so the build pulls in no GTK / cairo / appindicator and
//!   `cargo install studio-worker` works on a bare box with no
//!   `pkg-config` / `-dev` packages.
//! * **macOS / Windows** use [`tray-icon`], which talks to the native
//!   tray APIs and needs no extra system libraries.
//!
//! Both backends expose the same [`TrayHandle`] surface: build it once
//! when the window opens, then call [`TrayHandle::set_face`] whenever
//! the worker's health (idle / busy / disconnected) changes.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use eframe::egui;

use super::tray::{self, TrayFace};

/// Asks the daemon to pause (`true`) or resume.  A click asks for what the
/// label said, which follows the daemon through [`TrayFace::paused`].
pub type SetPaused = Arc<dyn Fn(bool) + Send + Sync>;

/// Tracing target for tray lifecycle + click events.  Stable so
/// operators can filter with `RUST_LOG=studio_worker::ui::tray=debug`.
const TRACE_TARGET: &str = "studio_worker::ui::tray";

/// Emit a structured breadcrumb when the native tray icon image fails to
/// build from its RGBA buffer.  Shared by both build sites — `install`
/// (startup) and `set_face` (per health change) — so a failure is
/// never swallowed and the breadcrumb is unit-testable on the Linux CI
/// box even though the call sites are `#[cfg(not(target_os = "linux"))]`.
/// `op` names the lifecycle phase that hit the failure.
#[cfg(any(not(target_os = "linux"), test))]
fn log_icon_build_failure(op: &'static str, err: &str) {
    tracing::warn!(
        target: TRACE_TARGET,
        op,
        error = %err,
        "failed to build tray icon image"
    );
}

/// Handle the [`App`](crate::ui::app::App) keeps for the lifetime of the
/// window; dropping it tears the tray down.  `set_face` pushes a new
/// health colour, tooltip, code and Pause/Resume when the worker's state changes.
pub struct TrayHandle {
    inner: Inner,
}

impl TrayHandle {
    /// Whether the icon is there to open the window with, or may still come.
    pub fn shows(&self) -> bool {
        self.inner.shows()
    }

    /// A handle without a tray behind it, and since when the desktop shows none.
    #[cfg(all(test, target_os = "linux"))]
    pub fn for_tests() -> (Self, GoneSince) {
        let gone_since = GoneSince::default();
        let inner = Inner {
            tx: tokio::sync::mpsc::unbounded_channel().0,
            warned: false,
            gone_since: gone_since.clone(),
        };
        (Self { inner }, gone_since)
    }

    /// Push a new face to the OS tray.  Best-effort: any failure is
    /// logged once, never panics.
    pub fn set_face(&mut self, face: TrayFace) {
        self.inner.set_face(face);
    }
}

// ---------------------------------------------------------------------------
// Linux backend — ksni (pure Rust, no GTK).
// ---------------------------------------------------------------------------

/// Since when the desktop shows no tray icons; `None` while it does.
#[cfg(target_os = "linux")]
pub type GoneSince = Arc<parking_lot::Mutex<Option<std::time::Instant>>>;

/// How long a desktop may take to show its tray, at login or when it restarts, before the window
/// goes to the taskbar instead.  Safe range 10..=120 s.
#[cfg(target_os = "linux")]
pub const TRAY_PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);

#[cfg(target_os = "linux")]
struct Inner {
    tx: tokio::sync::mpsc::UnboundedSender<TrayFace>,
    warned: bool,
    gone_since: GoneSince,
}

#[cfg(target_os = "linux")]
impl Inner {
    fn shows(&self) -> bool {
        self.gone_since
            .lock()
            .is_none_or(|since| since.elapsed() < TRAY_PATIENCE)
    }

    fn set_face(&mut self, face: TrayFace) {
        // The ksni service runs on the tokio runtime; forward the new
        // face to it.  A send error means the service never started
        // (or already shut down) — warn once so the operator knows the
        // status icon is stale rather than silently swallowing it.
        if self.tx.send(face).is_err() && !self.warned {
            self.warned = true;
            tracing::warn!(
                target: TRACE_TARGET,
                op = "set_face",
                "linux tray service is not running; status icon will not update"
            );
        }
    }
}

/// The ksni `Tray` model.  Holds the shared runtime flags so menu
/// activations (and a left-click) drive the same actions the in-window
/// controls do.
#[cfg(target_os = "linux")]
struct KsniTray {
    face: TrayFace,
    set_paused: SetPaused,
    quit: Arc<AtomicBool>,
    ctx: egui::Context,
    gone_since: GoneSince,
}

#[cfg(target_os = "linux")]
impl KsniTray {
    fn show_window(&self) {
        tracing::info!(target: TRACE_TARGET, "open window requested from tray");
        super::raise_window(&self.ctx);
    }

    fn toggle_pause(&self) {
        let paused = !self.face.paused;
        tracing::info!(
            target: TRACE_TARGET,
            paused,
            "pause toggled from tray menu"
        );
        (self.set_paused)(paused);
        self.ctx.request_repaint();
    }

    fn request_quit(&self) {
        tracing::info!(
            target: TRACE_TARGET,
            "quit requested from tray menu; stopping the daemon"
        );
        self.quit.store(true, Ordering::SeqCst);
        self.ctx.request_repaint();
    }
}

#[cfg(target_os = "linux")]
impl ksni::Tray for KsniTray {
    fn id(&self) -> String {
        "studio-worker".into()
    }

    fn title(&self) -> String {
        "studio-worker".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        tray::LINUX_SIDES
            .iter()
            .map(|&side| ksni::Icon {
                width: side as i32,
                height: side as i32,
                data: tray::rgba_to_argb32(&self.face.variant.rgba(side)),
            })
            .collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: self.face.tooltip(),
            ..Default::default()
        }
    }

    fn tray_unavailable(&self, reason: ksni::Error) -> bool {
        self.gone_since
            .lock()
            .get_or_insert_with(std::time::Instant::now);
        tracing::warn!(
            target: TRACE_TARGET,
            op = "tray",
            reason = %reason,
            "the desktop shows no tray icons now; the icon comes when it does"
        );
        true
    }

    fn tray_available(&self) {
        *self.gone_since.lock() = None;
        tracing::info!(target: TRACE_TARGET, op = "tray", "the desktop shows the tray icon");
    }

    fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        self.show_window();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        // `menu_labels` flips Pause/Resume on `auto_enabled` (= not paused).
        let labels = tray::menu_labels(!self.face.paused);
        let join_line = self.face.join_line().map(|label| {
            StandardItem {
                label,
                enabled: false,
                ..Default::default()
            }
            .into()
        });
        let actions = [
            StandardItem {
                label: labels.open_window.to_string(),
                activate: Box::new(|t: &mut Self, _xdg_token| t.show_window()),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: labels.toggle_auto.clone(),
                activate: Box::new(|t: &mut Self, _xdg_token| t.toggle_pause()),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: labels.quit.to_string(),
                activate: Box::new(|t: &mut Self, _xdg_token| t.request_quit()),
                ..Default::default()
            }
            .into(),
        ];
        join_line.into_iter().chain(actions).collect()
    }
}

/// The wait before re-registering the tray icon after its service ended for the `attempt`th time
/// in a row: 2 s, doubling, at most five minutes.
#[cfg(target_os = "linux")]
pub fn ksni_respawn_delay(attempt: u32) -> std::time::Duration {
    std::time::Duration::from_secs(2)
        .saturating_mul(1u32 << attempt.saturating_sub(1).min(16))
        .min(std::time::Duration::from_secs(300))
}

/// A tray service that stayed up this long starts the backoff over when it ends.
#[cfg(target_os = "linux")]
const KSNI_STABLE_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// How often the tray checks that its service still runs.
#[cfg(target_os = "linux")]
const KSNI_CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// Spawn the ksni tray on the tokio runtime and return a handle that
/// forwards variant updates to it.  The service is set up
/// asynchronously; variant updates sent before it is ready are buffered
/// and applied once it starts.  Returns `Some` immediately (the channel
/// always exists); the icon itself appears as soon as a StatusNotifier host
/// is present (KDE, GNOME-with-AppIndicator, etc.).
#[cfg(target_os = "linux")]
pub fn install(
    ctx: egui::Context,
    set_paused: SetPaused,
    quit: Arc<AtomicBool>,
    tokio: tokio::runtime::Handle,
) -> Option<TrayHandle> {
    use ksni::TrayMethods;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<TrayFace>();
    let gone_since = GoneSince::default();
    let gone = gone_since.clone();
    tokio.spawn(async move {
        let mut face = TrayFace::START;
        // Ends of the tray service in a row; 0 until the first start.
        let mut losses: u32 = 0;
        loop {
            let tray = KsniTray {
                face: face.clone(),
                set_paused: set_paused.clone(),
                quit: quit.clone(),
                ctx: ctx.clone(),
                gone_since: gone.clone(),
            };
            // At login the desktop's tray may start after this one.
            let handle = match tray.assume_sni_available(true).spawn().await {
                Ok(h) => {
                    tracing::info!(target: TRACE_TARGET, op = "tray", losses, "linux tray (ksni) started");
                    h
                }
                Err(e) if losses == 0 => {
                    tracing::warn!(
                        target: TRACE_TARGET,
                        op = "tray",
                        error = %e,
                        "linux tray (ksni) failed to start; running without a tray"
                    );
                    gone.lock().get_or_insert_with(std::time::Instant::now);
                    return;
                }
                Err(e) => {
                    losses += 1;
                    let wait = ksni_respawn_delay(losses);
                    tracing::warn!(
                        target: TRACE_TARGET,
                        op = "tray",
                        losses,
                        retry_in_secs = wait.as_secs(),
                        error = %e,
                        "linux tray (ksni) could not re-register; retrying"
                    );
                    tokio::time::sleep(wait).await;
                    continue;
                }
            };
            let started = std::time::Instant::now();
            loop {
                tokio::select! {
                    next = rx.recv() => match next {
                        Some(next) => {
                            face = next.clone();
                            handle.update(move |t: &mut KsniTray| t.face = next).await;
                        }
                        None => {
                            // All senders dropped (window closed): tear the tray down.
                            handle.shutdown().await;
                            return;
                        }
                    },
                    _ = tokio::time::sleep(KSNI_CHECK_EVERY) => {
                        if handle.is_stopped() {
                            break;
                        }
                    }
                }
            }
            losses = if started.elapsed() >= KSNI_STABLE_AFTER { 1 } else { losses + 1 };
            let wait = ksni_respawn_delay(losses);
            tracing::warn!(
                target: TRACE_TARGET,
                op = "tray",
                losses,
                up_secs = started.elapsed().as_secs(),
                retry_in_secs = wait.as_secs(),
                "linux tray (ksni) service ended (its D-Bus connection was lost); re-registering the icon"
            );
            tokio::time::sleep(wait).await;
        }
    });
    Some(TrayHandle {
        inner: Inner {
            tx,
            warned: false,
            gone_since,
        },
    })
}

// ---------------------------------------------------------------------------
// macOS / Windows backend — tray-icon (native).
// ---------------------------------------------------------------------------

#[cfg(not(target_os = "linux"))]
struct Inner {
    icon: Option<tray_icon::TrayIcon>,
    menu: tray_icon::menu::Menu,
    /// The code to join, first in the menu while the worker waits.
    join_line: Option<tray_icon::menu::MenuItem>,
    /// Pause or Resume.
    toggle: tray_icon::menu::MenuItem,
    /// Whether `toggle` says Resume, for the thread that hears its clicks.
    says_paused: Arc<AtomicBool>,
}

#[cfg(not(target_os = "linux"))]
impl Inner {
    fn shows(&self) -> bool {
        self.icon.is_some()
    }

    fn set_face(&mut self, face: TrayFace) {
        self.show_join_line(face.join_line());
        self.toggle
            .set_text(tray::menu_labels(!face.paused).toggle_auto);
        self.says_paused.store(face.paused, Ordering::SeqCst);
        let Some(icon) = self.icon.as_ref() else {
            return;
        };
        match tray_icon::Icon::from_rgba(
            face.variant.rgba(tray::NATIVE_SIDE),
            tray::NATIVE_SIDE,
            tray::NATIVE_SIDE,
        ) {
            Ok(new_icon) => {
                if let Err(e) = icon.set_icon(Some(new_icon)) {
                    tracing::warn!(
                        target: TRACE_TARGET,
                        op = "set_face",
                        error = %e,
                        "failed to update tray icon"
                    );
                }
            }
            Err(e) => log_icon_build_failure("set_face", &e.to_string()),
        }
        if let Err(e) = icon.set_tooltip(Some(face.tooltip())) {
            tracing::warn!(
                target: TRACE_TARGET,
                op = "set_face",
                error = %e,
                "failed to update tray tooltip"
            );
        }
    }

    /// Put `label` first in the menu in place of the line before it, or take that line away.
    fn show_join_line(&mut self, label: Option<String>) {
        use tray_icon::menu::MenuItem;
        let shown = self.join_line.as_ref().map(MenuItem::text);
        if shown == label {
            return;
        }
        let removed = match self.join_line.take() {
            Some(line) => self.menu.remove(&line),
            None => Ok(()),
        };
        let added = label.map_or(Ok(()), |text| {
            let line = MenuItem::new(text, false, None);
            let added = self.menu.insert(&line, 0);
            self.join_line = Some(line);
            added
        });
        if let Err(e) = removed.and(added) {
            tracing::warn!(
                target: TRACE_TARGET,
                op = "set_face",
                error = %e,
                "failed to update the code in the tray menu"
            );
        }
    }
}

/// Build the native tray icon + menu (on the current — main — thread,
/// as tray-icon requires) and spawn a thread that routes menu clicks to
/// the shared runtime flags.  Returns `None` only when the platform tray
/// host rejects the icon; the window UI keeps working regardless.
#[cfg(not(target_os = "linux"))]
pub fn install(
    ctx: egui::Context,
    set_paused: SetPaused,
    quit: Arc<AtomicBool>,
    _tokio: tokio::runtime::Handle,
) -> Option<TrayHandle> {
    use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem};
    use tray_icon::{Icon, TrayIconBuilder};

    let open_id = MenuId::new(tray::menu_ids::OPEN_WINDOW);
    let toggle_id = MenuId::new(tray::menu_ids::TOGGLE_AUTO);
    let quit_id = MenuId::new(tray::menu_ids::QUIT);

    let face = TrayFace::START;
    // `menu_labels` flips Pause/Resume on `auto_enabled` (= not paused).
    let labels = tray::menu_labels(!face.paused);
    let menu = Menu::new();
    let _ = menu.append(&MenuItem::with_id(
        open_id.clone(),
        labels.open_window,
        true,
        None,
    ));
    let toggle = MenuItem::with_id(toggle_id.clone(), &labels.toggle_auto, true, None);
    let _ = menu.append(&toggle);
    let _ = menu.append(&MenuItem::with_id(quit_id.clone(), labels.quit, true, None));

    let icon = match Icon::from_rgba(
        face.variant.rgba(tray::NATIVE_SIDE),
        tray::NATIVE_SIDE,
        tray::NATIVE_SIDE,
    ) {
        Ok(i) => Some(i),
        Err(e) => {
            log_icon_build_failure("install", &e.to_string());
            None
        }
    };
    let mut builder = TrayIconBuilder::new()
        .with_tooltip(face.tooltip())
        .with_menu(Box::new(menu.clone()));
    if let Some(i) = icon {
        builder = builder.with_icon(i);
    }
    let tray_icon = match builder.build() {
        Ok(t) => Some(t),
        Err(e) => {
            tracing::warn!(
                target: TRACE_TARGET,
                error = %e,
                "tray build failed; running without a tray"
            );
            None
        }
    };

    let says_paused = Arc::new(AtomicBool::new(face.paused));
    let said_paused = says_paused.clone();
    // Route muda menu events to the shared flags on a background thread.
    std::thread::spawn(move || {
        let rx = MenuEvent::receiver();
        while let Ok(event) = rx.recv() {
            if event.id == open_id {
                tracing::info!(target: TRACE_TARGET, "open window requested from tray menu");
                super::raise_window(&ctx);
            } else if event.id == toggle_id {
                let now_paused = !said_paused.load(Ordering::SeqCst);
                tracing::info!(
                    target: TRACE_TARGET,
                    paused = now_paused,
                    "pause toggled from tray menu"
                );
                set_paused(now_paused);
            } else if event.id == quit_id {
                tracing::info!(
                    target: TRACE_TARGET,
                    "quit requested from tray menu; stopping the daemon"
                );
                quit.store(true, Ordering::SeqCst);
            }
            ctx.request_repaint();
        }
    });

    Some(TrayHandle {
        inner: Inner {
            icon: tray_icon,
            menu,
            join_line: None,
            toggle,
            says_paused,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_menu_opens_with_the_code_while_the_worker_waits_to_join() {
        use ksni::{MenuItem, Tray};
        let first_line = |join_code: Option<&str>| {
            let tray = KsniTray {
                face: TrayFace {
                    join_code: join_code.map(str::to_string),
                    ..TrayFace::START
                },
                set_paused: Arc::new(|_| {}),
                quit: Arc::default(),
                ctx: egui::Context::default(),
                gone_since: GoneSince::default(),
            };
            match tray.menu().into_iter().next() {
                Some(MenuItem::Standard(item)) => (item.label, item.enabled),
                _ => panic!("the menu starts with a plain line"),
            }
        };
        assert_eq!(
            first_line(Some("BCDF-GHJK")),
            ("Code to join: BCDF-GHJK".to_string(), false)
        );
        assert_eq!(first_line(None), ("Open Window".to_string(), true));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_menu_offers_to_resume_a_paused_worker_and_the_press_does_so() {
        use ksni::{MenuItem, Tray};
        for (paused, label) in [(false, "Pause claiming"), (true, "Resume claiming")] {
            let asked = Arc::new(parking_lot::Mutex::new(Vec::new()));
            let heard = asked.clone();
            let mut tray = KsniTray {
                face: TrayFace {
                    paused,
                    ..TrayFace::START
                },
                set_paused: Arc::new(move |to| heard.lock().push(to)),
                quit: Arc::default(),
                ctx: egui::Context::default(),
                gone_since: GoneSince::default(),
            };
            let toggle = tray.menu().into_iter().find_map(|item| match item {
                MenuItem::Standard(item) if item.label == label => Some(item),
                _ => None,
            });
            (toggle.expect(label).activate)(&mut tray, None);
            assert_eq!(*asked.lock(), [!paused], "{label}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_menu_offers_to_resume_a_paused_worker() {
        let mut inner = Inner {
            icon: None,
            menu: tray_icon::menu::Menu::new(),
            join_line: None,
            toggle: tray_icon::menu::MenuItem::new("", true, None),
            says_paused: Arc::default(),
        };
        for (paused, label) in [(true, "Resume claiming"), (false, "Pause claiming")] {
            inner.set_face(TrayFace {
                paused,
                ..TrayFace::START
            });
            assert_eq!(inner.toggle.text(), label);
            assert_eq!(inner.says_paused.load(Ordering::SeqCst), paused);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_lost_tray_service_re_registers_after_a_doubling_capped_wait() {
        use std::time::Duration;
        assert_eq!(ksni_respawn_delay(1), Duration::from_secs(2));
        assert_eq!(ksni_respawn_delay(2), Duration::from_secs(4));
        assert_eq!(ksni_respawn_delay(5), Duration::from_secs(32));
        assert_eq!(ksni_respawn_delay(9), Duration::from_secs(300));
        assert_eq!(ksni_respawn_delay(u32::MAX), Duration::from_secs(300));
    }

    // The mac/win tray builds an icon image from a static RGBA buffer in
    // two places (`install` at startup, `set_face` on every health
    // change).  Both must surface a build failure rather than swallow it,
    // so the breadcrumb is exercised here on the Linux CI box even though
    // the call sites themselves are `#[cfg(not(target_os = "linux"))]`.
    #[test]
    fn icon_build_failure_emits_structured_warn() {
        let logs = crate::test_support::capture(|| {
            log_icon_build_failure("install", "bad rgba length");
        });
        assert!(logs.contains("WARN"), "expected WARN level, got: {logs}");
        assert!(
            logs.contains("studio_worker::ui::tray"),
            "expected tray target, got: {logs}"
        );
        assert!(logs.contains("op=\"install\""), "expected op field: {logs}");
        assert!(
            logs.contains("error=bad rgba length"),
            "expected structured error field, got: {logs}"
        );
        assert!(
            logs.contains("failed to build tray icon image"),
            "expected build-failure message: {logs}"
        );
    }

    #[test]
    fn icon_build_failure_op_field_tracks_the_call_site() {
        let logs = crate::test_support::capture(|| {
            log_icon_build_failure("set_face", "oops");
        });
        assert!(
            logs.contains("op=\"set_face\""),
            "expected set_face op field: {logs}"
        );
    }

    /// A default feature of a dependency is enough to lock the GTK stack in, on every target.
    #[test]
    fn the_lock_file_holds_no_gtk() {
        let lock: toml::Value = toml::from_str(include_str!("../../Cargo.lock")).unwrap();
        let gtk: Vec<&str> = lock["package"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|package| package["name"].as_str())
            .filter(|name| name.starts_with("gtk") || name.starts_with("libappindicator"))
            .collect();
        assert!(gtk.is_empty(), "Cargo.lock holds {gtk:?}");
    }
}
