//! The first frame of a window that starts out of the way.  eframe shows a window as soon as it has
//! painted it once, so without this the window flashes up and takes the focus, at every login and
//! after every update.
//! Rule: docs/runtime/daemon-and-tray.md, "Out of the way".

use std::time::{Duration, Instant};

/// How long the first frame may take to come and go.  An X11 window manager shows a window a while
/// after it was asked to, and so hides it later than winit says.  Safe range 1..=5 s.
const SETTLES_IN: Duration = Duration::from_secs(2);

/// Keeps the first frame unseen, until [`FirstFrame::over`].
pub struct FirstFrame {
    since: Instant,
    #[cfg(target_os = "linux")]
    ghost: Option<x11::Ghost>,
}

impl FirstFrame {
    /// To be called before eframe paints: as the app is created.
    pub fn unseen(cc: &eframe::CreationContext<'_>) -> Self {
        // eframe paints no minimised window, and Windows minimises one that was never shown.
        #[cfg(windows)]
        if let Some(window) = cc.winit_window() {
            window.set_minimized(true);
        }
        #[cfg(target_os = "macos")]
        let _ = cc;
        Self {
            since: Instant::now(),
            #[cfg(target_os = "linux")]
            ghost: x11::Ghost::of(cc),
        }
    }

    /// Whether the window is to be seen again: somebody opened it, or the frame is long gone.
    pub fn is_over(&self, visible: Option<bool>) -> bool {
        visible == Some(true) || self.since.elapsed() >= SETTLES_IN
    }

    /// From now on the window is seen when it is shown.
    pub fn over(self) {
        #[cfg(target_os = "linux")]
        if let Some(ghost) = self.ghost {
            ghost.lift();
        }
    }
}

#[cfg(target_os = "linux")]
mod x11 {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, PropMode, Window};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    const TRACE_TARGET: &str = "studio_worker::ui";

    type Answer<T> = Result<T, Box<dyn std::error::Error>>;

    /// An X11 window that is transparent, asks for no focus and has no place in the taskbar.
    pub struct Ghost {
        conn: RustConnection,
        window: Window,
        properties: [Atom; 3],
    }

    impl Ghost {
        /// `None` under Wayland, and where X11 refuses: the first frame is seen then.
        pub fn of(cc: &eframe::CreationContext<'_>) -> Option<Self> {
            let window = match cc.window_handle().ok()?.as_raw() {
                RawWindowHandle::Xlib(handle) => handle.window as Window,
                RawWindowHandle::Xcb(handle) => handle.window.get(),
                _ => return None,
            };
            Self::make(window).map_err(|e| warn(&*e)).ok()
        }

        fn make(window: Window) -> Answer<Self> {
            let (conn, _) = RustConnection::connect(None)?;
            let atom = |name: &str| -> Answer<Atom> {
                Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
            };
            let opacity = atom("_NET_WM_WINDOW_OPACITY")?;
            let user_time = atom("_NET_WM_USER_TIME")?;
            let state = atom("_NET_WM_STATE")?;
            let skip = [
                atom("_NET_WM_STATE_SKIP_TASKBAR")?,
                atom("_NET_WM_STATE_SKIP_PAGER")?,
            ];
            for (property, kind, value) in [
                (opacity, AtomEnum::CARDINAL, &[0][..]),
                (user_time, AtomEnum::CARDINAL, &[0][..]),
                (state, AtomEnum::ATOM, &skip[..]),
            ] {
                conn.change_property32(PropMode::REPLACE, window, property, kind, value)?
                    .check()?;
            }
            Ok(Self {
                conn,
                window,
                properties: [opacity, user_time, state],
            })
        }

        pub fn lift(self) {
            if let Err(e) = self.try_lift() {
                warn(&*e);
            }
        }

        fn try_lift(&self) -> Answer<()> {
            for property in self.properties {
                self.conn.delete_property(self.window, property)?.check()?;
            }
            Ok(self.conn.flush()?)
        }
    }

    fn warn(error: &dyn std::error::Error) {
        tracing::warn!(
            target: TRACE_TARGET,
            op = "first_frame",
            error = %error,
            "could not set how the window looks to the desktop"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_frame_is_over_once_the_window_is_opened_or_time_has_passed() {
        let mut first_frame = FirstFrame {
            since: Instant::now(),
            #[cfg(target_os = "linux")]
            ghost: None,
        };
        assert!(!first_frame.is_over(Some(false)));
        assert!(!first_frame.is_over(None));
        assert!(first_frame.is_over(Some(true)));
        first_frame.since -= SETTLES_IN;
        assert!(first_frame.is_over(Some(false)));
        first_frame.over();
    }
}
