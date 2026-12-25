//! The stage and the last ten jobs beside it.  The stage shows the running
//! job, or the last one; pointing at a job in the list puts it on the stage.

use chrono::{DateTime, Utc};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, Layout, Rect, RichText, Sense, Vec2,
};

use super::super::super::format::{format_age, format_duration};
use super::super::super::icons::{self, Icon};
use super::super::super::theme::{self, stroke, Palette, Tone, CARD_RADIUS, CONTROL_RADIUS};
use super::super::super::widgets;
use super::super::jobs::{fit, JobCard, JobCardState, JobsView};
use super::wall::mix;

/// Jobs in the list.
pub const LISTED: usize = 10;
/// Height of one row of the list, in points: a WCAG 2.5.8 target.
pub const ROW_HEIGHT: f32 = 25.0;
/// Height of the list's title row, in points.
pub const LIST_TITLE: f32 = 26.0;
/// Height of the stage and the list beside it, whatever they show.
pub const STAGE_HEIGHT: f32 = LIST_TITLE + LISTED as f32 * ROW_HEIGHT;
/// Room between the stage's edge and what it shows, in points.
const STAGE_PADDING: f32 = 14.0;
/// The picture's widest share of the stage.
const ART_SHARE: f32 = 0.46;
/// How long a job takes to fade onto the stage, in seconds.
pub const FADE_SECS: f64 = 0.18;

/// The ground a picture throws its colour on: its hue, at a lightness text
/// stays readable on.
pub fn lit_ground(p: &Palette, cast: Color32) -> Color32 {
    let mut hsva = egui::ecolor::Hsva::from(cast);
    if p.dark {
        hsva.s = (hsva.s * 0.9).min(0.55);
        hsva.v = 0.028;
    } else {
        hsva.s = (hsva.s * 0.3).min(0.14);
        hsva.v = 0.93;
    }
    hsva.a = 1.0;
    hsva.into()
}

/// How long `job` ran against what its model usually takes.
#[derive(Debug, Clone, PartialEq)]
pub struct Pace {
    /// Share of the usual time that has passed, 0..=1.
    pub fraction: f32,
    pub line: String,
}

impl Pace {
    pub fn of(job: &JobCard, view: &JobsView, now: DateTime<Utc>) -> Option<Self> {
        let usual = view.usual_duration(job)?;
        let elapsed = job.elapsed(now);
        let ms = |d: chrono::Duration| d.num_milliseconds().max(0) as f32;
        let over = job.state == JobCardState::InFlight && elapsed > usual;
        let lead = if over {
            "longer than the usual"
        } else {
            "usually"
        };
        Some(Self {
            fraction: (ms(elapsed) / ms(usual).max(1.0)).min(1.0),
            line: format!("{lead} {}", format_duration(usual)),
        })
    }
}

/// `Running now`, `Done 12s ago`, `Failed 5m 12s ago`.
pub fn state_line(job: &JobCard, now: DateTime<Utc>) -> (String, Tone) {
    let ago = job.finished_at.map(|at| format_age(now, at));
    match (&job.state, ago) {
        (JobCardState::Failed(_), Some(ago)) => (format!("Failed {ago}"), Tone::Bad),
        (JobCardState::Completed, Some(ago)) => (format!("Done {ago}"), Tone::Good),
        _ => ("Running now".into(), Tone::Busy),
    }
}

/// What the stage draws besides the job.
pub struct StageLook {
    pub texture: Option<egui::TextureHandle>,
    /// The colour the picture throws on the stage.
    pub cast: Option<Color32>,
    pub pace: Option<Pace>,
    /// Further jobs running besides the one shown.
    pub more_running: usize,
    /// Strength of the running glow.
    pub glow: f32,
    /// How far the job has faded in, 0..=1.
    pub shown: f32,
}

/// Draw `job` on the stage in `rect`; answers the stage's response.
pub fn stage(
    ui: &mut egui::Ui,
    rect: Rect,
    job: &JobCard,
    look: &StageLook,
    now: DateTime<Utc>,
) -> egui::Response {
    let p = *Palette::of_ui(ui);
    let response = ui
        .interact(rect, ui.scope_id().with("home-stage"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let (state, tone) = state_line(job, now);
    response.widget_info(|| {
        let said = format!("{}. {state}. Open in Jobs", job.title());
        egui::WidgetInfo::labeled(egui::Role::Button, true, said)
    });

    let running = job.state == JobCardState::InFlight;
    let ground = look.cast.map_or(p.card, |c| lit_ground(&p, c));
    let border = if response.has_focus() {
        stroke(2.0, p.accent)
    } else if response.hovered() {
        stroke(1.0, p.control_line)
    } else if running {
        stroke(1.5, theme::with_alpha(p.accent, 0.35 + 0.65 * look.glow))
    } else {
        stroke(1.0, p.line)
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(CARD_RADIUS),
        ground,
        border,
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink(STAGE_PADDING);
    let side = inner.height().min(rect.width() * ART_SHARE);
    let art = Rect::from_min_size(
        pos2(inner.left(), inner.center().y - side / 2.0),
        vec2(side, side),
    );
    let words = Rect::from_min_max(pos2(art.right() + 18.0, inner.top() + 2.0), inner.max);
    widgets::within(ui, inner, Layout::default(), |ui| {
        ui.set_opacity(look.shown);
        paint_art(ui, art, job, look);
        widgets::within(ui, words, Layout::default(), |ui| {
            stage_words(ui, job, look, &state, tone, now);
        });
    });
    response
}

fn paint_art(ui: &egui::Ui, art: Rect, job: &JobCard, look: &StageLook) {
    let p = Palette::of_ui(ui);
    let radius = CornerRadius::same(CONTROL_RADIUS);
    match &look.texture {
        Some(texture) => {
            let size = fit(texture.resolution_vec2(), art.size(), 8.0);
            egui::Image::new(texture)
                .corner_radius(radius)
                .paint_at(ui, Rect::from_center_size(art.center(), size));
        }
        None => {
            ui.painter().rect_filled(art, radius, p.inset);
            if job.state == JobCardState::InFlight {
                paint_making(ui, art, look);
            }
            icons::paint(
                ui.painter(),
                Icon::of_kind(job.kind),
                icons::square(art.center(), 64.0),
                p.muted,
            );
        }
    }
}

/// Squares per side of the pattern a running job fills.
const MAKING_SIDE: u32 = 14;
/// Squares per side left free in its middle, for the kind's glyph.
const MAKING_HOLE: u32 = 6;

/// How far square `(x, y)` of a running job is lit, 0..=1, at `fraction` of
/// its usual time: each square has its own moment, all are lit at 1.
fn making_light(x: u32, y: u32, fraction: f32) -> f32 {
    // Knuth's multiplicative hash spreads neighbours over the whole time.
    let hash = (y * MAKING_SIDE + x + 1).wrapping_mul(2_654_435_761);
    let moment = (hash >> 16) as f32 / 65_536.0 * 0.94;
    ((fraction - moment) / 0.06).clamp(0.0, 1.0)
}

/// What a running job shows until it has a picture: squares like the wall's,
/// lighting up one by one towards its usual time.  Without a usual time they
/// breathe together.
fn paint_making(ui: &egui::Ui, art: Rect, look: &StageLook) {
    let p = Palette::of_ui(ui);
    let pitch = (art.width() - 12.0) / MAKING_SIDE as f32;
    let free = (MAKING_SIDE - MAKING_HOLE) / 2..(MAKING_SIDE + MAKING_HOLE) / 2;
    for y in 0..MAKING_SIDE {
        for x in (0..MAKING_SIDE).filter(|x| !(free.contains(x) && free.contains(&y))) {
            let light = match &look.pace {
                Some(pace) if pace.fraction < 1.0 => making_light(x, y, pace.fraction),
                _ => look.glow,
            };
            let at = art.min + vec2(6.0, 6.0) + vec2(x as f32, y as f32) * pitch;
            let square = Rect::from_min_size(at + vec2(1.5, 1.5), Vec2::splat(pitch - 3.0));
            let colour = mix(p.neutral_soft, p.accent, 0.62 * light);
            ui.painter()
                .rect_filled(square, CornerRadius::same(3), colour);
        }
    }
}

fn stage_words(
    ui: &mut egui::Ui,
    job: &JobCard,
    look: &StageLook,
    state: &str,
    tone: Tone,
    now: DateTime<Utc>,
) {
    let p = *Palette::of_ui(ui);
    let bounds = ui.max_rect();
    ui.horizontal(|ui| {
        let running = job.state == JobCardState::InFlight;
        widgets::status_dot(ui, tone, if running { look.glow } else { 0.0 });
        ui.add(egui::Label::new(RichText::new(state).color(p.tone(tone))).truncate());
        if look.more_running > 0 {
            ui.label(widgets::muted(ui, format!("+{} more", look.more_running)));
        }
    });
    ui.add_space(6.0);
    let colour = if job.has_prompt() { p.text } else { p.muted };
    clamped(ui, job.title(), 18.0, colour, 4);
    ui.add_space(4.0);
    ui.add(egui::Label::new(widgets::muted(ui, job.kind_line())).truncate());
    if let JobCardState::Failed(reason) = &job.state {
        ui.add_space(4.0);
        let reason = if reason.is_empty() {
            "No reason given"
        } else {
            reason
        };
        clamped(ui, reason, 13.0, p.bad, 2);
    }

    let foot = Rect::from_min_max(pos2(bounds.left(), bounds.bottom() - 64.0), bounds.max);
    widgets::within(ui, foot, Layout::default(), |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format_duration(job.elapsed(now)))
                    .size(22.0)
                    .strong()
                    .color(p.text),
            );
            if let Some(pace) = &look.pace {
                ui.add(egui::Label::new(widgets::muted(ui, &pace.line)).truncate());
            }
        });
        ui.add_space(2.0);
        let width = ui.available_width();
        match (&look.pace, &job.state) {
            (Some(pace), JobCardState::InFlight) => {
                widgets::meter(ui, width, 6.0, &[(pace.fraction, p.accent)]);
            }
            _ => ui.add_space(6.0),
        }
    });
}

/// `text` over at most `rows` lines, cut with an ellipsis.
fn clamped(ui: &mut egui::Ui, text: &str, size: f32, colour: Color32, rows: usize) {
    let mut layout = egui::text::LayoutJob::simple(
        text.to_string(),
        egui::FontId::proportional(size),
        colour,
        ui.available_width(),
    );
    layout.wrap.max_rows = rows;
    let galley = ui.ctx().fonts_mut(|f| f.layout_job(layout));
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, colour);
}

/// The stage before any job ran.
pub fn empty_stage(ui: &mut egui::Ui, rect: Rect) {
    let p = Palette::of_ui(ui);
    ui.painter().rect(
        rect,
        CornerRadius::same(CARD_RADIUS),
        p.card,
        stroke(1.0, p.line),
        egui::StrokeKind::Inside,
    );
    widgets::within(ui, rect.shrink(24.0), Layout::default(), |ui| {
        ui.add_space(rect.height() * 0.25);
        widgets::empty_state(
            ui,
            Icon::Worker,
            "Ready to work",
            "The first job shows here while this machine works on it.",
        );
    });
}

/// `now`, `5m`, `2h`, `3d`: an age that fits a narrow column.
pub fn short_age(now: DateTime<Utc>, when: DateTime<Utc>) -> String {
    let mins = now.signed_duration_since(when).num_minutes();
    match mins {
        ..1 => "now".into(),
        1..60 => format!("{mins}m"),
        60..1440 => format!("{}h", mins / 60),
        _ => format!("{}d", mins / 1440),
    }
}

/// One finished job in the list.
pub fn row(
    ui: &mut egui::Ui,
    job: &JobCard,
    texture: Option<&egui::TextureHandle>,
    now: DateTime<Utc>,
) -> egui::Response {
    let p = *Palette::of_ui(ui);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let (state, tone) = state_line(job, now);
    response.widget_info(|| {
        let said = format!("{}. {state}. Open in Jobs", job.title());
        egui::WidgetInfo::labeled(egui::Role::Button, true, said)
    });
    let pointed = response.hovered() || response.has_focus();
    let radius = CornerRadius::same(CONTROL_RADIUS);
    if pointed {
        ui.painter().rect_filled(rect, radius, p.card_hover);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            stroke(2.0, p.accent),
            egui::StrokeKind::Inside,
        );
    }

    let y = rect.center().y;
    let failed = matches!(job.state, JobCardState::Failed(_));
    let mark = if failed { Icon::Cross } else { Icon::Check };
    icons::paint(
        ui.painter(),
        mark,
        icons::square(pos2(rect.left() + 13.0, y), 13.0),
        p.tone(tone),
    );
    let tile = icons::square(pos2(rect.left() + 38.0, y), 20.0);
    match texture {
        Some(texture) => {
            let size = fit(texture.resolution_vec2(), tile.size(), 1.0);
            egui::Image::new(texture)
                .corner_radius(CornerRadius::same(3))
                .paint_at(ui, Rect::from_center_size(tile.center(), size));
        }
        None => icons::paint(
            ui.painter(),
            Icon::of_kind(job.kind),
            icons::square(tile.center(), 16.0),
            p.muted,
        ),
    }

    let small = egui::TextStyle::Small.resolve(ui.style());
    let at = job.finished_at.unwrap_or(job.started_at);
    let right = rect.right() - 8.0;
    for (x, text) in [
        (right, short_age(now, at)),
        (right - 40.0, format_duration(job.elapsed(now))),
    ] {
        ui.painter().text(
            pos2(x, y),
            Align2::RIGHT_CENTER,
            text,
            small.clone(),
            p.muted,
        );
    }
    let title = Rect::from_min_max(
        pos2(tile.right() + 8.0, rect.top()),
        pos2(right - 104.0, rect.bottom()),
    );
    widgets::within(ui, title, Layout::left_to_right(Align::Center), |ui| {
        let colour = if job.has_prompt() { p.text } else { p.muted };
        ui.add(
            egui::Label::new(RichText::new(job.title()).color(colour))
                .truncate()
                .show_tooltip_when_elided(false)
                .selectable(false),
        );
    });
    response
}

#[cfg(test)]
mod tests {
    use super::super::super::super::theme::{contrast_ratio, TEXT_CONTRAST_MIN};
    use super::*;
    use crate::runtime::JobSource;
    use crate::types::TaskKind;

    fn now() -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + chrono::Duration::days(20_000)
    }

    fn job(id: &str, state: JobCardState, started_secs_ago: i64, took_secs: i64) -> JobCard {
        let started_at = now() - chrono::Duration::seconds(started_secs_ago);
        JobCard {
            job_id: id.into(),
            kind: TaskKind::Image,
            model: "sdxl".into(),
            prompt: "a fox".into(),
            source: JobSource::Studio,
            finished_at: (state != JobCardState::InFlight)
                .then(|| started_at + chrono::Duration::seconds(took_secs)),
            state,
            started_at,
            has_thumbnail: false,
        }
    }

    fn view(took: &[i64]) -> JobsView {
        JobsView {
            running: vec![],
            history: took
                .iter()
                .enumerate()
                .map(|(n, secs)| job(&n.to_string(), JobCardState::Completed, 600, *secs))
                .collect(),
            local_api_url: None,
        }
    }

    #[test]
    fn text_stays_readable_whatever_picture_lights_the_stage() {
        for p in [Palette::DARK, Palette::LIGHT] {
            for hue in 0..36 {
                for (s, v) in [(1.0, 1.0), (0.5, 0.6), (0.0, 1.0), (1.0, 0.05)] {
                    let cast = egui::ecolor::Hsva::new(hue as f32 / 36.0, s, v, 1.0).into();
                    let ground = lit_ground(&p, cast);
                    for text in [p.text, p.muted, p.good, p.accent, p.bad] {
                        let ratio = contrast_ratio(text, ground);
                        assert!(
                            ratio >= TEXT_CONTRAST_MIN,
                            "{text:?} on {ground:?} is {ratio:.2} (dark: {})",
                            p.dark
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_running_job_is_held_against_its_models_usual_time() {
        let now = now();
        let view = view(&[10, 20, 60]);
        let pace = Pace::of(&job("run", JobCardState::InFlight, 5, 0), &view, now).unwrap();
        assert_eq!(pace.line, "usually 20s");
        assert!((pace.fraction - 0.25).abs() < 0.02, "{}", pace.fraction);
        let late = Pace::of(&job("run", JobCardState::InFlight, 50, 0), &view, now).unwrap();
        assert_eq!(late.line, "longer than the usual 20s");
        assert_eq!(late.fraction, 1.0);
        let done = Pace::of(&job("done", JobCardState::Completed, 50, 40), &view, now).unwrap();
        assert_eq!(done.line, "usually 20s");
    }

    #[test]
    fn a_running_jobs_squares_light_one_by_one_until_all_are_lit() {
        let lit = |fraction: f32| {
            (0..MAKING_SIDE * MAKING_SIDE)
                .filter(|n| making_light(n % MAKING_SIDE, n / MAKING_SIDE, fraction) > 0.5)
                .count()
        };
        let all = (MAKING_SIDE * MAKING_SIDE) as usize;
        assert_eq!(lit(0.0), 0);
        assert_eq!(lit(1.0), all);
        let half = lit(0.5) as f32 / all as f32;
        assert!((0.4..0.6).contains(&half), "{half}");
    }

    #[test]
    fn too_few_jobs_say_nothing_about_what_is_usual() {
        let run = job("run", JobCardState::InFlight, 5, 0);
        assert_eq!(Pace::of(&run, &view(&[10, 20]), now()), None);
    }

    #[test]
    fn the_state_reads_as_words_not_only_a_colour() {
        let now = now();
        let line = |state| state_line(&job("j", state, 30, 10), now);
        assert_eq!(line(JobCardState::InFlight).0, "Running now");
        let (done, tone) = line(JobCardState::Completed);
        assert_eq!(done, "Done 20s ago");
        assert_eq!(tone, Tone::Good);
        assert!(line(JobCardState::Failed("x".into()))
            .0
            .starts_with("Failed "));
    }

    #[test]
    fn ages_fit_a_narrow_column() {
        let now = now();
        let age = |mins| short_age(now, now - chrono::Duration::minutes(mins));
        assert_eq!(age(-3), "now");
        assert_eq!(age(0), "now");
        assert_eq!(age(59), "59m");
        assert_eq!(age(60), "1h");
        assert_eq!(age(3 * 1440 + 5), "3d");
    }
}
