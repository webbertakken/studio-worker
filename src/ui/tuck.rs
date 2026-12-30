//! Where the window goes when it makes way: at the start (config `start_minimised`) and when it is
//! closed.  In the tray nothing of it is left to see.  The taskbar is for a computer that shows no
//! tray icon, or cannot hide a window (Wayland): there the taskbar is the way back to it.
//! Rule: docs/runtime/daemon-and-tray.md, "Out of the way".

use eframe::egui::{Context, ViewportCommand};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tuck {
    /// Hidden: the tray icon opens it.
    Tray,
    /// Minimised: the taskbar opens it.
    Taskbar,
}

impl Tuck {
    /// `visible` is winit's answer, which is `None` where a window cannot be hidden.
    pub fn choose(tray_shows: bool, visible: Option<bool>) -> Self {
        match visible {
            Some(_) if tray_shows => Self::Tray,
            _ => Self::Taskbar,
        }
    }

    /// A stable word for the logs.
    pub fn label(self) -> &'static str {
        match self {
            Self::Tray => "tray",
            Self::Taskbar => "taskbar",
        }
    }

    /// Send the window there, from wherever it is.
    pub fn send(self, ctx: &Context) {
        match self {
            Self::Tray => ctx.send_viewport_cmd(ViewportCommand::Visible(false)),
            Self::Taskbar => {
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_goes_to_the_tray_only_where_the_tray_brings_it_back() {
        for (tray_shows, visible, expected) in [
            (true, Some(true), Tuck::Tray),
            (true, Some(false), Tuck::Tray),
            (true, None, Tuck::Taskbar),
            (false, Some(true), Tuck::Taskbar),
            (false, Some(false), Tuck::Taskbar),
            (false, None, Tuck::Taskbar),
        ] {
            assert_eq!(
                Tuck::choose(tray_shows, visible),
                expected,
                "tray shows: {tray_shows}, visible: {visible:?}"
            );
        }
    }
}
