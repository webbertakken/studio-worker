//! The notice that the worker tells its makers what goes wrong, with the switch beside it.
//!
//! It stands above every page until somebody pressed one of its buttons, and never comes back.
//! Both buttons look the same, for neither is the right one.  Config changes it later
//! (`docs/operations/error-reports.md`).

use eframe::egui;

use super::theme::{Palette, Tone};
use super::widgets;
use crate::error_reports;

/// What the notice is called, in the window and as a desktop notification.
pub const TITLE: &str = "The makers hear when something breaks";

/// What the desktop notification says, for whoever has the window out of sight.
pub fn notification() -> String {
    format!(
        "{} You can turn it off in the worker's window.",
        error_reports::WHAT_IS_SENT
    )
}

/// Where the notice stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ErrorNotice {
    /// Nobody pressed a button yet.
    #[default]
    Open,
    /// The answer is on its way to the daemon.
    Saving,
    /// The daemon could not keep the answer; the notice stands again.
    NotSaved(String),
}

/// Whether to show it: the daemon says that nobody answered, and nothing in the environment did.
pub fn is_due(daemon_answers: bool, answer: Option<bool>, person_decides: bool) -> bool {
    daemon_answers && answer.is_none() && person_decides
}

/// Draw the notice.  Answers whether errors may still be told, once a button was pressed.
pub fn render(ui: &mut egui::Ui, notice: &ErrorNotice) -> Option<bool> {
    let mut answer = None;
    widgets::card(ui, |ui| {
        ui.label(egui::RichText::new(TITLE).strong());
        ui.add_space(4.0);
        let said = widgets::muted(ui, error_reports::WHAT_IS_SENT);
        ui.add(egui::Label::new(said).wrap());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let is_free = *notice != ErrorNotice::Saving;
            if widgets::button(ui, "OK", is_free, 130.0).clicked() {
                answer = Some(true);
            }
            if widgets::button(ui, "Turn it off", is_free, 130.0).clicked() {
                answer = Some(false);
            }
            ui.add_space(8.0);
            ui.hyperlink_to("What exactly is sent", error_reports::ABOUT);
            match notice {
                ErrorNotice::Open => {}
                ErrorNotice::Saving => {
                    ui.spinner();
                }
                ErrorNotice::NotSaved(why) => {
                    let p = Palette::of_ui(ui);
                    let text = format!("Not saved: {why}");
                    let label = egui::RichText::new(text).color(p.tone(Tone::Bad));
                    ui.add(egui::Label::new(label).truncate());
                }
            }
        });
    });
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_shows_only_while_nobody_answered() {
        assert!(is_due(true, None, true));
        assert!(!is_due(true, Some(true), true));
        assert!(!is_due(true, Some(false), true));
        assert!(!is_due(true, None, false), "the environment answered");
        assert!(!is_due(false, None, true), "nobody could keep the answer");
    }

    #[test]
    fn the_notification_says_what_is_sent_and_where_it_is_turned_off() {
        let said = notification();
        assert!(said.contains(error_reports::WHAT_IS_SENT), "{said}");
        assert!(said.contains("turn it off"), "{said}");
    }
}
