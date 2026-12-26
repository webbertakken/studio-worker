//! The wall: a year of days, a column per week and a row per weekday, each
//! as bright as the work done on it.

use chrono::{Datelike, Days, NaiveDate};
use eframe::egui::{
    self, lerp, pos2, vec2, Align2, Color32, CornerRadius, EventFilter, Key, Pos2, Rect, RichText,
    Sense, Vec2,
};

use super::super::super::icons::{self, Icon};
use super::super::super::theme::{self, stroke, Palette};
use super::super::super::widgets;
use super::view::{count_jobs, kind_label, worked, History, Lens, Stat};

/// Weeks on the wall, this one included.
pub const WEEKS: u64 = crate::job_tally::HISTORY_DAYS / 7;
/// Room left of the squares for the weekday names, in points.
const WEEKDAY_GUTTER: f32 = 34.0;
/// Room above the squares for the month names, in points.
const MONTH_ROW: f32 = 18.0;
/// Gap between two squares, in points.
const GAP: f32 = 3.0;
/// Bounds of a square with its gap, in points.
const PITCH: std::ops::RangeInclusive<f32> = 12.0..=19.0;
/// Narrowest gap between two month names, in weeks.
const MONTH_EVERY_WEEKS: u64 = 3;
/// How long the wall takes to light up differently, in seconds.
const RELIGHT_SECS: f32 = 0.22;
/// How long today's square rings after a job, in seconds.
pub const RING_SECS: f64 = 1.4;
/// Share of its brightness a day keeps while other days are singled out.
const DIMMED: f32 = 0.3;

/// Where each day sits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WallLayout {
    /// Top left of the first square.
    origin: Pos2,
    pitch: f32,
    /// The Monday of the first week.
    first: NaiveDate,
    today: NaiveDate,
}

impl WallLayout {
    /// The wall at `min`, as large as `width` allows.
    pub fn new(min: Pos2, width: f32, today: NaiveDate) -> Self {
        let back = Days::new((WEEKS - 1) * 7 + u64::from(today.weekday().num_days_from_monday()));
        Self {
            origin: min + vec2(WEEKDAY_GUTTER, MONTH_ROW),
            pitch: Self::pitch(width),
            first: today.checked_sub_days(back).unwrap_or(today),
            today,
        }
    }

    fn pitch(width: f32) -> f32 {
        ((width - WEEKDAY_GUTTER) / WEEKS as f32)
            .floor()
            .clamp(*PITCH.start(), *PITCH.end())
    }

    /// The room a wall takes in `width`.
    pub fn size(width: f32) -> Vec2 {
        let pitch = Self::pitch(width);
        vec2(
            WEEKDAY_GUTTER + pitch * WEEKS as f32,
            MONTH_ROW + pitch * 7.0,
        )
    }

    /// Every day on the wall, oldest first.
    pub fn days(&self) -> impl Iterator<Item = NaiveDate> {
        let today = self.today;
        self.first.iter_days().take_while(move |day| *day <= today)
    }

    /// The square of `day`; `None` when it is not on the wall.
    pub fn square(&self, day: NaiveDate) -> Option<Rect> {
        if day < self.first || day > self.today {
            return None;
        }
        let n = (day - self.first).num_days();
        let at = vec2((n / 7) as f32, (n % 7) as f32) * self.pitch;
        Some(Rect::from_min_size(
            self.origin + at,
            Vec2::splat(self.pitch - GAP),
        ))
    }

    /// The day under `pos`; the gap after a square belongs to it.
    pub fn day_at(&self, pos: Pos2) -> Option<NaiveDate> {
        let at = (pos - self.origin) / self.pitch;
        if at.x < 0.0 || at.y < 0.0 || at.y >= 7.0 {
            return None;
        }
        let day = self
            .first
            .checked_add_days(Days::new(at.x as u64 * 7 + at.y as u64))?;
        (day <= self.today).then_some(day)
    }

    /// `days` further than `from`, kept on the wall; from nowhere, today.
    pub fn step(&self, from: Option<NaiveDate>, days: i64) -> NaiveDate {
        from.and_then(|day| day.checked_add_signed(chrono::Duration::days(days)))
            .unwrap_or(self.today)
            .clamp(self.first, self.today)
    }

    /// Each month's name over the week it starts in.
    pub fn months(&self) -> Vec<(f32, String)> {
        let mut months: Vec<(u64, String)> = Vec::new();
        for week in 0..WEEKS {
            let monday = self.first + Days::new(week * 7);
            let starts = (0..7)
                .map(|d| monday + Days::new(d))
                .find(|day| day.day() == 1);
            let Some(day) = starts.filter(|day| *day <= self.today) else {
                continue;
            };
            if months
                .last()
                .is_none_or(|(last, _)| week - last >= MONTH_EVERY_WEEKS)
            {
                months.push((week, day.format("%b").to_string()));
            }
        }
        months
            .into_iter()
            .map(|(week, name)| (self.origin.x + week as f32 * self.pitch, name))
            .collect()
    }
}

/// How the wall is looked at.
#[derive(Debug, Clone, Copy)]
pub struct WallLook {
    pub lens: Lens,
    /// The stat whose days are singled out.
    pub stat: Option<Stat>,
    /// Seconds since a job was counted while the page was open.
    pub ring: Option<f64>,
    pub reduce_motion: bool,
}

/// The share of the accent in a square of brightness `level` (0 to 4).
fn shade(level: u8) -> f32 {
    [0.0, 0.30, 0.52, 0.76, 1.0][usize::from(level.min(4))]
}

/// `from` turned into `to` by `t`, 0..=1.
pub fn mix(from: Color32, to: Color32, t: f32) -> Color32 {
    let channel = |a: u8, b: u8| lerp(f32::from(a)..=f32::from(b), t).round() as u8;
    Color32::from_rgb(
        channel(from.r(), to.r()),
        channel(from.g(), to.g()),
        channel(from.b(), to.b()),
    )
}

/// Draw the wall; answers the day clicked, or picked with `Enter`.
/// `cursor` is the day the arrow keys stand on while the wall has focus.
pub fn show(
    ui: &mut egui::Ui,
    history: &History,
    look: WallLook,
    cursor: &mut Option<NaiveDate>,
    opens: impl Fn(NaiveDate) -> bool,
) -> Option<NaiveDate> {
    let p = *Palette::of_ui(ui);
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(WallLayout::size(width), Sense::click());
    let layout = WallLayout::new(rect.min, width, history.today);

    let hovered = response.hover_pos().and_then(|pos| layout.day_at(pos));
    if response.has_focus() {
        move_cursor(ui, &response, &layout, cursor);
    } else {
        *cursor = None;
    }
    let pointed = hovered.or(*cursor);
    response.widget_info(|| {
        let said = pointed.map_or_else(
            || "The past year, a square per day. Arrow keys move through it.".to_string(),
            |day| format!("{}: {}", day_name(day), count_jobs(history.jobs_on(day))),
        );
        egui::WidgetInfo::labeled(egui::Role::Button, true, said)
    });

    paint_names(ui, &layout, rect);
    paint_squares(ui, history, look, &layout, pointed);
    if response.has_focus() && cursor.is_none() {
        ui.painter().rect_stroke(
            rect.expand(4.0),
            CornerRadius::same(6),
            stroke(2.0, p.accent),
            egui::StrokeKind::Inside,
        );
    }

    let day = pointed?;
    let square = layout.square(day)?;
    let can_open = opens(day);
    egui::Tooltip::always_open(
        ui.ctx().clone(),
        ui.layer_id(),
        response.id,
        square.expand(2.0),
    )
    .show(|ui| day_card(ui, history, day, can_open));
    if can_open && hovered.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    (response.clicked() && can_open).then_some(day)
}

/// Arrow keys walk the wall: a day up and down, a week left and right.
fn move_cursor(
    ui: &egui::Ui,
    response: &egui::Response,
    layout: &WallLayout,
    cursor: &mut Option<NaiveDate>,
) {
    ui.memory_mut(|m| {
        m.set_focus_lock_filter(
            response.id,
            EventFilter {
                horizontal_arrows: true,
                vertical_arrows: true,
                ..EventFilter::default()
            },
        );
    });
    let days = ui.input(|i| {
        [
            (Key::ArrowUp, -1),
            (Key::ArrowDown, 1),
            (Key::ArrowLeft, -7),
            (Key::ArrowRight, 7),
        ]
        .into_iter()
        .filter(|(key, _)| i.key_pressed(*key))
        .map(|(_, days)| days)
        .next()
    });
    if let Some(days) = days {
        *cursor = Some(layout.step(*cursor, days));
    }
}

fn paint_names(ui: &egui::Ui, layout: &WallLayout, rect: Rect) {
    let p = Palette::of_ui(ui);
    let font = egui::FontId::proportional(11.0);
    for (x, name) in layout.months() {
        ui.painter().text(
            pos2(x, rect.top()),
            Align2::LEFT_TOP,
            name,
            font.clone(),
            p.muted,
        );
    }
    for (row, name) in [(0.0, "Mon"), (2.0, "Wed"), (4.0, "Fri")] {
        let y = layout.origin.y + (row + 0.5) * layout.pitch - GAP / 2.0;
        ui.painter().text(
            pos2(rect.left(), y),
            Align2::LEFT_CENTER,
            name,
            font.clone(),
            p.muted,
        );
    }
}

fn paint_squares(
    ui: &egui::Ui,
    history: &History,
    look: WallLook,
    layout: &WallLayout,
    pointed: Option<NaiveDate>,
) {
    let p = Palette::of_ui(ui);
    let levels = history.levels(look.lens);
    let secs = if look.reduce_motion {
        0.0
    } else {
        RELIGHT_SECS
    };
    let radius = CornerRadius::same(3);
    for day in layout.days() {
        let Some(square) = layout.square(day) else {
            continue;
        };
        let lit = look.stat.and_then(|stat| stat.lights(history, day));
        let dim = if lit == Some(false) { DIMMED } else { 1.0 };
        let target = shade(levels.get(&day).copied().unwrap_or(0)) * dim;
        let id = egui::Id::unique(("home-wall", day));
        let brightness = ui.ctx().animate_value_with_time(id, target, secs);
        ui.painter()
            .rect_filled(square, radius, mix(p.neutral_soft, p.accent, brightness));
        let outline = if pointed == Some(day) {
            Some(stroke(2.0, p.text))
        } else if lit == Some(true) && look.stat != Some(Stat::Days) {
            Some(stroke(1.5, p.text))
        } else if day == history.today {
            Some(stroke(1.0, p.control_line))
        } else {
            None
        };
        if let Some(line) = outline {
            ui.painter()
                .rect_stroke(square, radius, line, egui::StrokeKind::Outside);
        }
    }
    if let (Some(at), false) = (look.ring, look.reduce_motion) {
        paint_ring(ui, layout, history.today, at);
    }
}

/// A ring leaving today's square: a job was just counted.
fn paint_ring(ui: &egui::Ui, layout: &WallLayout, today: NaiveDate, secs: f64) {
    let Some(square) = layout.square(today) else {
        return;
    };
    if secs >= RING_SECS {
        return;
    }
    let left = 1.0 - (secs / RING_SECS) as f32;
    let grown = 1.0 - left.powi(3);
    let p = Palette::of_ui(ui);
    ui.painter().rect_stroke(
        square.expand(2.0 + 16.0 * grown),
        CornerRadius::same((3.0 + 12.0 * grown) as u8),
        stroke(2.0, theme::with_alpha(p.accent, left)),
        egui::StrokeKind::Outside,
    );
    ui.ctx().request_repaint();
}

/// `Tue 22 December`.
fn day_name(day: NaiveDate) -> String {
    day.format("%a %-d %B").to_string()
}

fn day_card(ui: &mut egui::Ui, history: &History, day: NaiveDate, can_open: bool) {
    let p = *Palette::of_ui(ui);
    ui.set_max_width(240.0);
    ui.label(RichText::new(day_name(day)).strong().color(p.text));
    let Some(tally) = history.day(day) else {
        let none = if day == history.today {
            "No studio jobs yet today"
        } else {
            "No studio jobs"
        };
        ui.label(widgets::muted(ui, none));
        return;
    };
    let mut line = count_jobs(history.jobs_on(day));
    if tally.worked_ms > 0 {
        line = format!("{line}, {} of work", worked(tally.worked_ms));
    }
    ui.label(RichText::new(line).color(p.accent));
    for (kind, jobs) in &tally.jobs {
        ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = 18.0;
            icons::show(ui, Icon::of_kind(*kind), 14.0, p.muted);
            let count = super::super::super::format::format_count(*jobs);
            ui.label(RichText::new(count).color(p.text));
            ui.label(widgets::muted(ui, kind_label(*kind)));
        });
    }
    if can_open {
        ui.label(widgets::muted(ui, "Click to see its jobs").small());
    }
}

#[cfg(test)]
mod tests {
    use super::super::view::tests::day;
    use super::*;

    fn layout(today: NaiveDate) -> WallLayout {
        WallLayout::new(pos2(10.0, 20.0), 1044.0, today)
    }

    #[test]
    fn the_wall_ends_on_today_and_starts_on_a_monday_a_year_earlier() {
        // 1 to 7 June 2026 is a Monday to a Sunday.
        for d in 1..=7 {
            let today = day(6, d);
            let days: Vec<_> = layout(today).days().collect();
            assert_eq!(days.last(), Some(&today));
            assert_eq!(days[0].weekday(), chrono::Weekday::Mon);
            assert_eq!(days.len() as u64, (WEEKS - 1) * 7 + u64::from(d));
            assert!(days.len() as u64 <= crate::job_tally::HISTORY_DAYS);
        }
    }

    #[test]
    fn every_square_answers_its_own_day_gap_included() {
        let wall = layout(day(6, 3));
        for day in wall.days() {
            let square = wall.square(day).unwrap();
            assert_eq!(wall.day_at(square.center()), Some(day));
            assert_eq!(wall.day_at(square.max + vec2(1.0, 1.0)), Some(day));
        }
    }

    #[test]
    fn nothing_is_pointed_at_beside_the_wall_or_ahead_of_today() {
        let wall = layout(day(6, 3));
        let today = wall.square(day(6, 3)).unwrap().center();
        assert_eq!(wall.day_at(today + vec2(0.0, wall.pitch)), None);
        assert_eq!(wall.day_at(today + vec2(wall.pitch, 0.0)), None);
        assert_eq!(wall.day_at(wall.origin - vec2(1.0, 0.0)), None);
        assert_eq!(wall.day_at(wall.origin - vec2(0.0, 1.0)), None);
        assert_eq!(wall.square(day(6, 4)), None);
    }

    #[test]
    fn a_whole_year_fits_every_width_the_window_allows() {
        for width in [796.0, 1044.0, 1600.0] {
            assert!(WallLayout::size(width).x <= width, "{width}");
        }
    }

    #[test]
    fn the_keyboard_starts_on_today_and_stops_at_the_edges() {
        let wall = layout(day(6, 3));
        assert_eq!(wall.step(None, -7), day(6, 3));
        assert_eq!(wall.step(Some(day(6, 3)), -7), day(5, 27));
        assert_eq!(wall.step(Some(day(6, 3)), 1), day(6, 3));
        assert_eq!(wall.step(Some(wall.first), -1), wall.first);
    }

    #[test]
    fn every_month_is_named_once_and_never_on_top_of_another() {
        let months = layout(day(6, 3)).months();
        assert!((12..=13).contains(&months.len()), "{months:?}");
        assert_eq!(months.last().unwrap().1, "Jun");
        for pair in months.windows(2) {
            assert!(pair[1].0 - pair[0].0 >= 3.0 * 19.0, "{pair:?}");
        }
    }

    #[test]
    fn brighter_levels_hold_more_of_the_accent() {
        assert!((0..4).all(|level| shade(level) < shade(level + 1)));
        let (from, to) = (Color32::BLACK, Color32::WHITE);
        assert_eq!(mix(from, to, 0.0), from);
        assert_eq!(mix(from, to, 1.0), to);
    }
}
