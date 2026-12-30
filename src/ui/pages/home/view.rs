//! What Home says, as pure data: the year of days behind the wall, the
//! headline, the next milestone, the kinds and the stats.

use std::collections::BTreeMap;

use chrono::{Days, NaiveDate};

use crate::job_tally::{sum, DayTally, TallySnapshot, HISTORY_DAYS};
use crate::runtime::JobSource;
use crate::types::TaskKind;

use super::super::super::format::{format_count, format_duration};
use super::super::jobs::{JobCardState, JobsView};
use super::super::worker::RegistrationView;

/// What the brightness of a day on the wall stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lens {
    /// Jobs completed, of one kind or of every kind.
    Jobs(Option<TaskKind>),
    /// Time spent on them.
    Time,
}

/// The days this machine worked for the studio, up to today.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    days: BTreeMap<NaiveDate, DayTally>,
    pub today: NaiveDate,
}

impl History {
    pub fn new(days: &[DayTally], today: NaiveDate) -> Self {
        Self {
            days: days
                .iter()
                .filter(|d| d.day <= today && sum(&d.jobs) > 0)
                .map(|d| (d.day, d.clone()))
                .collect(),
            today,
        }
    }

    pub fn day(&self, day: NaiveDate) -> Option<&DayTally> {
        self.days.get(&day)
    }

    pub fn jobs_on(&self, day: NaiveDate) -> u64 {
        self.day(day).map_or(0, |d| sum(&d.jobs))
    }

    /// What `lens` measures on `day`.
    pub fn value(&self, day: NaiveDate, lens: Lens) -> u64 {
        let Some(tally) = self.day(day) else {
            return 0;
        };
        match lens {
            Lens::Jobs(None) => sum(&tally.jobs),
            Lens::Jobs(Some(kind)) => tally.jobs.get(&kind).copied().unwrap_or(0),
            Lens::Time => tally.worked_ms,
        }
    }

    /// How brightly each day with something to show under `lens` lights, 1
    /// to 4: its quarter among those days, so one huge day never dims the rest.
    pub fn levels(&self, lens: Lens) -> BTreeMap<NaiveDate, u8> {
        let mut values: Vec<u64> = self
            .days
            .keys()
            .map(|day| self.value(*day, lens))
            .filter(|v| *v > 0)
            .collect();
        values.sort_unstable();
        self.days
            .keys()
            .filter_map(|day| {
                let value = self.value(*day, lens);
                let at_most = values.partition_point(|v| *v <= value);
                (value > 0).then(|| (*day, (4 * at_most).div_ceil(values.len()) as u8))
            })
            .collect()
    }

    /// The day with the most jobs, the latest of equals.
    pub fn best(&self) -> Option<(NaiveDate, u64)> {
        self.days
            .keys()
            .map(|day| (*day, self.jobs_on(*day)))
            .max_by_key(|(day, jobs)| (*jobs, *day))
    }

    /// First and last day of the unbroken run that reaches today, or
    /// yesterday while today has no job yet.
    pub fn streak(&self) -> Option<(NaiveDate, NaiveDate)> {
        let last = [Some(self.today), self.today.pred_opt()]
            .into_iter()
            .flatten()
            .find(|day| self.days.contains_key(day))?;
        let mut first = last;
        while let Some(before) = first.pred_opt().filter(|d| self.days.contains_key(d)) {
            first = before;
        }
        Some((first, last))
    }

    /// Length of [`Self::streak`], in days.
    pub fn streak_days(&self) -> u64 {
        self.streak()
            .map_or(0, |(first, last)| (last - first).num_days() as u64 + 1)
    }

    pub fn days_worked(&self) -> u64 {
        self.days.len() as u64
    }

    pub fn worked_ms(&self) -> u64 {
        self.days.values().map(|d| d.worked_ms).sum()
    }

    /// The first day whose time was counted, when earlier days have jobs only.
    fn time_counted_from(&self) -> Option<NaiveDate> {
        let first = self.days.values().find(|d| d.worked_ms > 0)?.day;
        (self.days.keys().next() != Some(&first)).then_some(first)
    }

    /// Jobs per day over the last seven days before today.
    fn weekly_pace(&self) -> f64 {
        let jobs: u64 = (1..=7)
            .filter_map(|back| self.today.checked_sub_days(Days::new(back)))
            .map(|day| self.jobs_on(day))
            .sum();
        jobs as f64 / 7.0
    }
}

/// The round number the total is on its way to.
#[derive(Debug, Clone, PartialEq)]
pub struct Milestone {
    pub target: u64,
    pub left: u64,
    /// How far between the last round number and this one, 0..=1.
    pub fraction: f32,
    /// Days until it at the past week's pace; `None` after an idle week.
    pub days_away: Option<u64>,
}

/// Round numbers worth a mention: 10, 25, 50, 100, 250, 500, 1,000, ...
fn milestones() -> impl Iterator<Item = u64> {
    (1..=18u32).flat_map(|zeros| {
        let ten = 10u64.pow(zeros);
        [ten, ten / 2 * 5, ten * 5]
    })
}

impl Milestone {
    /// The next round number after `total`; `None` before the first job.
    pub fn next(total: u64, weekly_pace: f64) -> Option<Self> {
        if total == 0 {
            return None;
        }
        let target = milestones().find(|m| *m > total)?;
        let previous = milestones().take_while(|m| *m <= total).last().unwrap_or(0);
        let left = target - total;
        Some(Self {
            target,
            left,
            fraction: (total - previous) as f32 / (target - previous) as f32,
            days_away: (weekly_pace > 0.0).then(|| (left as f64 / weekly_pace).ceil() as u64),
        })
    }

    /// The largest round number reached by today's jobs.
    fn passed_today(total: u64, today: u64) -> Option<u64> {
        milestones()
            .take_while(|m| *m <= total)
            .last()
            .filter(|m| total.saturating_sub(today) < *m)
    }

    /// `188 more to 5,000`.
    pub fn line(&self) -> String {
        format!(
            "{} more to {}",
            format_count(self.left),
            format_count(self.target)
        )
    }

    pub fn hint(&self) -> String {
        match self.days_away {
            Some(1) => "At the past week's pace: within a day.".into(),
            Some(days) => format!(
                "At the past week's pace: about {} days.",
                format_count(days)
            ),
            None => "The past week had no studio jobs to set a pace by.".into(),
        }
    }
}

/// One kind of job the worker did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindRow {
    pub kind: TaskKind,
    pub label: &'static str,
    pub today: u64,
    pub total: u64,
}

impl KindRow {
    fn hint(&self) -> String {
        if self.total == 0 {
            return format!("{}: none yet.", self.label);
        }
        format!(
            "{}: {} in total, {} today.",
            self.label,
            format_count(self.total),
            format_count(self.today)
        )
    }
}

/// The assets people make in the studio: listed from the first job on, done
/// or not, so nobody wonders whether a machine can.
const ASSET_KINDS: [TaskKind; 5] = [
    TaskKind::Image,
    TaskKind::Mesh,
    TaskKind::Svg,
    TaskKind::Sound,
    TaskKind::Music,
];

/// What a job of `kind` made, as a plural noun.
pub fn kind_label(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Image => "Images",
        TaskKind::Llm => "Text",
        TaskKind::AudioStt => "Transcriptions",
        TaskKind::AudioTts => "Speech",
        TaskKind::Video => "Videos",
        TaskKind::Mesh => "3D models",
        TaskKind::Svg => "SVG drawings",
        TaskKind::Vision => "Detections",
        TaskKind::WakeWord => "Wake words",
        TaskKind::ModelConvert => "Model conversions",
        TaskKind::Sound => "Sound effects",
        TaskKind::Music => "Songs",
        TaskKind::AudioJudge => "Hearings",
        TaskKind::Tests => "Test runs",
    }
}

/// The figures under the wall; pointing at one lights its days.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stat {
    Today,
    Time,
    Best,
    Streak,
    Days,
    Finished,
}

impl Stat {
    /// The lens this stat looks at the wall through, when not the kind's.
    pub fn lens(self) -> Option<Lens> {
        (self == Stat::Time).then_some(Lens::Time)
    }

    /// Whether `day` is one of this stat's days; `None` when it singles none out.
    pub fn lights(self, history: &History, day: NaiveDate) -> Option<bool> {
        match self {
            Stat::Today => Some(day == history.today),
            Stat::Best => Some(history.best().is_some_and(|(best, _)| best == day)),
            Stat::Streak => Some(
                history
                    .streak()
                    .is_some_and(|(first, last)| (first..=last).contains(&day)),
            ),
            Stat::Days => Some(history.day(day).is_some()),
            Stat::Time | Stat::Finished => None,
        }
    }
}

/// One figure, its caption, and what the wall's caption says while it is pointed at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatFigure {
    pub stat: Stat,
    pub value: String,
    pub caption: String,
    pub hint: String,
}

/// The page, ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct HomeView {
    pub total: u64,
    /// What the headline says around the total: before and after it.
    pub headline: (String, String),
    pub note: String,
    /// Registered with the studio; otherwise the Worker page says what is missing.
    pub registered: bool,
    pub milestone: Option<Milestone>,
    pub history: History,
    /// The [`ASSET_KINDS`] and every other kind with at least one job, in
    /// [`TaskKind::ALL`] order so they never move.  Empty before the first job.
    pub kinds: Vec<KindRow>,
    pub stats: Vec<StatFigure>,
    /// The newest failed job among the recent studio jobs.
    pub newest_failure: Option<String>,
}

/// Everything [`HomeView`] is built from.
pub struct HomeInputs<'a> {
    pub tally: &'a TallySnapshot,
    pub jobs: &'a JobsView,
    pub registration: &'a RegistrationView,
    pub paused: bool,
    /// Today on this machine's clock.
    pub today: NaiveDate,
}

const THANKS: &str = "Thank you for lending it to the studio.";

impl HomeView {
    pub fn build(i: HomeInputs<'_>) -> Self {
        let history = History::new(&i.tally.days, i.today);
        let total = sum(&i.tally.total);
        let today = sum(&i.tally.today);
        let recent: Vec<_> = i
            .jobs
            .history
            .iter()
            .filter(|c| c.source == JobSource::Studio)
            .collect();
        let failed: Vec<_> = recent
            .iter()
            .filter(|c| matches!(c.state, JobCardState::Failed(_)))
            .collect();
        Self {
            total,
            headline: headline(total),
            note: note(&i, &history, total, today),
            registered: matches!(i.registration, RegistrationView::Registered { .. }),
            milestone: Milestone::next(total, history.weekly_pace()),
            kinds: kinds(i.tally),
            stats: stats(&history, today, recent.len(), failed.len()),
            newest_failure: failed.first().map(|c| c.job_id.clone()),
            history,
        }
    }

    /// The caption beside the wall's title while `kind` or `stat` is pointed at.
    pub fn caption(&self, kind: Option<TaskKind>, stat: Option<Stat>) -> String {
        if let Some(figure) = self.stats.iter().find(|f| Some(f.stat) == stat) {
            return figure.hint.clone();
        }
        if let Some(row) = self.kinds.iter().find(|k| Some(k.kind) == kind) {
            return row.hint();
        }
        "Each square is a day. Brighter means more jobs.".into()
    }
}

fn headline(total: u64) -> (String, String) {
    match total {
        0 => (
            "This machine is ready for its first studio job".into(),
            String::new(),
        ),
        1 => (
            "This machine has done ".into(),
            " job for the studio".into(),
        ),
        _ => (
            "This machine has done ".into(),
            " jobs for the studio".into(),
        ),
    }
}

/// The line under the headline: what stands in the way, or the best true
/// thing about today.
fn note(i: &HomeInputs<'_>, history: &History, total: u64, today: u64) -> String {
    match i.registration {
        RegistrationView::Registered { .. } => {}
        RegistrationView::Initialising => {
            return "It is asking the studio for a place. Until then it only does local work."
                .into()
        }
        RegistrationView::Pending { code, .. } => {
            return format!("Its code is {code}. The studio's owner compares it and lets it in.")
        }
        RegistrationView::Rejected { .. } => {
            return "The studio turned it down. The Worker page says why, and can ask again.".into()
        }
    }
    if i.paused {
        return "Paused. It takes studio jobs again when you resume.".into();
    }
    if total == 0 {
        return "It takes the first one the studio offers.".into();
    }
    if today == 0 {
        return "No jobs yet today. It takes the next one the studio offers.".into();
    }
    if let Some(milestone) = Milestone::passed_today(total, today) {
        return format!("It passed {} today. {THANKS}", format_count(milestone));
    }
    let count = format_count(today);
    if history.days_worked() > 1 && history.best().is_some_and(|(day, _)| day == history.today) {
        return format!("{count} today, its best day yet. {THANKS}");
    }
    let streak = history.streak_days();
    if streak > 1 {
        return format!("{count} today, {streak} days in a row. {THANKS}");
    }
    format!("{count} today. {THANKS}")
}

fn kinds(tally: &TallySnapshot) -> Vec<KindRow> {
    if sum(&tally.total) == 0 {
        return Vec::new();
    }
    let count = |counts: &crate::job_tally::KindCounts, kind| counts.get(&kind).copied();
    TaskKind::ALL
        .into_iter()
        .map(|kind| KindRow {
            kind,
            label: kind_label(kind),
            today: count(&tally.today, kind).unwrap_or(0),
            total: count(&tally.total, kind).unwrap_or(0),
        })
        .filter(|row| row.today + row.total > 0 || ASSET_KINDS.contains(&row.kind))
        .collect()
}

/// `1 day`, `12 days`.
fn count_days(n: u64) -> String {
    format!(
        "{} {}",
        format_count(n),
        if n == 1 { "day" } else { "days" }
    )
}

/// `1 job`, `1,284 jobs`.
pub fn count_jobs(n: u64) -> String {
    format!(
        "{} {}",
        format_count(n),
        if n == 1 { "job" } else { "jobs" }
    )
}

/// `14 Nov`.
fn short_day(day: NaiveDate) -> String {
    day.format("%-d %b").to_string()
}

/// `2h 14m`; `0h` for none.
pub fn worked(ms: u64) -> String {
    match ms {
        0 => "0h".into(),
        ms => format_duration(chrono::Duration::milliseconds(ms as i64)),
    }
}

fn stats(history: &History, today: u64, recent: usize, failed: usize) -> Vec<StatFigure> {
    let today_ms = history.value(history.today, Lens::Time);
    let figure = |stat, value: String, caption: String, hint: String| StatFigure {
        stat,
        value,
        caption,
        hint,
    };
    vec![
        figure(
            Stat::Today,
            format_count(today),
            if today == 1 {
                "job today"
            } else {
                "jobs today"
            }
            .into(),
            format!(
                "Today: {}, {} of work.",
                count_jobs(today),
                worked(today_ms)
            ),
        ),
        figure(
            Stat::Time,
            worked(history.worked_ms()),
            "of work given".into(),
            match history.time_counted_from() {
                Some(day) => format!(
                    "Brighter days gave more time. Time is counted since {}.",
                    short_day(day)
                ),
                None => format!(
                    "Brighter days gave more time. {} so far today.",
                    worked(today_ms)
                ),
            },
        ),
        match history.best() {
            Some((day, jobs)) => figure(
                Stat::Best,
                format_count(jobs),
                format!("best day, {}", short_day(day)),
                format!(
                    "Its best day was {}, with {}.",
                    short_day(day),
                    count_jobs(jobs)
                ),
            ),
            None => figure(
                Stat::Best,
                "None yet".into(),
                "best day".into(),
                "The day with the most jobs shows here.".into(),
            ),
        },
        figure(
            Stat::Streak,
            count_days(history.streak_days()),
            "in a row".into(),
            match history.streak() {
                Some((first, _)) => {
                    format!("At least one job every day since {}.", short_day(first))
                }
                None => "Days in a row with at least one job.".into(),
            },
        ),
        figure(
            Stat::Days,
            count_days(history.days_worked()),
            "worked this past year".into(),
            format!(
                "{} with at least one job, of the last {HISTORY_DAYS}.",
                count_days(history.days_worked())
            ),
        ),
        figure(
            Stat::Finished,
            if recent == 0 {
                "None yet".into()
            } else {
                format!("{} of {recent}", recent - failed)
            },
            "last studio jobs done".into(),
            match (recent, failed) {
                (0, _) => "How many of the latest studio jobs finished.".into(),
                (_, 0) => "Every recent studio job finished.".into(),
                (_, 1) => "One recent studio job failed. Click to see it.".into(),
                (_, n) => format!("{n} recent studio jobs failed. Click to see the newest."),
            },
        ),
    ]
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::job_tally::KindCounts;
    use crate::runtime::{JobOutcome, RecentJob, WorkerObservers};

    pub fn day(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, d).unwrap()
    }

    pub fn counts(pairs: &[(TaskKind, u64)]) -> KindCounts {
        pairs.iter().copied().collect()
    }

    fn images(day: NaiveDate, jobs: u64) -> DayTally {
        DayTally {
            day,
            jobs: counts(&[(TaskKind::Image, jobs)]),
            worked_ms: jobs * 1000,
        }
    }

    /// A tally whose total and today follow from its days.
    pub fn tally(days: Vec<DayTally>, today: NaiveDate) -> TallySnapshot {
        let mut total = KindCounts::new();
        for (kind, jobs) in days.iter().flat_map(|d| &d.jobs) {
            *total.entry(*kind).or_default() += jobs;
        }
        TallySnapshot {
            today: days
                .iter()
                .find(|d| d.day == today)
                .map(|d| d.jobs.clone())
                .unwrap_or_default(),
            total,
            since: days.first().map(|d| d.day),
            days,
        }
    }

    pub fn registered() -> RegistrationView {
        RegistrationView::Registered {
            worker_id: "w-1".into(),
        }
    }

    fn build(tally: &TallySnapshot, today: NaiveDate) -> HomeView {
        HomeView::build(HomeInputs {
            tally,
            jobs: &JobsView::build(&WorkerObservers::default()),
            registration: &registered(),
            paused: false,
            today,
        })
    }

    fn figure(view: &HomeView, stat: Stat) -> &StatFigure {
        view.stats.iter().find(|f| f.stat == stat).unwrap()
    }

    #[test]
    fn a_new_worker_says_it_is_ready_and_its_figures_are_empty() {
        let view = build(&TallySnapshot::default(), day(5, 4));
        assert_eq!(
            view.headline.0,
            "This machine is ready for its first studio job"
        );
        assert_eq!(view.note, "It takes the first one the studio offers.");
        assert_eq!(view.milestone, None);
        assert!(view.kinds.is_empty());
        let values: Vec<_> = view.stats.iter().map(|f| f.value.as_str()).collect();
        assert_eq!(
            values,
            ["0", "0h", "None yet", "0 days", "0 days", "None yet"]
        );
        assert!(view.stats.iter().all(|f| !f.hint.is_empty()));
    }

    #[test]
    fn one_job_is_not_one_jobs() {
        let view = build(&tally(vec![images(day(5, 4), 1)], day(5, 4)), day(5, 4));
        assert_eq!(view.headline.1, " job for the studio");
        assert_eq!(figure(&view, Stat::Today).caption, "job today");
        assert_eq!(figure(&view, Stat::Streak).value, "1 day");
        assert_eq!(
            view.note,
            "1 today. Thank you for lending it to the studio."
        );
    }

    #[test]
    fn the_note_picks_the_best_true_thing_about_today() {
        let today = day(5, 4);
        let note = |days: Vec<DayTally>| build(&tally(days, today), today).note;
        assert!(note(vec![images(day(5, 1), 30)]).starts_with("No jobs yet today."));
        assert!(note(vec![images(day(5, 1), 45), images(today, 6)]).starts_with("It passed 50 "));
        assert!(note(vec![images(day(5, 1), 11), images(today, 12)])
            .starts_with("12 today, its best day yet."));
        assert!(note(vec![images(day(5, 3), 14), images(today, 3)])
            .starts_with("3 today, 2 days in a row."));
        assert!(note(vec![images(day(5, 1), 14), images(today, 3)]).starts_with("3 today. "));
    }

    #[test]
    fn the_note_says_what_stands_between_the_machine_and_the_studio() {
        let snapshot = tally(vec![images(day(5, 4), 3)], day(5, 4));
        let jobs = JobsView::build(&WorkerObservers::default());
        let note = |registration: RegistrationView, paused| {
            let view = HomeView::build(HomeInputs {
                tally: &snapshot,
                jobs: &jobs,
                registration: &registration,
                paused,
                today: day(5, 4),
            });
            (view.registered, view.note)
        };
        let pending = RegistrationView::Pending {
            code: "BCDF-GHJK".into(),
            since: chrono::Utc::now(),
        };
        assert!(note(pending, false).1.contains("BCDF-GHJK"));
        assert!(note(RegistrationView::Initialising, false)
            .1
            .contains("asking"));
        let rejected = RegistrationView::Rejected {
            reason: "no".into(),
        };
        let (is_registered, line) = note(rejected, true);
        assert!(!is_registered && line.contains("turned it down"));
        assert!(note(registered(), true).1.starts_with("Paused."));
    }

    #[test]
    fn milestones_are_round_numbers_in_order() {
        let first: Vec<_> = milestones().take(9).collect();
        assert_eq!(first, [10, 25, 50, 100, 250, 500, 1000, 2500, 5000]);
        let next = Milestone::next(4812, 100.0).unwrap();
        assert_eq!(
            (next.target, next.left, next.days_away),
            (5000, 188, Some(2))
        );
        assert_eq!(next.line(), "188 more to 5,000");
        assert!((next.fraction - 2312.0 / 2500.0).abs() < 1e-6);
        assert_eq!(next.hint(), "At the past week's pace: about 2 days.");
        assert!(Milestone::next(999, 50.0)
            .unwrap()
            .hint()
            .contains("within a day"));
        let idle = Milestone::next(1000, 0.0).unwrap();
        assert_eq!(
            (idle.target, idle.fraction, idle.days_away),
            (2500, 0.0, None)
        );
        assert!(!idle.hint().is_empty());
    }

    #[test]
    fn the_streak_reaches_yesterday_while_today_is_still_empty() {
        let run = [
            images(day(5, 1), 1),
            images(day(5, 3), 1),
            images(day(5, 4), 1),
        ];
        let on = |today| History::new(&run, today);
        assert_eq!(on(day(5, 4)).streak(), Some((day(5, 3), day(5, 4))));
        assert_eq!(on(day(5, 5)).streak_days(), 2);
        assert_eq!(on(day(5, 6)).streak(), None, "a whole day was missed");
    }

    #[test]
    fn brightness_is_the_quarter_a_day_falls_in() {
        let days = [
            images(day(5, 1), 1),
            images(day(5, 2), 2),
            images(day(5, 3), 3),
            images(day(5, 4), 9000),
        ];
        let history = History::new(&days, day(5, 4));
        let levels: Vec<_> = history.levels(Lens::Jobs(None)).into_values().collect();
        assert_eq!(levels, [1, 2, 3, 4]);
        assert!(history.levels(Lens::Jobs(Some(TaskKind::Llm))).is_empty());
        let one = History::new(&days[..1], day(5, 4));
        assert_eq!(one.levels(Lens::Time)[&day(5, 1)], 4, "a lone day shines");
    }

    #[test]
    fn each_stat_lights_its_own_days() {
        let days = [
            images(day(5, 1), 9),
            images(day(5, 3), 1),
            images(day(5, 4), 2),
        ];
        let history = History::new(&days, day(5, 4));
        let lit = |stat: Stat| -> Vec<u32> {
            use chrono::Datelike;
            (1..=4)
                .map(|d| day(5, d))
                .filter(|d| stat.lights(&history, *d) == Some(true))
                .map(|d| d.day())
                .collect()
        };
        assert_eq!(lit(Stat::Today), [4]);
        assert_eq!(lit(Stat::Best), [1]);
        assert_eq!(lit(Stat::Streak), [3, 4]);
        assert_eq!(lit(Stat::Days), [1, 3, 4]);
        assert_eq!(Stat::Finished.lights(&history, day(5, 4)), None);
        assert_eq!(Stat::Time.lens(), Some(Lens::Time));
        assert_eq!(Stat::Today.lens(), None);
    }

    #[test]
    fn time_says_since_when_it_is_counted_when_older_days_have_none() {
        let mut days = vec![images(day(5, 1), 9), images(day(5, 4), 3)];
        let hint = |days: &[DayTally]| {
            figure(
                &build(&tally(days.to_vec(), day(5, 4)), day(5, 4)),
                Stat::Time,
            )
            .hint
            .clone()
        };
        assert!(hint(&days).ends_with("3s so far today."));
        days[0].worked_ms = 0;
        assert!(hint(&days).ends_with("since 4 May."), "{}", hint(&days));
    }

    #[test]
    fn recent_studio_jobs_count_their_failures_and_name_the_newest() {
        let observers = WorkerObservers::default();
        for (n, (id, source, failed)) in [
            ("old-failure", JobSource::Studio, true),
            ("new-failure", JobSource::Studio, true),
            ("done", JobSource::Studio, false),
            ("local-failure", JobSource::Local, true),
        ]
        .into_iter()
        .enumerate()
        {
            let at = chrono::Utc::now() + chrono::Duration::seconds(n as i64);
            observers.recent_jobs.lock().push_front(RecentJob {
                job_id: id.into(),
                kind: TaskKind::Image,
                model: "m".into(),
                prompt: "p".into(),
                outcome: if failed {
                    JobOutcome::Failed { reason: "x".into() }
                } else {
                    JobOutcome::Completed
                },
                started_at: at,
                finished_at: at,
                source,
            });
        }
        let view = HomeView::build(HomeInputs {
            tally: &TallySnapshot::default(),
            jobs: &JobsView::build(&observers),
            registration: &registered(),
            paused: false,
            today: day(5, 4),
        });
        assert_eq!(figure(&view, Stat::Finished).value, "1 of 3");
        assert_eq!(view.newest_failure.as_deref(), Some("new-failure"));
    }

    #[test]
    fn kinds_keep_one_order_and_the_caption_follows_what_is_pointed_at() {
        let today = day(5, 4);
        let snapshot = tally(
            vec![DayTally {
                day: today,
                jobs: counts(&[(TaskKind::Music, 1200), (TaskKind::Image, 3)]),
                worked_ms: 0,
            }],
            today,
        );
        let view = build(&snapshot, today);
        let labels: Vec<_> = view.kinds.iter().map(|k| k.label).collect();
        assert_eq!(
            labels,
            [
                "Images",
                "3D models",
                "SVG drawings",
                "Sound effects",
                "Songs"
            ],
            "every asset has its place; text and the rest wait for a first job"
        );
        assert_eq!(
            view.caption(Some(TaskKind::Sound), None),
            "Sound effects: none yet."
        );
        assert_eq!(
            view.caption(Some(TaskKind::Music), None),
            "Songs: 1,200 in total, 1,200 today."
        );
        assert!(view
            .caption(Some(TaskKind::Music), Some(Stat::Best))
            .starts_with("Its best day was 4 May"));
        assert!(view
            .caption(None, None)
            .starts_with("Each square is a day."));
    }

    #[test]
    fn every_kind_has_its_own_name() {
        let labels: std::collections::HashSet<_> =
            TaskKind::ALL.into_iter().map(kind_label).collect();
        assert_eq!(labels.len(), TaskKind::ALL.len());
    }
}
