//! Home: what this machine gives the studio, and what it makes right now.
//!
//! A headline with the total, the stage (the running job, or the one pointed
//! at in the last ten), and the wall of the past year.  Pointing at a kind or
//! a figure lights its days on the wall; every job and every day with jobs
//! opens the Jobs page.

mod stage;
pub mod view;
mod wall;

use eframe::egui::{self, pos2, vec2, Align, Align2, CornerRadius, Layout, Rect, RichText, Sense};
use jiff::{civil::Date, tz::TimeZone, Timestamp};

use crate::runtime::JobSource;
use crate::thumbnail::Thumbnails;
use crate::types::TaskKind;

use super::super::format::format_count;
use super::super::icons::{self, Icon};
use super::super::page::Page;
use super::super::theme::{stroke, Palette, CONTROL_RADIUS};
use super::super::widgets;
use super::jobs::{JobCard, JobsView, ThumbnailTextures};
use stage::{StageLook, LISTED, LIST_TITLE, STAGE_HEIGHT};
use view::{HomeView, Lens, Stat, StatFigure};
use wall::WallLook;

/// Height of the headline and the line under it, in points.
const HERO_HEIGHT: f32 = 58.0;
/// Width of what sits right of the headline, in points.
const HERO_ASIDE: f32 = 220.0;
/// The stage's share of the row it stands in.
const STAGE_SHARE: f32 = 0.55;
/// Gap between the page's parts besides the item spacing, in points.
const GAP: f32 = 8.0;
/// Gap between the stage and the list, in points.
const LIST_GAP: f32 = 18.0;
/// Height of a kind's button over the wall, in points.
const KIND_HEIGHT: f32 = 28.0;
/// Height of a figure under the wall, in points.
const FIGURE_HEIGHT: f32 = 48.0;
/// How long the total takes to count up after a job, in seconds.
const COUNT_UP_SECS: f32 = 0.8;

/// Where the operator wants to go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeAction {
    /// The Jobs page, with this job selected and in view.
    OpenJob(String),
    Open(Page),
}

/// What the pointer or the keyboard rests on.
#[derive(Debug, Clone, Default, PartialEq)]
struct Pointed {
    job: Option<String>,
    kind: Option<TaskKind>,
    stat: Option<Stat>,
}

/// What the page remembers between frames.
#[derive(Default)]
pub struct HomeState {
    /// The kind the wall keeps showing until it is picked again.
    kind: Option<TaskKind>,
    /// The figure whose days stay lit until it is picked again.
    stat: Option<Stat>,
    /// What the last frame pointed at: the stage and the wall are drawn
    /// before the list and the figures that steer them.
    pointed: Pointed,
    /// The day the arrow keys stand on while the wall has focus.
    cursor: Option<Date>,
    /// The job on the stage and since when, in egui seconds.
    staged: Option<(String, f64)>,
    last_total: Option<u64>,
    counted_at: Option<f64>,
}

impl HomeState {
    /// Note the total; a rise means a job was just counted.
    fn note_total(&mut self, total: u64, now: f64) {
        if self.last_total.is_some_and(|last| total > last) {
            self.counted_at = Some(now);
        }
        self.last_total = Some(total);
    }

    /// How far `job` has faded onto the stage, 0..=1.
    fn faded_in(&mut self, job: &str, now: f64, reduce_motion: bool) -> f32 {
        if self.staged.as_ref().is_none_or(|(id, _)| id != job) {
            // The first job stands there from the start.
            let since = if self.staged.is_none() {
                f64::NEG_INFINITY
            } else {
                now
            };
            self.staged = Some((job.to_string(), since));
        }
        let since = self.staged.as_ref().map_or(now, |(_, since)| *since);
        if reduce_motion {
            return 1.0;
        }
        let left = 1.0 - ((now - since) / stage::FADE_SECS).clamp(0.0, 1.0);
        (1.0 - left.powi(3)) as f32
    }
}

/// `picked` again clears it.
fn toggled<T: PartialEq>(current: Option<T>, picked: T) -> Option<T> {
    (current.as_ref() != Some(&picked)).then_some(picked)
}

/// The job on the stage: the one pointed at, else the longest running, else the last.
fn on_stage<'a>(jobs: &'a JobsView, pointed: Option<&str>) -> Option<&'a JobCard> {
    pointed
        .and_then(|id| jobs.find(id))
        .or_else(|| jobs.running.first())
        .or_else(|| jobs.history.first())
}

/// The newest studio job still listed that finished on `day` of this machine's clock.
fn job_of_day(jobs: &JobsView, day: Date) -> Option<&str> {
    jobs.history
        .iter()
        .filter(|c| c.source == JobSource::Studio)
        .find(|c| {
            c.finished_at
                .is_some_and(|at| TimeZone::system().to_datetime(at).date() == day)
        })
        .map(|c| c.job_id.as_str())
}

/// What the page needs besides its view.
pub struct HomeContext<'a> {
    pub jobs: &'a JobsView,
    pub thumbnails: &'a Thumbnails,
    pub textures: &'a mut ThumbnailTextures,
    pub state: &'a mut HomeState,
    pub glow: f32,
    pub reduce_motion: bool,
}

/// Draw the page; answers where the operator wants to go.
pub fn render(ui: &mut egui::Ui, view: &HomeView, cx: HomeContext<'_>) -> Option<HomeAction> {
    let HomeContext {
        jobs,
        thumbnails,
        textures,
        state,
        glow,
        reduce_motion,
    } = cx;
    let now = Timestamp::now();
    let time = ui.input(|i| i.time);
    textures.retain(jobs.job_ids());
    state.note_total(view.total, time);
    let mut pointed = Pointed::default();
    let mut action = hero(ui, view, reduce_motion);
    ui.add_space(GAP);

    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), STAGE_HEIGHT), Sense::hover());
    let split = row.left() + row.width() * STAGE_SHARE;
    let stage_rect = Rect::from_min_max(row.min, pos2(split, row.bottom()));
    let list_rect = Rect::from_min_max(pos2(split + LIST_GAP, row.top()), row.max);
    match on_stage(jobs, state.pointed.job.as_deref()) {
        Some(job) => {
            let shown = state.faded_in(&job.job_id, time, reduce_motion);
            if shown < 1.0 {
                ui.ctx().request_repaint();
            }
            let running = job.finished_at.is_none();
            let look = StageLook {
                texture: textures.of(ui.ctx(), thumbnails, job),
                cast: textures.cast(&job.job_id),
                pace: stage::Pace::of(job, jobs, now),
                more_running: if running { jobs.running.len() - 1 } else { 0 },
                glow,
                shown,
            };
            if stage::stage(ui, stage_rect, job, &look, now).clicked() {
                action = Some(HomeAction::OpenJob(job.job_id.clone()));
            }
        }
        None => stage::empty_stage(ui, stage_rect),
    }
    widgets::within(ui, list_rect, Layout::default(), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        if let Some(a) = last_jobs(ui, jobs, textures, thumbnails, &mut pointed, now) {
            action = Some(a);
        }
    });
    ui.add_space(GAP);

    if let Some(a) = year(ui, view, jobs, state, &mut pointed, time, reduce_motion) {
        action = Some(a);
    }
    if pointed != state.pointed {
        // What it steers was drawn already; draw it again at once.
        ui.ctx().request_repaint();
        state.pointed = pointed;
    }
    action
}

/// The headline, the line under it, and the next milestone beside them (or
/// the way to the registration while the studio has not let the worker in).
fn hero(ui: &mut egui::Ui, view: &HomeView, reduce_motion: bool) -> Option<HomeAction> {
    let p = *Palette::of_ui(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HERO_HEIGHT), Sense::hover());
    let split = rect.right() - HERO_ASIDE;
    let words = Rect::from_min_max(rect.min, pos2(split - 24.0, rect.bottom()));
    let aside = Rect::from_min_max(pos2(split, rect.top()), rect.max);

    widgets::within(ui, words, Layout::default(), |ui| {
        let secs = if reduce_motion { 0.0 } else { COUNT_UP_SECS };
        let id = egui::Id::unique("home-total");
        let counted = ui
            .ctx()
            .animate_value_with_time(id, view.total as f32, secs)
            .round() as u64;
        let (before, after) = &view.headline;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let words = |text: &str| RichText::new(text).size(25.0).strong().color(p.text);
            ui.label(words(before));
            if view.total > 0 {
                let total = RichText::new(format_count(counted.min(view.total)));
                ui.label(total.size(25.0).strong().color(p.accent));
                ui.label(words(after));
            }
        });
        ui.add(egui::Label::new(widgets::muted(ui, &view.note)).truncate());
    });

    let mut action = None;
    widgets::within(ui, aside, Layout::default(), |ui| {
        if !view.registered {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::primary_button(ui, "See registration", true, 160.0).clicked() {
                    action = Some(HomeAction::Open(Page::Worker));
                }
            });
            return;
        }
        let Some(milestone) = &view.milestone else {
            return;
        };
        ui.add_space(12.0);
        let block = ui.vertical(|ui| {
            ui.label(RichText::new(milestone.line()).color(p.text));
            ui.add_space(2.0);
            widgets::meter(ui, HERO_ASIDE, 6.0, &[(milestone.fraction, p.accent)]);
        });
        block.response.on_hover_text(milestone.hint());
    });
    action
}

/// The last ten finished jobs.
fn last_jobs(
    ui: &mut egui::Ui,
    jobs: &JobsView,
    textures: &mut ThumbnailTextures,
    thumbnails: &Thumbnails,
    pointed: &mut Pointed,
    now: Timestamp,
) -> Option<HomeAction> {
    let p = *Palette::of_ui(ui);
    let mut action = None;
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), LIST_TITLE),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_height(LIST_TITLE);
            title(ui, "Last 10 jobs");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let all = ui.add(egui::Link::new(RichText::new("All jobs").color(p.accent)));
                if all.clicked() {
                    action = Some(HomeAction::Open(Page::Jobs));
                }
            });
        },
    );
    if jobs.history.is_empty() {
        ui.add_space(8.0);
        ui.label(widgets::muted(ui, "Finished jobs line up here."));
    }
    for job in jobs.history.iter().take(LISTED) {
        let texture = textures.of(ui.ctx(), thumbnails, job);
        let response = ui
            .push_id(&job.job_id, |ui| stage::row(ui, job, texture.as_ref(), now))
            .inner;
        if response.hovered() || (response.has_focus() && pointed.job.is_none()) {
            pointed.job = Some(job.job_id.clone());
        }
        if response.clicked() {
            action = Some(HomeAction::OpenJob(job.job_id.clone()));
        }
    }
    action
}

/// The past year: the kinds, the wall and the figures that light it.
fn year(
    ui: &mut egui::Ui,
    view: &HomeView,
    jobs: &JobsView,
    state: &mut HomeState,
    pointed: &mut Pointed,
    time: f64,
    reduce_motion: bool,
) -> Option<HomeAction> {
    let mut action = None;
    widgets::card(ui, |ui| {
        let kind = state.pointed.kind.or(state.kind);
        let stat = state.pointed.stat.or(state.stat);
        ui.horizontal(|ui| {
            title(ui, "The past year");
            ui.add_space(8.0);
            // A kind under the pointer speaks before a figure that was picked earlier.
            let said = match state.pointed.kind {
                Some(kind) => view.caption(Some(kind), None),
                None => view.caption(kind, stat),
            };
            ui.add(egui::Label::new(widgets::muted(ui, said)).truncate());
        });
        ui.add_space(2.0);
        kinds(ui, view, state, pointed);
        ui.add_space(6.0);

        let lens = stat
            .and_then(Stat::lens)
            .filter(|_| state.pointed.kind.is_none())
            .unwrap_or(Lens::Jobs(kind));
        let look = WallLook {
            lens,
            stat: stat.filter(|_| state.pointed.kind.is_none()),
            ring: state.counted_at.map(|at| time - at),
            reduce_motion,
        };
        let opens = |day| job_of_day(jobs, day).is_some();
        let picked = wall::show(ui, &view.history, look, &mut state.cursor, opens);
        if let Some(id) = picked.and_then(|day| job_of_day(jobs, day)) {
            action = Some(HomeAction::OpenJob(id.to_string()));
        }
        ui.add_space(8.0);
        if let Some(a) = figures(ui, view, state, pointed) {
            action = Some(a);
        }
    });
    action
}

fn title(ui: &mut egui::Ui, text: &str) {
    let p = Palette::of_ui(ui);
    ui.label(RichText::new(text).size(15.0).strong().color(p.text));
}

/// A button per kind; picking one keeps the wall on it.
fn kinds(ui: &mut egui::Ui, view: &HomeView, state: &mut HomeState, pointed: &mut Pointed) {
    ui.horizontal_wrapped(|ui| {
        ui.set_min_height(KIND_HEIGHT);
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        if view.kinds.is_empty() {
            ui.label(widgets::muted(
                ui,
                "A square lights up for every day this machine works for the studio.",
            ));
            return;
        }
        if kind_button(ui, None, "Everything", view.total, state.kind.is_none()).clicked() {
            state.kind = None;
        }
        for row in &view.kinds {
            let selected = state.kind == Some(row.kind);
            let icon = Some(Icon::of_kind(row.kind));
            let response = kind_button(ui, icon, row.label, row.total, selected);
            if response.hovered() || response.has_focus() {
                pointed.kind = Some(row.kind);
            }
            if response.clicked() {
                state.kind = toggled(state.kind, row.kind);
            }
        }
    });
}

fn kind_button(
    ui: &mut egui::Ui,
    icon: Option<Icon>,
    label: &str,
    jobs: u64,
    selected: bool,
) -> egui::Response {
    let p = *Palette::of_ui(ui);
    let font = egui::FontId::proportional(13.0);
    let text = |text: String, colour| ui.painter().layout_no_wrap(text, font.clone(), colour);
    let name = text(label.to_string(), if jobs == 0 { p.muted } else { p.text });
    let count = text(
        format_count(jobs),
        if selected { p.accent } else { p.muted },
    );
    let icon_width = if icon.is_some() { 20.0 } else { 0.0 };
    let width = 20.0 + icon_width + name.size().x + 6.0 + count.size().x;
    let (rect, response) = ui.allocate_exact_size(vec2(width, KIND_HEIGHT), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        let said = format!("{label}: {}", format_count(jobs));
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, said)
    });
    picked_ground(ui, rect, &response, selected);
    let mut x = rect.left() + 10.0;
    if let Some(icon) = icon {
        let at = icons::square(pos2(x + 7.0, rect.center().y), 14.0);
        icons::paint(ui.painter(), icon, at, p.muted);
        x += icon_width;
    }
    for galley in [name, count] {
        let size = galley.size();
        let at = pos2(x, rect.center().y - size.y / 2.0);
        ui.painter().galley(at, galley, p.text);
        x += size.x + 6.0;
    }
    response
}

/// The ground of something that can be picked: quiet, pointed at, picked or focused.
fn picked_ground(ui: &egui::Ui, rect: Rect, response: &egui::Response, selected: bool) {
    let p = Palette::of_ui(ui);
    let radius = CornerRadius::same(CONTROL_RADIUS * 2);
    if selected {
        ui.painter().rect_filled(rect, radius, p.accent_soft);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, radius, p.neutral_soft);
    }
    if response.has_focus() {
        let line = stroke(2.0, p.accent);
        ui.painter()
            .rect_stroke(rect, radius, line, egui::StrokeKind::Inside);
    }
}

/// The figures under the wall, evenly spread; picking one keeps its days lit.
fn figures(
    ui: &mut egui::Ui,
    view: &HomeView,
    state: &mut HomeState,
    pointed: &mut Pointed,
) -> Option<HomeAction> {
    let mut action = None;
    let (row, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), FIGURE_HEIGHT), Sense::hover());
    let width = row.width() / view.stats.len() as f32;
    for (n, figure) in view.stats.iter().enumerate() {
        let rect = Rect::from_min_size(
            pos2(row.left() + n as f32 * width, row.top()),
            vec2(width - 6.0, FIGURE_HEIGHT),
        );
        let response = figure_button(ui, rect, figure, state.stat == Some(figure.stat));
        if response.hovered() || response.has_focus() {
            pointed.stat = Some(figure.stat);
        }
        if response.clicked() {
            match (figure.stat, &view.newest_failure) {
                (Stat::Finished, Some(id)) => action = Some(HomeAction::OpenJob(id.clone())),
                (Stat::Finished, None) => action = Some(HomeAction::Open(Page::Jobs)),
                (stat, _) => state.stat = toggled(state.stat, stat),
            }
        }
    }
    action
}

fn figure_button(
    ui: &mut egui::Ui,
    rect: Rect,
    figure: &StatFigure,
    selected: bool,
) -> egui::Response {
    let p = *Palette::of_ui(ui);
    let response = ui
        .interact(
            rect,
            ui.scope_id().with(("home-figure", figure.stat)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        let said = format!("{} {}. {}", figure.value, figure.caption, figure.hint);
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, said)
    });
    picked_ground(ui, rect, &response, selected);
    let left = rect.left() + 10.0;
    let value = if response.hovered() || selected {
        p.accent
    } else {
        p.text
    };
    ui.painter().text(
        pos2(left, rect.top() + 5.0),
        Align2::LEFT_TOP,
        &figure.value,
        egui::FontId::proportional(18.0),
        value,
    );
    ui.painter().text(
        pos2(left, rect.bottom() - 6.0),
        Align2::LEFT_BOTTOM,
        &figure.caption,
        egui::FontId::proportional(12.0),
        p.muted,
    );
    response
}

#[cfg(test)]
mod tests {
    use super::super::super::theme;
    use super::view::tests::{counts, registered, tally};
    use super::view::HomeInputs;
    use super::*;
    use crate::job_tally::{DayTally, TallySnapshot};
    use crate::runtime::{CurrentJob, JobOutcome, RecentJob, WorkerObservers};
    use jiff::{SignedDuration, ToSpan};

    fn today() -> Date {
        jiff::ZonedDateTime::now().date()
    }

    /// `n` finished studio jobs, `job-0` the newest; every third one failed.
    fn observers(n: usize, running: usize) -> WorkerObservers {
        let o = WorkerObservers::default();
        let now = Timestamp::now();
        for i in 0..n {
            o.recent_jobs.lock().push_back(RecentJob {
                job_id: format!("job-{i}"),
                kind: TaskKind::ALL[i % TaskKind::ALL.len()],
                model: "m".into(),
                prompt: format!("prompt {i}"),
                outcome: if i % 3 == 2 {
                    JobOutcome::Failed {
                        reason: "boom".into(),
                    }
                } else {
                    JobOutcome::Completed
                },
                started_at: now - SignedDuration::from_secs(i as i64 + 3),
                finished_at: now - SignedDuration::from_secs(i as i64),
                source: JobSource::Studio,
            });
        }
        for i in 0..running {
            o.active_jobs.lock().push(CurrentJob {
                job_id: format!("run-{i}"),
                kind: TaskKind::Image,
                model: "m".into(),
                prompt: "a fox".into(),
                started_at: now - SignedDuration::from_secs(20 - i as i64),
                source: JobSource::Studio,
            });
        }
        o
    }

    fn busy_tally() -> TallySnapshot {
        let work = |back: i64, jobs| DayTally {
            day: today() - back.days(),
            jobs: counts(&[(TaskKind::Image, jobs), (TaskKind::Llm, 1)]),
            worked_ms: jobs * 9000,
        };
        tally(
            vec![work(300, 4), work(2, 9), work(1, 3), work(0, 5)],
            today(),
        )
    }

    /// A page drawn over several frames with one egui context.
    struct Sheet {
        ctx: egui::Context,
        state: HomeState,
        textures: ThumbnailTextures,
        observers: WorkerObservers,
        tally: TallySnapshot,
        time: f64,
    }

    impl Sheet {
        fn new(observers: WorkerObservers, tally: TallySnapshot) -> Self {
            let ctx = egui::Context::default();
            theme::apply(&ctx, theme::ThemeChoice::Dark);
            Self {
                ctx,
                state: HomeState::default(),
                textures: ThumbnailTextures::default(),
                observers,
                tally,
                time: 0.0,
            }
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> Option<HomeAction> {
            self.time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1080.0, 800.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let jobs = JobsView::build(&self.observers);
            let view = HomeView::build(HomeInputs {
                tally: &self.tally,
                jobs: &jobs,
                registration: &registered(),
                paused: false,
                today: today(),
            });
            let mut action = None;
            let mut out = self.ctx.run_ui(input, |ui| {
                action = render(
                    ui,
                    &view,
                    HomeContext {
                        jobs: &jobs,
                        thumbnails: &self.observers.thumbnails,
                        textures: &mut self.textures,
                        state: &mut self.state,
                        glow: 0.5,
                        reduce_motion: false,
                    },
                );
            });
            out.textures_delta.clear();
            action
        }

        fn point(&mut self, at: egui::Pos2) {
            self.frame(vec![egui::Event::PointerMoved(at)]);
            self.frame(vec![]);
        }

        fn click(&mut self, at: egui::Pos2) -> Option<HomeAction> {
            self.point(at);
            let press = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let down = self.frame(vec![press(true)]);
            self.frame(vec![press(false)]).or(down)
        }
    }

    /// The middle of row `n` of the list.
    fn row_at(n: usize) -> egui::Pos2 {
        let top = HERO_HEIGHT + 6.0 + GAP + LIST_TITLE;
        pos2(900.0, top + (n as f32 + 0.5) * stage::ROW_HEIGHT)
    }

    #[test]
    fn pointing_at_a_job_puts_it_on_the_stage_and_leaving_brings_the_running_one_back() {
        let mut page = Sheet::new(observers(12, 2), busy_tally());
        page.frame(vec![]);
        assert_eq!(page.state.staged.as_ref().unwrap().0, "run-0");
        page.point(row_at(3));
        assert_eq!(page.state.staged.as_ref().unwrap().0, "job-3");
        page.point(pos2(5.0, 5.0));
        assert_eq!(page.state.staged.as_ref().unwrap().0, "run-0");
    }

    #[test]
    fn clicking_a_job_opens_it_on_the_jobs_page() {
        let mut page = Sheet::new(observers(12, 0), busy_tally());
        page.frame(vec![]);
        assert_eq!(
            page.click(row_at(9)),
            Some(HomeAction::OpenJob("job-9".into()))
        );
        assert_eq!(
            page.click(pos2(100.0, 200.0)),
            Some(HomeAction::OpenJob("job-0".into())),
            "the stage opens the job on it"
        );
    }

    #[test]
    fn only_ten_jobs_are_listed() {
        let mut page = Sheet::new(observers(12, 0), busy_tally());
        page.frame(vec![]);
        assert_ne!(
            page.click(row_at(10)),
            Some(HomeAction::OpenJob("job-10".into()))
        );
    }

    #[test]
    fn a_counted_job_rings_and_the_first_total_does_not() {
        let mut state = HomeState::default();
        state.note_total(40, 1.0);
        assert_eq!(state.counted_at, None);
        state.note_total(40, 2.0);
        assert_eq!(state.counted_at, None);
        state.note_total(41, 3.0);
        assert_eq!(state.counted_at, Some(3.0));
    }

    #[test]
    fn a_job_fades_in_unless_it_is_the_first_or_motion_is_reduced() {
        let mut state = HomeState::default();
        assert_eq!(state.faded_in("a", 1.0, false), 1.0);
        assert_eq!(state.faded_in("b", 2.0, false), 0.0);
        assert!(state.faded_in("b", 2.05, false) > 0.3);
        assert_eq!(state.faded_in("b", 2.5, false), 1.0);
        assert_eq!(state.faded_in("c", 3.0, true), 1.0);
    }

    #[test]
    fn picking_again_clears() {
        assert_eq!(toggled(None, Stat::Best), Some(Stat::Best));
        assert_eq!(toggled(Some(Stat::Best), Stat::Best), None);
        assert_eq!(toggled(Some(Stat::Best), Stat::Time), Some(Stat::Time));
    }

    #[test]
    fn a_day_opens_its_newest_listed_studio_job() {
        let o = observers(3, 0);
        let mut local = o.recent_jobs.lock()[0].clone();
        local.job_id = "local".into();
        local.source = JobSource::Local;
        local.finished_at = Timestamp::now() + SignedDuration::from_millis(1);
        let day = TimeZone::system()
            .to_datetime(o.recent_jobs.lock()[0].finished_at)
            .date();
        o.local_jobs.lock().push_front(local);
        let jobs = JobsView::build(&o);
        assert_eq!(job_of_day(&jobs, day), Some("job-0"));
        assert_eq!(job_of_day(&jobs, day - 40i64.days()), None);
    }

    #[test]
    fn every_state_of_the_page_draws() {
        for (jobs, running, tally) in [
            (0, 0, TallySnapshot::default()),
            (0, 1, busy_tally()),
            (12, 0, busy_tally()),
        ] {
            let mut page = Sheet::new(observers(jobs, running), tally);
            for stat in [None, Some(Stat::Time), Some(Stat::Streak), Some(Stat::Days)] {
                page.state.stat = stat;
                page.state.counted_at = Some(page.time);
                page.frame(vec![]);
            }
        }
    }

    #[test]
    fn a_worker_the_studio_has_not_let_in_is_shown_the_way() {
        let jobs = JobsView::build(&WorkerObservers::default());
        let view = HomeView::build(HomeInputs {
            tally: &TallySnapshot::default(),
            jobs: &jobs,
            registration: &super::super::worker::RegistrationView::Initialising,
            paused: false,
            today: today(),
        });
        assert!(!view.registered);
        egui::__run_test_ui(|ui| {
            assert_eq!(hero(ui, &view, true), None);
        });
    }
}
