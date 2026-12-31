//! The one question this window asks: may the worker tell its makers what goes wrong?
//!
//! It stands above every page until it is answered, and never comes back.  Both answers look the
//! same, for neither is the right one.  Config changes the answer later (`docs/operations/error-reports.md`).

use eframe::egui;

use super::theme::{Palette, Tone};
use super::widgets;
use crate::error_reports;

/// Where the question stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Ask {
    /// Nobody answered yet.
    #[default]
    Open,
    /// The answer is on its way to the daemon.
    Saving,
    /// The daemon could not keep the answer; the question stands again.
    NotSaved(String),
}

/// Whether to ask: the daemon says that nobody answered, and nothing in the environment did.
pub fn is_due(daemon_answers: bool, answer: Option<bool>, asks_the_person: bool) -> bool {
    daemon_answers && answer.is_none() && asks_the_person
}

/// Draw the question.  Answers what was pressed.
pub fn render(ui: &mut egui::Ui, ask: &Ask) -> Option<bool> {
    let mut answer = None;
    widgets::card(ui, |ui| {
        ui.label(egui::RichText::new("Tell the makers when something breaks?").strong());
        ui.add_space(4.0);
        let said = widgets::muted(
            ui,
            "The worker would send which fixed error message came up, during what, its version \
             and your system. Never a prompt, a picture, a file name, or who you are.",
        );
        ui.add(egui::Label::new(said).wrap());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let is_free = *ask != Ask::Saving;
            if widgets::button(ui, "Yes, tell them", is_free, 130.0).clicked() {
                answer = Some(true);
            }
            if widgets::button(ui, "No, thanks", is_free, 130.0).clicked() {
                answer = Some(false);
            }
            ui.add_space(8.0);
            ui.hyperlink_to("What exactly is sent", error_reports::ABOUT);
            match ask {
                Ask::Open => {}
                Ask::Saving => {
                    ui.spinner();
                }
                Ask::NotSaved(why) => {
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
    fn it_asks_only_while_nobody_answered() {
        assert!(is_due(true, None, true));
        assert!(!is_due(true, Some(true), true));
        assert!(!is_due(true, Some(false), true));
        assert!(!is_due(true, None, false), "the environment answered");
        assert!(!is_due(false, None, true), "nobody could keep the answer");
    }
}
