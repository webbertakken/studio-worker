//! Tray icon state + menu factory (pure data).  The per-OS tray
//! construction lives in [`super::tray_host`] (`ksni` on Linux,
//! `tray-icon` on macOS / Windows); this module keeps the logic that
//! decides *what* the tray looks like (icon variant, menu labels,
//! ARGB byte order) free of any platform types so it stays
//! unit-testable.

use eframe::egui::Color32;

use super::app_icon;
use super::pulse::{Activity, Pulse};
use super::theme::Tone;

/// What the tray icon currently advertises about the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayVariant {
    Idle,
    Busy,
    Disconnected,
}

impl TrayVariant {
    pub const ALL: [TrayVariant; 3] = [
        TrayVariant::Idle,
        TrayVariant::Busy,
        TrayVariant::Disconnected,
    ];

    /// The colour of the mark's dot, the only part of the icon that changes.
    fn dot(self) -> Color32 {
        match self {
            TrayVariant::Idle => Color32::from_rgb(0x4F, 0xD6, 0x85),
            TrayVariant::Busy => Color32::from_rgb(0xFF, 0xF3, 0xD6),
            TrayVariant::Disconnected => Color32::from_rgb(0xFF, 0x5A, 0x4A),
        }
    }

    /// The icon as `side` x `side` straight-alpha RGBA.
    pub fn rgba(self, side: u32) -> Vec<u8> {
        app_icon::rgba(side, self.dot())
    }

    fn tooltip(self) -> &'static str {
        match self {
            TrayVariant::Idle => "studio-worker: idle",
            TrayVariant::Busy => "studio-worker: running a job",
            TrayVariant::Disconnected => "studio-worker: disconnected",
        }
    }
}

/// All the tray says: its icon, the code to compare while the studio has not let the worker in, and
/// whether its menu offers to pause or to resume.  The menu is written anew only when this changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayFace {
    pub variant: TrayVariant,
    pub join_code: Option<String>,
    pub paused: bool,
}

impl TrayFace {
    /// Before the daemon has answered.
    pub const START: Self = Self {
        variant: TrayVariant::Disconnected,
        join_code: None,
        paused: false,
    };

    pub fn of(pulse: &Pulse) -> Self {
        Self {
            variant: variant_of(pulse),
            join_code: pulse.join_code.clone(),
            paused: pulse.paused,
        }
    }

    pub fn tooltip(&self) -> String {
        match &self.join_code {
            Some(code) => format!("studio-worker: waiting to join, code {code}"),
            None => self.variant.tooltip().into(),
        }
    }

    /// The first line of the menu while the worker waits: words only, nothing to press.
    pub fn join_line(&self) -> Option<String> {
        self.join_code
            .as_ref()
            .map(|code| format!("Code to join: {code}"))
    }
}

/// Sides the Linux tray offers its host, which picks the one that fits its panel and scale.
pub const LINUX_SIDES: [u32; 6] = [16, 22, 24, 32, 48, 64];

/// Side of the icon handed to macOS and Windows, which scale it down to the tray themselves.
pub const NATIVE_SIDE: u32 = 32;

/// Convert an RGBA byte buffer (what [`TrayVariant::rgba`] produces,
/// the format `tray-icon` wants) into the ARGB32 network-byte-order
/// layout `ksni` expects for its `icon_pixmap`.  Each 4-byte
/// `[R, G, B, A]` group is rotated right by one to `[A, R, G, B]`.
/// Pure so the byte-order contract is unit-tested without a live tray.
pub fn rgba_to_argb32(rgba: &[u8]) -> Vec<u8> {
    let mut out = rgba.to_vec();
    for px in out.as_chunks_mut::<4>().0 {
        px.rotate_right(1);
    }
    out
}

/// The tray colour for what the window's header says, so the two never disagree: red while
/// the daemon does not answer or the studio refuses the worker (auth failed, registration
/// rejected, a fatal session error), busy while a job runs, green otherwise. A worker waiting
/// on the studio (approval, connecting, reconnecting) still runs and serves its local API, so
/// it is green; the window says what it waits for.
pub fn variant_of(pulse: &Pulse) -> TrayVariant {
    match pulse.activity {
        Activity::Offline => TrayVariant::Disconnected,
        Activity::Busy | Activity::Running { .. } => TrayVariant::Busy,
        Activity::Idle | Activity::Paused if pulse.studio.tone == Tone::Bad => {
            TrayVariant::Disconnected
        }
        Activity::Idle | Activity::Paused => TrayVariant::Idle,
    }
}

/// Stable IDs used both as `MenuId`s on the muda side and to match
/// menu events back to actions.
pub mod menu_ids {
    pub const OPEN_WINDOW: &str = "studio-worker.open-window";
    pub const TOGGLE_AUTO: &str = "studio-worker.toggle-auto";
    pub const QUIT: &str = "studio-worker.quit";
}

/// Menu labels the tray exposes given current state.  Pure data so
/// it's snapshot-testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuLabels {
    pub open_window: &'static str,
    pub toggle_auto: String,
    pub quit: &'static str,
}

pub fn menu_labels(auto_enabled: bool) -> MenuLabels {
    MenuLabels {
        open_window: "Open Window",
        toggle_auto: if auto_enabled {
            "Pause claiming".into()
        } else {
            "Resume claiming".into()
        },
        quit: "Quit",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::pulse::Signal;
    use crate::ui::theme::{contrast_ratio, NON_TEXT_CONTRAST_MIN};

    fn pulse(activity: Activity, studio: Tone) -> Pulse {
        let signal = |tone| Signal {
            label: String::new(),
            tone,
            detail: String::new(),
        };
        Pulse {
            activity,
            join_code: None,
            daemon: signal(Tone::Good),
            studio: signal(studio),
            gpu: None,
            can_pause: true,
            paused: false,
        }
    }

    #[test]
    fn the_icon_is_red_while_the_daemon_does_not_answer() {
        assert_eq!(
            variant_of(&pulse(Activity::Offline, Tone::Neutral)),
            TrayVariant::Disconnected
        );
    }

    #[test]
    fn a_connected_idle_worker_is_green_with_no_heartbeat_at_all() {
        // The regression: the icon read a heartbeat nothing wrote, so a
        // connected, running worker showed red.
        assert_eq!(
            variant_of(&pulse(Activity::Idle, Tone::Good)),
            TrayVariant::Idle
        );
        assert_eq!(
            variant_of(&pulse(Activity::Paused, Tone::Good)),
            TrayVariant::Idle
        );
    }

    #[test]
    fn a_worker_waiting_on_the_studio_is_still_running_so_green() {
        // Awaiting approval, connecting, reconnecting: the worker runs and
        // serves its local API; the window says what it waits for.
        assert_eq!(
            variant_of(&pulse(Activity::Idle, Tone::Busy)),
            TrayVariant::Idle
        );
    }

    #[test]
    fn a_worker_waiting_to_join_shows_its_code_in_the_tooltip_and_the_menu() {
        let waiting = TrayFace::of(&Pulse {
            join_code: Some("BCDF-GHJK".into()),
            ..pulse(Activity::Idle, Tone::Busy)
        });
        assert!(waiting.tooltip().contains("BCDF-GHJK"));
        assert_eq!(
            waiting.join_line().as_deref(),
            Some("Code to join: BCDF-GHJK")
        );
        let joined = TrayFace::of(&pulse(Activity::Idle, Tone::Good));
        assert_eq!(joined.tooltip(), "studio-worker: idle");
        assert_eq!(joined.join_line(), None);
    }

    #[test]
    fn a_pause_changes_what_the_tray_says_though_its_colour_stays() {
        let idle = TrayFace::of(&pulse(Activity::Idle, Tone::Good));
        let paused = TrayFace::of(&Pulse {
            paused: true,
            ..pulse(Activity::Paused, Tone::Good)
        });
        assert_eq!(idle.variant, paused.variant);
        assert_ne!(idle, paused, "or the tray never hears of it");
    }

    #[test]
    fn a_studio_that_refuses_the_worker_turns_it_red() {
        // Auth failed, registration rejected, a fatal session error.
        assert_eq!(
            variant_of(&pulse(Activity::Idle, Tone::Bad)),
            TrayVariant::Disconnected
        );
    }

    #[test]
    fn a_job_makes_it_busy_whatever_the_studio_says() {
        let running = Activity::Running {
            kind: "llm".into(),
            model: "m".into(),
            elapsed: "1s".into(),
            more: 0,
        };
        assert_eq!(variant_of(&pulse(running, Tone::Bad)), TrayVariant::Busy);
        assert_eq!(
            variant_of(&pulse(Activity::Busy, Tone::Good)),
            TrayVariant::Busy
        );
    }

    #[test]
    fn every_state_has_a_dot_that_stands_out_from_the_others_and_from_the_tile() {
        let tile = Color32::from_rgb(27, 28, 32);
        for a in TrayVariant::ALL {
            assert!(
                contrast_ratio(a.dot(), tile) >= NON_TEXT_CONTRAST_MIN,
                "{a:?}"
            );
            for b in TrayVariant::ALL {
                // In lightness too, for eyes that do not tell red from green.
                assert!(
                    a == b || contrast_ratio(a.dot(), b.dot()) > 1.4,
                    "{a:?} {b:?}"
                );
            }
        }
    }

    #[test]
    fn rgba_to_argb32_rotates_each_pixel_and_preserves_length() {
        // One opaque pixel [R, G, B, A] -> [A, R, G, B].
        let rgba = vec![0x11, 0x22, 0x33, 0xFF];
        assert_eq!(rgba_to_argb32(&rgba), vec![0xFF, 0x11, 0x22, 0x33]);
        // A transparent pixel keeps its zero alpha at the front.
        let clear = vec![0x40, 0x50, 0x60, 0x00];
        assert_eq!(rgba_to_argb32(&clear), vec![0x00, 0x40, 0x50, 0x60]);
        // Length is preserved for a real icon.
        assert_eq!(
            rgba_to_argb32(&TrayVariant::Idle.rgba(16)).len(),
            16 * 16 * 4
        );
    }

    #[test]
    fn menu_labels_flip_with_auto_enabled() {
        assert_eq!(menu_labels(true).toggle_auto, "Pause claiming");
        assert_eq!(menu_labels(false).toggle_auto, "Resume claiming");
        assert_eq!(menu_labels(true).open_window, "Open Window");
        assert_eq!(menu_labels(true).quit, "Quit");
    }
}
