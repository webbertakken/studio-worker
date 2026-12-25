//! Config's card **Lend to Spinner**: the switch, the code, and what lending does or needs.  It is
//! applied and stored at once: every change goes to the daemon, which brings it about.
//! Rule: docs/runtime/lend-to-spinner.md, "The card".

use eframe::egui;

use crate::daemon_link::Action;
use crate::lending::wire::{LendingChange, LendingPhase, LendingStatus};

use super::super::theme::{Palette, Tone};
use super::super::widgets;

/// What is typed in the card and has not gone to the daemon yet.
#[derive(Default)]
pub struct LendingCard {
    code: String,
}

/// What a state asks of the person, as one button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Code,
    InstallWsl,
    RemoveEnvironment,
}

/// The one thing the person can do about this state, if there is any.
pub fn ask_of(status: &LendingStatus) -> Option<Ask> {
    match status.phase {
        LendingPhase::NeedsWsl => Some(Ask::InstallWsl),
        LendingPhase::Off if status.environment => Some(Ask::RemoveEnvironment),
        LendingPhase::NeedsCode | LendingPhase::TryingAgain if status.main.is_none() => {
            Some(Ask::Code)
        }
        _ => None,
    }
}

/// What lending does now, in one line, and its tone.
pub fn state_line(status: &LendingStatus) -> (String, Tone) {
    let main = status.main.as_deref().unwrap_or("the main");
    let with = |text: &str, tone: Tone| match &status.detail {
        Some(detail) => (format!("{text}: {detail}"), tone),
        None => (text.to_string(), tone),
    };
    match status.phase {
        LendingPhase::Off => match &status.detail {
            Some(detail) => (format!("Off: {detail}"), Tone::Bad),
            None => ("Off".into(), Tone::Neutral),
        },
        LendingPhase::NeedsCode => match &status.detail {
            Some(detail) => (detail.clone(), Tone::Bad),
            None => (
                "Paste a lender code. Spinner makes one on its Register page.".into(),
                Tone::Busy,
            ),
        },
        LendingPhase::Joining => ("Joining\u{2026}".into(), Tone::Busy),
        LendingPhase::NeedsWsl => match &status.detail {
            Some(detail) => (format!("Not installed: {detail}"), Tone::Bad),
            None => (
                "This computer needs Windows Subsystem for Linux first".into(),
                Tone::Busy,
            ),
        },
        LendingPhase::InstallingWsl => (
            "Installing Windows Subsystem for Linux. Windows asks for your approval; look for its \
             shield in the taskbar."
                .into(),
            Tone::Busy,
        ),
        LendingPhase::NeedsRestart => (
            "Restart this computer. Lending goes on by itself after that.".into(),
            Tone::Busy,
        ),
        LendingPhase::Fetching => with("Fetching the Linux environment", Tone::Busy),
        LendingPhase::Importing => (
            "Setting up the Linux environment\u{2026}".into(),
            Tone::Busy,
        ),
        LendingPhase::Connecting => with(&format!("Connecting to {main}"), Tone::Busy),
        LendingPhase::Ready => (format!("Ready for work from {main}"), Tone::Good),
        LendingPhase::HeldBack => with("Taking no jobs", Tone::Neutral),
        LendingPhase::Running => {
            let jobs = match status.jobs {
                1 => "1 job".to_string(),
                jobs => format!("{jobs} jobs"),
            };
            match &status.detail {
                None => (format!("Running {jobs} for {main}"), Tone::Good),
                Some(why) => (
                    format!("Finishing {jobs} for {main}, then none: {why}"),
                    Tone::Busy,
                ),
            }
        }
        LendingPhase::TryingAgain => {
            let why = status.detail.as_deref().unwrap_or("something failed");
            (format!("Trying again by itself: {why}"), Tone::Bad)
        }
        LendingPhase::Leaving => (format!("Leaving {main}\u{2026}"), Tone::Busy),
        LendingPhase::Removing => ("Removing the Linux environment\u{2026}".into(), Tone::Busy),
    }
}

/// Draw the card.  Answers what the person asked for.
pub fn render(ui: &mut egui::Ui, status: &LendingStatus, card: &mut LendingCard) -> Option<Action> {
    let mut action = None;
    widgets::card(ui, |ui| {
        widgets::section_label(ui, "LEND TO SPINNER");
        ui.add(
            egui::Label::new(widgets::muted(
                ui,
                "Test runs that wait in line on a Spinner on your network run on this computer's \
                 processor instead, in a Linux environment of their own that keeps up to 40 GB.  \
                 Applied at once.",
            ))
            .wrap(),
        );
        ui.add_space(4.0);
        egui::Grid::new("lend-to-spinner")
            .num_columns(2)
            .spacing([20.0, 10.0])
            .min_col_width(200.0)
            .show(ui, |ui| {
                action = rows(ui, status, card);
            });
    });
    action
}

fn rows(ui: &mut egui::Ui, status: &LendingStatus, card: &mut LendingCard) -> Option<Action> {
    let mut action = None;
    let change = |change: LendingChange| Some(Action::Lend(change));

    let label = ui.label("Lend to Spinner");
    let mut on = status.on;
    if ui.checkbox(&mut on, "").labelled_by(label.id).changed() {
        card.code.clear();
        action = change(LendingChange {
            on: Some(on),
            ..LendingChange::default()
        });
    }
    ui.end_row();

    let ask = ask_of(status);
    if ask == Some(Ask::Code) {
        let label = ui.label("Lender code");
        ui.horizontal(|ui| {
            let field = ui
                .add(
                    egui::TextEdit::singleline(&mut card.code)
                        .password(true)
                        .hint_text("spinner-lend-\u{2026}")
                        .desired_width(300.0),
                )
                .labelled_by(label.id);
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let is_typed = !card.code.trim().is_empty();
            let pressed = widgets::primary_button(ui, "Join", is_typed, 72.0).clicked();
            if is_typed && (pressed || entered) {
                action = change(LendingChange {
                    code: Some(std::mem::take(&mut card.code)),
                    ..LendingChange::default()
                });
            }
        });
        ui.end_row();
    }

    let label = ui.label("Only when I'm not using this computer");
    let mut only_when_idle = status.only_when_idle;
    if ui
        .checkbox(&mut only_when_idle, "")
        .labelled_by(label.id)
        .changed()
    {
        action = change(LendingChange {
            only_when_idle: Some(only_when_idle),
            ..LendingChange::default()
        });
    }
    ui.end_row();

    ui.label("State");
    ui.vertical(|ui| {
        let (text, tone) = state_line(status);
        let colour = match tone {
            Tone::Neutral => Palette::of_ui(ui).text,
            tone => Palette::of_ui(ui).tone(tone),
        };
        ui.horizontal_top(|ui| {
            widgets::status_dot(ui, tone, 0.0);
            ui.add(egui::Label::new(egui::RichText::new(text).color(colour)).wrap());
        });
        match ask {
            Some(Ask::InstallWsl) => {
                if widgets::primary_button(ui, "Install", true, 96.0).clicked() {
                    action = Some(Action::InstallWsl);
                }
                let hint =
                    "From Microsoft.  Windows asks for an administrator's approval, and for \
                            one restart.  Lending goes on by itself after that.";
                ui.add(egui::Label::new(widgets::muted(ui, hint)).wrap());
            }
            Some(Ask::RemoveEnvironment) => {
                if widgets::button(ui, "Remove the Linux environment", true, 200.0)
                    .on_hover_text("frees its disk space; lending again makes a new one")
                    .clicked()
                {
                    action = Some(Action::RemoveLendingEnvironment);
                }
            }
            Some(Ask::Code) | None => {}
        }
    });
    ui.end_row();
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHASES: [LendingPhase; 15] = [
        LendingPhase::Off,
        LendingPhase::NeedsCode,
        LendingPhase::Joining,
        LendingPhase::NeedsWsl,
        LendingPhase::InstallingWsl,
        LendingPhase::NeedsRestart,
        LendingPhase::Fetching,
        LendingPhase::Importing,
        LendingPhase::Connecting,
        LendingPhase::Ready,
        LendingPhase::HeldBack,
        LendingPhase::Running,
        LendingPhase::TryingAgain,
        LendingPhase::Leaving,
        LendingPhase::Removing,
    ];

    fn status(phase: LendingPhase, detail: Option<&str>) -> LendingStatus {
        LendingStatus {
            on: phase != LendingPhase::Off,
            main: Some("Desk".into()),
            phase,
            jobs: 2,
            detail: detail.map(String::from),
            ..LendingStatus::default()
        }
    }

    #[test]
    fn the_state_line_says_what_happens_and_with_whom() {
        for (phase, detail, line, tone) in [
            (LendingPhase::Off, None, "Off", Tone::Neutral),
            (
                LendingPhase::Off,
                Some("it broke"),
                "Off: it broke",
                Tone::Bad,
            ),
            (
                LendingPhase::NeedsCode,
                Some("The code has expired"),
                "The code has expired",
                Tone::Bad,
            ),
            (
                LendingPhase::Fetching,
                Some("120 MB"),
                "Fetching the Linux environment: 120 MB",
                Tone::Busy,
            ),
            (
                LendingPhase::Connecting,
                None,
                "Connecting to Desk",
                Tone::Busy,
            ),
            (
                LendingPhase::Ready,
                None,
                "Ready for work from Desk",
                Tone::Good,
            ),
            (
                LendingPhase::HeldBack,
                Some("this computer is in use"),
                "Taking no jobs: this computer is in use",
                Tone::Neutral,
            ),
            (
                LendingPhase::Running,
                None,
                "Running 2 jobs for Desk",
                Tone::Good,
            ),
            (
                LendingPhase::Running,
                Some("this worker is paused"),
                "Finishing 2 jobs for Desk, then none: this worker is paused",
                Tone::Busy,
            ),
            (
                LendingPhase::TryingAgain,
                Some("no answer"),
                "Trying again by itself: no answer",
                Tone::Bad,
            ),
        ] {
            assert_eq!(
                state_line(&status(phase, detail)),
                (line.to_string(), tone),
                "{phase:?}"
            );
        }
        let one = LendingStatus {
            jobs: 1,
            ..status(LendingPhase::Running, None)
        };
        assert_eq!(state_line(&one).0, "Running 1 job for Desk");
    }

    #[test]
    fn a_state_asks_for_at_most_one_thing() {
        let not_joined = |phase| LendingStatus {
            main: None,
            ..status(phase, None)
        };
        assert_eq!(
            ask_of(&not_joined(LendingPhase::NeedsCode)),
            Some(Ask::Code)
        );
        assert_eq!(
            ask_of(&not_joined(LendingPhase::TryingAgain)),
            Some(Ask::Code)
        );
        assert_eq!(ask_of(&status(LendingPhase::TryingAgain, None)), None);
        assert_eq!(
            ask_of(&status(LendingPhase::NeedsWsl, None)),
            Some(Ask::InstallWsl)
        );
        assert_eq!(ask_of(&status(LendingPhase::Off, None)), None);
        let left_behind = LendingStatus {
            environment: true,
            ..status(LendingPhase::Off, None)
        };
        assert_eq!(ask_of(&left_behind), Some(Ask::RemoveEnvironment));
    }

    #[test]
    fn the_card_draws_every_state() {
        let mut card = LendingCard::default();
        for phase in PHASES {
            for detail in [None, Some("a word about it")] {
                for (main, environment) in [(Some("Desk"), true), (None, false)] {
                    let status = LendingStatus {
                        main: main.map(String::from),
                        environment,
                        ..status(phase, detail)
                    };
                    egui::__run_test_ui(|ui| {
                        assert!(render(ui, &status, &mut card).is_none());
                    });
                }
            }
        }
    }
}
