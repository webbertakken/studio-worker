//! The eframe `App`: a client of the daemon.  It renders the [`Replica`]
//! the poller keeps fresh inside the window's chrome (rail, pulse header,
//! status bar) and sends the operator's actions through the
//! [`ActionRunner`]; it never runs a job itself.

use std::{
    path::PathBuf,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

use eframe::egui;
use parking_lot::Mutex;

use crate::{
    daemon_api::EditableConfig,
    daemon_link::{Action, LinkState, Replica},
};

use super::{
    actions::ActionRunner,
    chrome,
    error_notice::{self, ErrorNotice},
    first_frame::FirstFrame,
    meters::{self, watch::Watch},
    notifier::{decide, NotificationPrefs, Notifier, NotifyDecision},
    page::Page,
    pages::{
        config::{self as config_page, ConfigDraft, LendingInputs},
        home::{
            self as home_page,
            view::{HomeInputs, HomeView},
            HomeAction, HomeContext, HomeState,
        },
        jobs::{self as jobs_page, JobsContext, JobsState},
        lending::LendingCard,
        logs::{self as logs_page, LogFilter},
        models::{self as models_page, ModelAction, ModelsView},
        worker::{self as worker_page, WorkerAction},
    },
    prefs::{self, UiPrefs},
    pulse::{Pulse, PulseInputs},
    theme::{self, Palette, ThemeChoice},
    tray::{TrayFace, TrayVariant},
    tray_host::TrayHandle,
    tuck::Tuck,
};

/// Tracing target for App-level lifecycle + tray events.  Stable so
/// operators can filter with `RUST_LOG=studio_worker::ui::app=info`.
const TRACE_TARGET: &str = "studio_worker::ui::app";

/// How often the window repaints while running work glows (≈ 20 fps).
pub const GLOW_FRAME: Duration = Duration::from_millis(50);
/// How often it repaints otherwise, so durations tick.
pub const IDLE_FRAME: Duration = Duration::from_millis(500);
/// Widest the text-heavy pages grow, in points: lines stay readable.
pub const READING_WIDTH: f32 = 1080.0;

/// Emit a structured breadcrumb when the tray health indicator flips
/// between idle / busy / disconnected.  Pulled out of
/// [`App::refresh_tray`] so it is unit-testable without
/// constructing a (non-`Send`) `App` + a real OS tray.
fn log_tray_variant_change(from: TrayVariant, to: TrayVariant) {
    tracing::info!(
        target: TRACE_TARGET,
        op = "tray_variant",
        from = ?from,
        to = ?to,
        "tray status indicator changed"
    );
}

/// The tray's colour and words: what the header's pulse says ([`TrayFace::of`]).
pub fn tray_face_for(link: &LinkState, replica: &Replica) -> TrayFace {
    TrayFace::of(&pulse_of(link, replica, jiff::Timestamp::now()))
}

/// The pulse the header shows, from the replica.
pub fn pulse_of(link: &LinkState, replica: &Replica, now: jiff::Timestamp) -> Pulse {
    let registration = replica.registration.lock().clone();
    let session = replica.observers.session_state.lock().clone();
    let active = replica.observers.active_jobs.lock().clone();
    let models = replica.models.lock().clone();
    let vram_total_gb = replica
        .status
        .lock()
        .as_ref()
        .map_or(0.0, |s| s.vram_total_gb);
    Pulse::build(PulseInputs {
        link,
        registered: replica.registered(),
        registration: &registration,
        session: &session,
        busy: replica.busy.load(Ordering::SeqCst),
        paused: replica.paused.load(Ordering::SeqCst),
        active: &active,
        models: &models,
        vram_total_gb,
        now,
    })
}

/// Everything `App` needs to render and act on the world.
pub struct AppDeps {
    pub replica: Replica,
    /// Start with the window out of the way (the config's
    /// `start_minimised`, read before the daemon answers).
    pub start_minimised: bool,
    /// Make the tray UI's login entry match `auto_start` and `memory_max_gb`;
    /// called with the saved config after every successful Config save.
    pub login_entry: LoginEntry,
    pub actions: ActionRunner,
    pub config_path: PathBuf,
    /// How busy this computer is.
    pub meters: Watch,
    /// Whether the person decides about error reports: nothing in the environment did.
    pub person_decides_on_errors: bool,
}

/// Installs (`auto_start`) or removes the tray UI's login entry, under the saved memory ceiling.
pub type LoginEntry = Arc<dyn Fn(&EditableConfig) + Send + Sync>;

/// A config save on its way to the daemon.
type PendingSave = Arc<Mutex<Option<Result<EditableConfig, String>>>>;

pub struct App {
    deps: AppDeps,
    page: Page,
    config_draft: ConfigDraft,
    lending_card: LendingCard,
    pending_save: PendingSave,
    /// The notice about error reports, while nobody answered it.
    error_notice: Arc<Mutex<ErrorNotice>>,
    log_filter: LogFilter,
    home: HomeState,
    jobs: JobsState,
    /// `STUDIO_WORKER_UI_JOB`: a job to select once it shows up.
    initial_job: Option<String>,
    /// Identity (`job_id` + `finished_at`) of the newest recent-job we
    /// have already raised a notification for.  Tracking identity
    /// rather than ring length means a saturated, capped
    /// `recent_jobs` ring (whose length pins at `RECENT_JOBS_CAP`)
    /// can't make new arrivals invisible.
    last_notified: Option<(String, jiff::Timestamp)>,
    notifier: Box<dyn Notifier + Send + Sync>,
    /// The window's own preferences, stored in `ui.toml`.
    prefs: UiPrefs,
    prefs_path: PathBuf,
    /// The theme last handed to egui; `None` until the first frame.
    applied_theme: Option<ThemeChoice>,
    tray_face: TrayFace,
    quit_requested: Arc<std::sync::atomic::AtomicBool>,
    /// Quit is under way: the daemon was told to stop, the window closes.
    quitting: bool,
    tray: Option<TrayHandle>,
    /// One-shot request to put the window out of the way on the first
    /// frame (config `start_minimised`, default true).
    start_minimised_pending: bool,
    /// Keeps the first frame unseen when the window starts out of the way.
    pub(super) first_frame: Option<FirstFrame>,
    /// The window was sent to a tray that was there, as far as was known.
    in_tray: bool,
}

impl App {
    pub fn new(deps: AppDeps) -> Self {
        Self::with_notifier(deps, Self::default_notifier_box())
    }

    /// Used by tests to inject a `CapturingNotifier`.
    pub fn with_notifier(deps: AppDeps, notifier: Box<dyn Notifier + Send + Sync>) -> Self {
        let config_draft = ConfigDraft::from(&deps.replica.cfg.lock());
        let start_minimised_pending = deps.start_minimised;
        let prefs_path = prefs::path_for(&deps.config_path);
        let prefs = prefs::load(&prefs_path);
        Self {
            deps,
            page: Page::initial(),
            config_draft,
            lending_card: LendingCard::default(),
            pending_save: Arc::default(),
            error_notice: Arc::default(),
            log_filter: LogFilter::default(),
            home: HomeState::default(),
            jobs: JobsState::default(),
            initial_job: std::env::var("STUDIO_WORKER_UI_JOB").ok(),
            last_notified: None,
            notifier,
            prefs,
            prefs_path,
            applied_theme: None,
            tray_face: TrayFace::START,
            quit_requested: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            quitting: false,
            tray: None,
            start_minimised_pending,
            first_frame: None,
            in_tray: false,
        }
    }

    /// Whether the first frame will put the window out of the way.
    pub fn start_minimised_pending(&self) -> bool {
        self.start_minimised_pending
    }

    pub fn attach_tray(&mut self, tray: TrayHandle) {
        self.tray = Some(tray);
    }

    pub fn quit_requested_handle(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.quit_requested.clone()
    }

    pub fn notification_prefs(&self) -> NotificationPrefs {
        self.prefs.notifications()
    }

    pub fn set_notification_prefs(&mut self, prefs: NotificationPrefs) {
        self.prefs.notify_on_completion = prefs.on_completion;
        self.prefs.notify_on_failure = prefs.on_failure;
    }

    pub fn prefs(&self) -> UiPrefs {
        self.prefs
    }

    pub fn tray_variant(&self) -> TrayVariant {
        self.tray_face.variant
    }

    /// Exposed for `ui::run` which builds a notifier before App::new.
    pub fn default_notifier_box() -> Box<dyn Notifier + Send + Sync> {
        Box::new(super::notifier::DesktopNotifier)
    }

    /// Process any new entries in the recent-jobs ring and emit
    /// notifications according to current prefs.  Idempotent.
    pub fn drain_notifications(&mut self) {
        // `recent_jobs` is newest-first, so walk from the front collecting
        // every entry newer than the last one we notified on (identified
        // by `job_id` + `finished_at`).
        let new_entries: Vec<_> = {
            let ring = self.deps.replica.observers.recent_jobs.lock();
            let mut collected = Vec::new();
            for entry in ring.iter() {
                if self
                    .last_notified
                    .as_ref()
                    .is_some_and(|(id, ts)| entry.job_id == *id && entry.finished_at == *ts)
                {
                    break;
                }
                collected.push(entry.clone());
            }
            collected
        };
        if let Some(newest) = new_entries.first() {
            self.last_notified = Some((newest.job_id.clone(), newest.finished_at));
        }
        // Notify oldest-first so the OS order matches completion order.
        let prefs = self.notification_prefs();
        for entry in new_entries.into_iter().rev() {
            if let NotifyDecision::Show { title, body } = decide(prefs, &entry) {
                self.notifier.show(&title, &body);
            }
        }
    }

    /// Recompute the tray's face from live state.  Pushes the new icon,
    /// tooltip, code and Pause/Resume to the OS tray when any of them changes.
    pub fn refresh_tray(&mut self) -> TrayVariant {
        let link = self.deps.replica.link.lock().clone();
        let face = tray_face_for(&link, &self.deps.replica);
        if face.variant != self.tray_face.variant {
            log_tray_variant_change(self.tray_face.variant, face.variant);
        }
        if face != self.tray_face {
            if let Some(tray) = self.tray.as_mut() {
                tray.set_face(face.clone());
            }
            self.tray_face = face;
        }
        self.tray_face.variant
    }

    /// Hand the theme to egui when it changed.
    fn apply_theme(&mut self, ctx: &egui::Context) {
        if self.applied_theme != Some(self.prefs.theme) {
            theme::apply(ctx, self.prefs.theme);
            self.applied_theme = Some(self.prefs.theme);
        }
    }

    /// Shared by the real `ui` entry point and the headless tests.
    pub fn render(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.apply_theme(&ctx);
        if let Some(page) = chrome::page_shortcut(&ctx) {
            self.page = page;
        }
        let link = self.deps.replica.link.lock().clone();
        let pulse = pulse_of(&link, &self.deps.replica, jiff::Timestamp::now());
        let glow = theme::breath(ui.input(|i| i.time), self.prefs.reduce_motion);
        let p = *Palette::of_ui(ui);
        let chrome_frame = egui::Frame::new().fill(p.chrome);

        egui::Panel::left("rail")
            .exact_size(chrome::RAIL_WIDTH)
            .resizable(false)
            .frame(chrome_frame)
            .show(ui, |ui| {
                if let Some(page) = chrome::rail(ui, self.page, crate::AGENT_VERSION) {
                    self.page = page;
                }
            });
        egui::Panel::top("pulse")
            .exact_size(chrome::HEADER_HEIGHT)
            .resizable(false)
            .frame(chrome_frame.inner_margin(egui::Margin::symmetric(20, 8)))
            .show(ui, |ui| {
                if let Some(paused) = chrome::header(ui, &pulse, glow) {
                    self.deps.actions.run(Action::SetPaused(paused));
                }
            });
        egui::Panel::bottom("status")
            .exact_size(chrome::STATUS_BAR_HEIGHT)
            .resizable(false)
            .frame(chrome_frame.inner_margin(egui::Margin::symmetric(16, 0)))
            .show(ui, |ui| {
                let feedback = self.deps.actions.feedback.lock().clone();
                let readings = self.deps.meters.look();
                let meters = meters::meters(readings.as_ref());
                chrome::status_bar(ui, &link.summary(), feedback.as_ref(), &meters);
            });
        self.show_error_notice(ui, &p);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.page)
                    .inner_margin(egui::Margin::same(20)),
            )
            .show(ui, |ui| self.render_page(ui, &link, &pulse, glow));

        // The poller updates the replica asynchronously; keep repainting so
        // durations tick, and more often while running work glows.
        let frame = if pulse.activity.glows() && !self.prefs.reduce_motion {
            GLOW_FRAME
        } else {
            IDLE_FRAME
        };
        ctx.request_repaint_after(frame);
    }

    /// Whether nobody answered the notice about error reports yet, as far as the daemon knows.
    fn is_error_notice_due(&self) -> bool {
        let replica = &self.deps.replica;
        let has_config = replica.link.lock().is_connected() && replica.status.lock().is_some();
        let answer = replica.cfg.lock().report_errors;
        error_notice::is_due(has_config, answer, self.deps.person_decides_on_errors)
    }

    /// Say once by a desktop notification that errors are told: the window may be out of sight.
    fn notify_of_error_reports(&mut self) {
        if self.prefs.told_of_error_reports || !self.is_error_notice_due() {
            return;
        }
        self.notifier
            .show(error_notice::TITLE, &error_notice::notification());
        self.prefs.told_of_error_reports = true;
        // A failed save is logged; it is said again at the next start.
        let _ = prefs::save(&self.prefs_path, &self.prefs);
    }

    /// Say that errors are told to the makers, above whatever page is open.
    fn show_error_notice(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if !self.is_error_notice_due() {
            return;
        }
        let state = self.error_notice.lock().clone();
        let frame = egui::Frame::new().fill(p.page).inner_margin(egui::Margin {
            left: 20,
            right: 20,
            top: 20,
            bottom: 0,
        });
        let pressed = egui::Panel::top("error notice")
            .resizable(false)
            .show_separator_line(false)
            .frame(frame)
            .show(ui, |ui| {
                // As wide as the pages below, which leave room for a scroll bar.
                let width = (ui.available_width() - SCROLL_BAR_ROOM).min(READING_WIDTH);
                ui.scope(|ui| {
                    ui.set_max_width(width);
                    error_notice::render(ui, &state)
                })
                .inner
            })
            .inner;
        if let Some(yes) = pressed {
            self.answer_about_errors(yes);
        }
    }

    /// Hand the person's answer to the daemon, which keeps it.  What they are editing on the Config
    /// page stays as it is.
    fn answer_about_errors(&mut self, yes: bool) {
        *self.error_notice.lock() = ErrorNotice::Saving;
        let (notice, cfg) = (self.error_notice.clone(), self.deps.replica.cfg.clone());
        let path = self.deps.config_path.clone();
        let mut edit = EditableConfig::from_config(&cfg.lock());
        edit.report_errors = Some(yes);
        std::thread::spawn(move || {
            *notice.lock() = match crate::daemon_link::save_config(&path, &edit) {
                Ok(saved) => {
                    saved.apply_to(&mut cfg.lock());
                    crate::error_reports::turn(saved.report_errors);
                    ErrorNotice::Open
                }
                Err(why) => ErrorNotice::NotSaved(why),
            };
        });
    }

    fn render_page(&mut self, ui: &mut egui::Ui, link: &LinkState, pulse: &Pulse, glow: f32) {
        if !link.is_connected() {
            let detail = match link {
                LinkState::Starting { error } | LinkState::Unreachable { error, .. } => {
                    error.as_str()
                }
                _ => "",
            };
            let log = crate::daemon_link::daemon_log_path(&self.deps.config_path);
            let offline = worker_page::Offline {
                summary: link.summary(),
                detail: detail.to_string(),
                daemon_log: log,
            };
            if self.page == Page::Worker {
                reading_column(ui, "worker", |ui| {
                    self.render_worker(ui, pulse, glow, Some(&offline))
                });
            } else {
                reading_column(ui, "unreachable", |ui| {
                    worker_page::unreachable_card(ui, &offline)
                });
            }
            return;
        }
        match self.page {
            Page::Home => reading_column(ui, "home", |ui| self.render_home(ui, glow)),
            Page::Jobs => self.render_jobs(ui),
            Page::Models => reading_column(ui, "models", |ui| self.render_models(ui)),
            Page::Worker => {
                reading_column(ui, "worker", |ui| self.render_worker(ui, pulse, glow, None))
            }
            Page::Logs => logs_page::render(
                ui,
                &self.deps.replica.observers.recent_logs,
                &mut self.log_filter,
            ),
            Page::Config => self.render_config(ui),
        }
    }

    /// Housekeeping for every frame, the window shown or not: eframe skips `App::ui` while the
    /// window is hidden or minimised, so a close request or a tray Quit is handled here.
    /// `visible` is what winit says of the window: `None` where it cannot be hidden.
    fn housekeeping(&mut self, ctx: &egui::Context, visible: Option<bool>) {
        let tray_shows = self.tray.as_ref().is_some_and(TrayHandle::shows);
        if self.start_minimised_pending {
            self.start_minimised_pending = false;
            self.tuck_away(
                ctx,
                tray_shows,
                visible,
                "the start (config start_minimised)",
            );
        } else {
            if let Some(first_frame) = self.first_frame.take_if(|f| f.is_over(visible)) {
                first_frame.over();
            }
            if self.in_tray && !tray_shows {
                // It turned out that this desktop shows no tray icon.
                self.in_tray = false;
                if visible == Some(false) {
                    self.tuck_away(ctx, tray_shows, visible, "no tray icon to open it with");
                }
            }
        }

        self.drain_notifications();
        self.notify_of_error_reports();
        self.refresh_tray();
        self.take_save_result();

        // Intercept the OS close request and put the window out of the way.
        // The daemon keeps running either way; Quit comes from the tray.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.tuck_away(
                ctx,
                tray_shows,
                visible,
                "window closed; the daemon keeps running",
            );
        }

        // Tray Quit: stop the daemon, then close the UI.
        if self.quit_requested.load(Ordering::SeqCst) && !self.quitting {
            self.quitting = true;
            tracing::info!(
                target: TRACE_TARGET,
                op = "quit",
                "quit requested; stopping the daemon and closing the tray UI"
            );
            // The daemon relaunches a vanished tray unless the user quit it.
            let marker = crate::tray_watchdog::quit_marker_path(&self.deps.config_path);
            if let Err(e) = std::fs::write(&marker, b"") {
                tracing::warn!(
                    target: TRACE_TARGET,
                    op = "quit",
                    marker = %marker.display(),
                    error = %e,
                    "could not leave the quit marker; a daemon still running may relaunch the tray UI"
                );
            }
            self.deps.actions.run_and_wait(Action::Shutdown);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn tuck_away(
        &mut self,
        ctx: &egui::Context,
        tray_shows: bool,
        visible: Option<bool>,
        reason: &str,
    ) {
        let tuck = Tuck::choose(tray_shows, visible);
        tracing::info!(
            target: TRACE_TARGET,
            op = "tuck_away",
            to = tuck.label(),
            reason,
            "the window makes way"
        );
        tuck.send(ctx);
        self.in_tray = tuck == Tuck::Tray;
    }

    /// The page the window shows.
    pub fn current_page(&self) -> Page {
        self.page
    }

    pub fn set_page(&mut self, page: Page) {
        self.page = page;
    }

    pub fn deps(&self) -> &AppDeps {
        &self.deps
    }

    fn render_home(&mut self, ui: &mut egui::Ui, glow: f32) {
        let replica = &self.deps.replica;
        let jobs = jobs_page::JobsView::build(&replica.observers);
        let tally = replica
            .status
            .lock()
            .as_ref()
            .map(|s| s.tally.clone())
            .unwrap_or_default();
        let registration = worker_page::RegistrationView::build(
            &replica.cfg.lock(),
            replica.registered(),
            &replica.registration.lock(),
        );
        let view = HomeView::build(HomeInputs {
            tally: &tally,
            jobs: &jobs,
            registration: &registration,
            paused: replica.paused.load(Ordering::SeqCst),
            today: jiff::ZonedDateTime::now().date(),
        });
        let action = home_page::render(
            ui,
            &view,
            HomeContext {
                jobs: &jobs,
                thumbnails: &replica.observers.thumbnails,
                textures: &mut self.jobs.textures,
                state: &mut self.home,
                glow,
                reduce_motion: self.prefs.reduce_motion,
            },
        );
        match action {
            Some(HomeAction::OpenJob(id)) => self.open_job(&id),
            Some(HomeAction::Open(page)) => self.page = page,
            None => {}
        }
    }

    /// Show the Jobs page with `job_id` selected and in view.
    fn open_job(&mut self, job_id: &str) {
        let replica = &self.deps.replica;
        *replica.selected_log.lock() = None;
        *replica.selected_job.lock() = Some(job_id.to_string());
        self.jobs.reveal(job_id);
        self.page = Page::Jobs;
    }

    fn render_jobs(&mut self, ui: &mut egui::Ui) {
        let replica = &self.deps.replica;
        let view = jobs_page::JobsView::build(&replica.observers);
        if let Some(spec) = &self.initial_job {
            if let Some(id) = jobs_page::resolve_initial_selection(spec, &view) {
                *replica.selected_job.lock() = Some(id);
                self.initial_job = None;
            }
        }
        let selected = replica.selected_job.lock().clone();
        let log = replica.selected_log.lock().clone();
        let changed = jobs_page::render(
            ui,
            &view,
            JobsContext {
                thumbnails: &replica.observers.thumbnails,
                state: &mut self.jobs,
                selected: selected.as_deref(),
                log: log.as_ref(),
                paused: replica.paused.load(Ordering::SeqCst),
                reduce_motion: self.prefs.reduce_motion,
            },
        );
        if let Some(selection) = changed {
            *replica.selected_log.lock() = None;
            *replica.selected_job.lock() = selection;
        }
    }

    fn render_models(&mut self, ui: &mut egui::Ui) {
        let vram_total_gb = self
            .deps
            .replica
            .status
            .lock()
            .as_ref()
            .map_or(0.0, |s| s.vram_total_gb);
        let view = ModelsView::build(&self.deps.replica.models.lock(), vram_total_gb);
        match models_page::render(ui, &view) {
            Some(ModelAction::Load(id)) => self.deps.actions.run(Action::Load(id)),
            Some(ModelAction::Unload(id)) => self.deps.actions.run(Action::Unload(id)),
            None => {}
        }
    }

    fn render_worker(
        &mut self,
        ui: &mut egui::Ui,
        pulse: &Pulse,
        glow: f32,
        offline: Option<&worker_page::Offline>,
    ) {
        let replica = &self.deps.replica;
        let status = replica.status.lock().clone();
        let facts = offline.is_none().then(|| {
            let cfg = replica.cfg.lock();
            let registration = replica.registration.lock().clone();
            let session = replica.observers.session_state.lock().clone();
            let hb = replica.observers.last_heartbeat.lock().clone();
            let gpu = replica.observers.gpu_runtime.lock().clone();
            worker_page::WorkerFacts::build(worker_page::FactsInputs {
                cfg: &cfg,
                registered: replica.registered(),
                registration: &registration,
                session: &session,
                heartbeat: hb.as_ref(),
                gpu: gpu.as_ref(),
                vram_total_gb: status.as_ref().map_or(0.0, |s| s.vram_total_gb),
                held_gb: pulse.gpu.map_or(0.0, |g| g.held_gb),
                local_api_url: replica.observers.local_api_url.lock().clone(),
            })
        });
        let about = worker_page::AboutView::build(&self.deps.config_path, status.as_ref());
        let action = worker_page::render(
            ui,
            worker_page::WorkerContext {
                activity: &pulse.activity,
                paused: pulse.paused,
                facts: facts.as_ref(),
                offline,
                about: &about,
                glow,
            },
        );
        match action {
            Some(WorkerAction::SetPaused(paused)) => {
                self.deps.actions.run(Action::SetPaused(paused))
            }
            Some(WorkerAction::ResetRegistration) => {
                self.deps.actions.run(Action::ResetRegistration)
            }
            Some(WorkerAction::Update(request)) => self.deps.actions.run(Action::Update(request)),
            None => {}
        }
    }

    fn render_config(&mut self, ui: &mut egui::Ui) {
        let live = self.deps.replica.cfg.lock().clone();
        self.config_draft.follow(&live);
        let lending = self
            .deps
            .replica
            .status
            .lock()
            .as_ref()
            .and_then(|s| s.lending.clone());
        let outcome = config_page::render(
            ui,
            &mut self.config_draft,
            &self.deps.config_path,
            &mut self.prefs,
            lending.as_ref().map(|status| LendingInputs {
                status,
                card: &mut self.lending_card,
            }),
        );
        if let Some(action) = outcome.lending {
            self.deps.actions.run(action);
        }
        if outcome.prefs_changed {
            // A failed save is logged; the preference still applies now.
            let _ = prefs::save(&self.prefs_path, &self.prefs);
        }
        if let Some(edit) = outcome.save {
            let slot = self.pending_save.clone();
            let path = self.deps.config_path.clone();
            let edit = EditableConfig::from_config(&edit);
            std::thread::spawn(move || {
                *slot.lock() = Some(crate::daemon_link::save_config(&path, &edit));
            });
        }
    }

    /// Apply the daemon's answer to a Save, once it arrived.
    fn take_save_result(&mut self) {
        let Some(result) = self.pending_save.lock().take() else {
            return;
        };
        match result {
            Ok(saved) => {
                (self.deps.login_entry)(&saved);
                crate::error_reports::turn(saved.report_errors);
                let mut cfg = self.deps.replica.cfg.lock();
                saved.apply_to(&mut cfg);
                self.config_draft.saved(&cfg);
            }
            Err(err) => self.config_draft.save_failed(err),
        }
    }
}

/// What a scrolling page keeps free at its right, in points.
const SCROLL_BAR_ROOM: f32 = 28.0;

/// A vertically scrolling column no wider than [`READING_WIDTH`].
fn reading_column(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_max_width(ui.available_width().min(READING_WIDTH));
            add(ui);
        });
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let visible = frame.winit_window().and_then(|window| window.is_visible());
        self.housekeeping(ctx, visible);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::super::meters::machine::Readings;
    #[cfg(target_os = "linux")]
    use super::super::tray_host::TRAY_PATIENCE;
    use super::*;
    use crate::{config::Config, daemon_link::Replica};
    #[cfg(target_os = "linux")]
    use std::time::Instant;

    fn mock_deps() -> AppDeps {
        let replica = Replica::default();
        let config_path = PathBuf::from("/tmp/studio-worker-test/config.toml");
        AppDeps {
            actions: ActionRunner::new(config_path.clone(), replica.clone()),
            replica,
            start_minimised: true,
            login_entry: Arc::new(|_: &EditableConfig| {}),
            person_decides_on_errors: true,
            config_path,
            meters: Watch::that_says(Readings::default()),
        }
    }

    fn connected(deps: &AppDeps) {
        *deps.replica.link.lock() = LinkState::Connected {
            url: "http://127.0.0.1:4787".into(),
            version: crate::AGENT_VERSION.into(),
        };
    }

    /// Run one hidden-window frame: eframe calls only `App::logic` while the window is
    /// invisible or minimised. The root viewport's commands come back.
    /// What the app asks of its window in a frame that paints nothing, as eframe runs one.
    fn window_commands(
        app: &mut App,
        visible: Option<bool>,
        close_requested: bool,
    ) -> Vec<egui::ViewportCommand> {
        let mut raw = egui::RawInput::default();
        if close_requested {
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
        }
        egui::Context::default()
            .run_logic(&raw, |ctx| app.housekeeping(ctx, visible))
            .viewport_commands
            .remove(&egui::ViewportId::ROOT)
            .unwrap_or_default()
    }

    #[test]
    fn a_tray_quit_while_hidden_leaves_the_quit_marker_and_closes() {
        let dir = tempfile::tempdir().unwrap();
        let mut deps = mock_deps();
        deps.config_path = dir.path().join("config.toml");
        deps.actions = ActionRunner::new(deps.config_path.clone(), deps.replica.clone());
        let mut app = App::new(deps);
        app.quit_requested_handle().store(true, Ordering::SeqCst);

        let commands = window_commands(&mut app, Some(false), false);

        assert!(
            commands.contains(&egui::ViewportCommand::Close),
            "{commands:?}"
        );
        assert!(dir.path().join("ui.quit").exists());
    }

    #[test]
    fn every_page_shows_how_busy_the_computer_is() {
        let deps = AppDeps {
            meters: Watch::that_says(Readings {
                cpu: Some(0.42),
                ..Readings::default()
            }),
            ..mock_deps()
        };
        connected(&deps);
        let mut app = App::new(deps);
        for page in Page::ALL {
            app.set_page(page);
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.render(ui));
            out.textures_delta.clear();
            let tree = format!("{:?}", out.platform_output.accesskit_update);
            assert!(tree.contains("CPU 42%"), "{page:?}: {tree}");
        }
    }

    #[test]
    fn start_minimised_pending_follows_the_config() {
        let app = App::new(mock_deps());
        assert!(app.start_minimised_pending());

        let deps = AppDeps {
            start_minimised: false,
            ..mock_deps()
        };
        let app = App::new(deps);
        assert!(!app.start_minimised_pending());
    }

    const TO_THE_TASKBAR: [egui::ViewportCommand; 2] = [
        egui::ViewportCommand::Visible(true),
        egui::ViewportCommand::Minimized(true),
    ];

    #[test]
    fn without_a_tray_icon_the_window_starts_in_the_taskbar() {
        let mut app = App::new(mock_deps());
        assert_eq!(window_commands(&mut app, Some(true), false), TO_THE_TASKBAR);
        assert_eq!(window_commands(&mut app, Some(true), false), []);
    }

    #[test]
    fn a_window_that_should_open_at_the_start_is_left_alone() {
        let mut app = App::new(AppDeps {
            start_minimised: false,
            ..mock_deps()
        });
        assert_eq!(window_commands(&mut app, Some(true), false), []);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_window_starts_in_the_tray_and_moves_on_when_there_turns_out_to_be_none() {
        let (tray, gone_since) = TrayHandle::for_tests();
        let mut app = App::new(mock_deps());
        app.attach_tray(tray);
        assert_eq!(
            window_commands(&mut app, Some(true), false),
            [egui::ViewportCommand::Visible(false)]
        );
        assert_eq!(window_commands(&mut app, Some(false), false), []);
        *gone_since.lock() = Some(Instant::now());
        assert_eq!(
            window_commands(&mut app, Some(false), false),
            [],
            "the desktop may still be starting"
        );
        *gone_since.lock() = Instant::now().checked_sub(TRAY_PATIENCE);
        assert_eq!(
            window_commands(&mut app, Some(false), false),
            TO_THE_TASKBAR
        );
        assert_eq!(window_commands(&mut app, Some(true), false), []);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_window_that_was_opened_meanwhile_stays_open_without_a_tray() {
        let (tray, gone_since) = TrayHandle::for_tests();
        let mut app = App::new(mock_deps());
        app.attach_tray(tray);
        window_commands(&mut app, Some(true), false);
        *gone_since.lock() = Instant::now().checked_sub(TRAY_PATIENCE);
        assert_eq!(window_commands(&mut app, Some(true), false), []);
    }

    #[test]
    fn closing_the_window_keeps_it_within_reach() {
        let mut app = App::new(AppDeps {
            start_minimised: false,
            ..mock_deps()
        });
        let [show, minimise] = TO_THE_TASKBAR;
        for visible in [Some(true), Some(false)] {
            assert_eq!(
                window_commands(&mut app, visible, true),
                [
                    egui::ViewportCommand::CancelClose,
                    show.clone(),
                    minimise.clone()
                ]
            );
        }
    }

    #[test]
    fn log_tray_variant_change_emits_structured_transition() {
        use crate::test_support::capture;
        let logs = capture(|| {
            super::log_tray_variant_change(TrayVariant::Disconnected, TrayVariant::Busy);
        });
        assert!(logs.contains("studio_worker::ui::app"), "{logs}");
        assert!(logs.contains("op=\"tray_variant\""), "{logs}");
        assert!(logs.contains("from=Disconnected"), "{logs}");
        assert!(logs.contains("to=Busy"), "{logs}");
    }

    #[test]
    fn the_tray_is_disconnected_whenever_the_link_is_down() {
        let replica = Replica::default();
        replica.busy.store(true, Ordering::SeqCst);
        assert_eq!(
            tray_face_for(&LinkState::Connecting, &replica).variant,
            TrayVariant::Disconnected
        );
        let link = LinkState::Connected {
            url: "u".into(),
            version: "v".into(),
        };
        assert_eq!(tray_face_for(&link, &replica).variant, TrayVariant::Busy);
    }

    #[test]
    fn a_running_lane_job_makes_the_tray_busy() {
        let replica = Replica::default();
        replica
            .observers
            .active_jobs
            .lock()
            .push(crate::runtime::CurrentJob {
                job_id: "l".into(),
                kind: crate::types::TaskKind::Llm,
                model: "m".into(),
                prompt: String::new(),
                started_at: jiff::Timestamp::now(),
                source: crate::runtime::JobSource::Lane,
            });
        let link = LinkState::Connected {
            url: "u".into(),
            version: "v".into(),
        };
        assert_eq!(tray_face_for(&link, &replica).variant, TrayVariant::Busy);
    }

    #[test]
    fn the_window_opens_on_home() {
        let app = App::new(mock_deps());
        assert_eq!(app.current_page(), Page::Home);
    }

    #[test]
    fn a_reading_column_never_outgrows_its_window() {
        for (window, column) in [(828.0, 828.0), (1600.0, READING_WIDTH)] {
            let ctx = egui::Context::default();
            let mut width = 0.0;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(window, 600.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let room = ui.available_width();
                reading_column(ui, "t", |ui| width = ui.available_width());
                assert!(width <= room, "{width} in {room}");
            });
            out.textures_delta.clear();
            assert!(width <= column, "{width}");
        }
    }

    #[test]
    fn opening_a_job_selects_it_on_the_jobs_page() {
        let deps = mock_deps();
        connected(&deps);
        seed(&deps.replica);
        let mut app = App::new(deps);
        app.open_job("run");
        assert_eq!(app.current_page(), Page::Jobs);
        assert_eq!(app.deps.replica.selected_job.lock().as_deref(), Some("run"));
        egui::__run_test_ui(|ui| app.render(ui));
    }

    #[test]
    fn every_page_renders_connected_and_not_in_both_themes() {
        for page in Page::ALL {
            for link_up in [false, true] {
                for theme in [ThemeChoice::Dark, ThemeChoice::Light] {
                    let deps = mock_deps();
                    if link_up {
                        connected(&deps);
                        seed(&deps.replica);
                    }
                    let mut app = App::new(deps);
                    app.prefs.theme = theme;
                    app.set_page(page);
                    egui::__run_test_ui(|ui| app.render(ui));
                    assert_eq!(app.applied_theme, Some(theme));
                }
            }
        }
    }

    /// A replica with a running job, a finished one and a loaded model.
    fn seed(replica: &Replica) {
        let now = jiff::Timestamp::now();
        replica
            .observers
            .active_jobs
            .lock()
            .push(crate::runtime::CurrentJob {
                job_id: "run".into(),
                kind: crate::types::TaskKind::Image,
                model: "sd".into(),
                prompt: "a fox".into(),
                started_at: now,
                source: crate::runtime::JobSource::Studio,
            });
        crate::runtime::record_recent_job(&replica.observers, completed_recent_job("done"));
        *replica.selected_job.lock() = Some("done".into());
    }

    #[test]
    fn the_pulse_reads_the_replica() {
        let deps = mock_deps();
        connected(&deps);
        seed(&deps.replica);
        let link = deps.replica.link.lock().clone();
        let pulse = pulse_of(&link, &deps.replica, jiff::Timestamp::now());
        assert!(pulse.activity.glows());
        assert!(pulse.can_pause);
    }

    #[test]
    fn window_preferences_load_from_and_save_next_to_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        prefs::save(
            &prefs::path_for(&config_path),
            &UiPrefs {
                theme: ThemeChoice::Light,
                reduce_motion: true,
                ..UiPrefs::default()
            },
        )
        .unwrap();
        let deps = AppDeps {
            config_path: config_path.clone(),
            ..mock_deps()
        };
        let mut app = App::new(deps);
        assert_eq!(app.prefs().theme, ThemeChoice::Light);
        assert!(app.prefs().reduce_motion);
        app.set_notification_prefs(NotificationPrefs {
            on_completion: true,
            on_failure: false,
        });
        assert!(app.notification_prefs().on_completion);
    }

    /// Every text of one frame.
    fn texts(app: &mut App) -> String {
        fn read(shape: &egui::Shape, into: &mut String) {
            match shape {
                egui::Shape::Text(text) => {
                    into.push_str(text.galley.text());
                    into.push('\n');
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| read(shape, into)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 820.0));
        let input = || egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        // egui measures in the first frame and draws in the second.
        let mut first = ctx.run_ui(input(), |ui| app.render(ui));
        first.textures_delta.clear();
        let mut frame = ctx.run_ui(input(), |ui| app.render(ui));
        frame.textures_delta.clear();
        let mut said = String::new();
        for clipped in &frame.shapes {
            read(&clipped.shape, &mut said);
        }
        said
    }

    /// The window once the daemon said how it is.
    fn informed(app: &App) {
        let daemon = crate::test_support::DaemonHarness::start();
        app.deps
            .replica
            .apply_status(daemon.client().status().unwrap());
        connected(&app.deps);
    }

    #[test]
    fn every_page_says_that_errors_are_told_until_somebody_answered() {
        let deps = mock_deps();
        let mut app = App::new(deps);
        assert!(
            !texts(&mut app).contains(error_notice::TITLE),
            "no daemon to keep the answer"
        );
        connected(&app.deps);
        assert!(
            !texts(&mut app).contains(error_notice::TITLE),
            "it said nothing yet"
        );
        informed(&app);
        for page in Page::ALL {
            app.page = page;
            assert!(texts(&mut app).contains(error_notice::TITLE), "{page:?}");
        }
        app.deps.person_decides_on_errors = false;
        assert!(
            !texts(&mut app).contains(error_notice::TITLE),
            "the environment answered"
        );
        app.deps.person_decides_on_errors = true;
        app.deps.replica.cfg.lock().report_errors = Some(false);
        assert!(
            !texts(&mut app).contains(error_notice::TITLE),
            "a no is an answer"
        );
    }

    fn answered(app: &mut App, yes: bool) {
        app.answer_about_errors(yes);
        let since = std::time::Instant::now();
        while *app.error_notice.lock() == ErrorNotice::Saving {
            assert!(since.elapsed() < Duration::from_secs(30), "no answer");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_daemon_keeps_the_answer_and_an_edit_under_way_stays() {
        for yes in [true, false] {
            let daemon = crate::test_support::DaemonHarness::start();
            let mut app = App::new(AppDeps {
                config_path: daemon.config_path.clone(),
                ..mock_deps()
            });
            app.config_draft.current.vram_threshold_gb = 3.0;
            answered(&mut app, yes);
            assert_eq!(daemon.control.cfg.lock().report_errors, Some(yes));
            let kept = crate::config::peek(&daemon.config_path);
            assert_eq!(kept.report_errors, Some(yes));
            assert_eq!(app.deps.replica.cfg.lock().report_errors, Some(yes));
            assert_eq!(app.config_draft.current.vram_threshold_gb, 3.0);
        }
    }

    #[test]
    fn the_notice_stays_when_the_answer_was_not_kept() {
        let mut app = App::new(mock_deps());
        informed(&app);
        answered(&mut app, true);
        assert!(matches!(*app.error_notice.lock(), ErrorNotice::NotSaved(_)));
        let said = texts(&mut app);
        assert!(
            said.contains(error_notice::TITLE) && said.contains("Not saved: "),
            "{said}"
        );
    }

    #[test]
    fn a_save_answer_becomes_the_draft_baseline() {
        let deps = mock_deps();
        let mut app = App::new(deps);
        app.config_draft.current.vram_threshold_gb = 2.0;
        app.config_draft.pending = true;
        let mut saved = EditableConfig::from_config(&Config::default());
        saved.vram_threshold_gb = 2.0;
        *app.pending_save.lock() = Some(Ok(saved));
        app.take_save_result();
        assert!(!app.config_draft.dirty());
        assert_eq!(app.deps.replica.cfg.lock().vram_threshold_gb, 2.0);

        app.config_draft.current.vram_threshold_gb = 3.0;
        *app.pending_save.lock() = Some(Err("invalid config".into()));
        app.take_save_result();
        assert_eq!(
            app.config_draft.last_save_error.as_deref(),
            Some("invalid config")
        );
    }

    #[test]
    fn a_saved_config_syncs_the_login_entry_and_a_refused_one_does_not() {
        let calls: Arc<Mutex<Vec<(bool, u32)>>> = Arc::default();
        let seen = calls.clone();
        let deps = AppDeps {
            login_entry: Arc::new(move |saved: &EditableConfig| {
                seen.lock().push((saved.auto_start, saved.memory_max_gb))
            }),
            ..mock_deps()
        };
        let mut app = App::new(deps);
        let mut saved = EditableConfig::from_config(&Config::default());
        saved.auto_start = false;
        *app.pending_save.lock() = Some(Ok(saved.clone()));
        app.take_save_result();
        saved.auto_start = true;
        saved.memory_max_gb = 24;
        *app.pending_save.lock() = Some(Ok(saved));
        app.take_save_result();
        *app.pending_save.lock() = Some(Err("invalid config".into()));
        app.take_save_result();
        assert_eq!(*calls.lock(), [(false, 32), (true, 24)]);
        assert!(app.deps.replica.cfg.lock().auto_start);
    }

    fn completed_recent_job(id: &str) -> crate::runtime::RecentJob {
        let now = jiff::Timestamp::now();
        crate::runtime::RecentJob {
            job_id: id.into(),
            kind: crate::types::TaskKind::Image,
            model: "synthetic".into(),
            prompt: "p".into(),
            outcome: crate::runtime::JobOutcome::Completed,
            started_at: now,
            finished_at: now,
            source: crate::runtime::JobSource::Studio,
        }
    }

    /// Shared handle into a `CapturingNotifier`'s recorded
    /// (title, body) pairs.
    type Captured = Arc<Mutex<Vec<(String, String)>>>;

    fn app_with_capturing_notifier(deps: AppDeps) -> (App, Captured) {
        let captured: Captured = Arc::new(Mutex::new(Vec::new()));
        let notifier = Box::new(crate::ui::notifier::CapturingNotifier {
            captured: captured.clone(),
        });
        let mut app = App::with_notifier(deps, notifier);
        app.set_notification_prefs(NotificationPrefs {
            on_completion: true,
            on_failure: true,
        });
        (app, captured)
    }

    #[test]
    fn a_desktop_notification_says_once_that_errors_are_told() {
        let dir = tempfile::tempdir().unwrap();
        let start = || {
            app_with_capturing_notifier(AppDeps {
                config_path: dir.path().join("config.toml"),
                ..mock_deps()
            })
        };
        let (mut app, captured) = start();
        app.notify_of_error_reports();
        assert!(captured.lock().is_empty(), "the daemon said nothing yet");
        informed(&app);
        app.notify_of_error_reports();
        app.notify_of_error_reports();
        assert_eq!(
            *captured.lock(),
            [(
                error_notice::TITLE.to_string(),
                error_notice::notification()
            )]
        );

        let (mut again, captured) = start();
        informed(&again);
        again.notify_of_error_reports();
        assert!(captured.lock().is_empty(), "it was said before");
    }

    #[test]
    fn whoever_answered_gets_no_desktop_notification() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, captured) = app_with_capturing_notifier(AppDeps {
            config_path: dir.path().join("config.toml"),
            ..mock_deps()
        });
        informed(&app);
        app.deps.replica.cfg.lock().report_errors = Some(false);
        app.notify_of_error_reports();
        assert!(captured.lock().is_empty());
    }

    #[test]
    fn drain_notifications_fires_for_each_new_completed_job() {
        let deps = mock_deps();
        let observers = deps.replica.observers.clone();
        let (mut app, captured) = app_with_capturing_notifier(deps);
        crate::runtime::record_recent_job(&observers, completed_recent_job("a"));
        crate::runtime::record_recent_job(&observers, completed_recent_job("b"));
        app.drain_notifications();
        assert_eq!(captured.lock().len(), 2);
    }

    #[test]
    fn drain_notifications_is_idempotent_without_new_jobs() {
        let deps = mock_deps();
        let observers = deps.replica.observers.clone();
        let (mut app, captured) = app_with_capturing_notifier(deps);
        crate::runtime::record_recent_job(&observers, completed_recent_job("a"));
        app.drain_notifications();
        app.drain_notifications();
        assert_eq!(captured.lock().len(), 1);
    }

    #[test]
    fn drain_notifications_fires_after_recent_jobs_ring_saturates() {
        let deps = mock_deps();
        let observers = deps.replica.observers.clone();
        let (mut app, captured) = app_with_capturing_notifier(deps);
        for i in 0..(crate::runtime::RECENT_JOBS_CAP + 5) {
            crate::runtime::record_recent_job(
                &observers,
                completed_recent_job(&format!("warm-{i}")),
            );
        }
        app.drain_notifications();
        captured.lock().clear();
        crate::runtime::record_recent_job(&observers, completed_recent_job("after-saturation"));
        app.drain_notifications();
        let shown = captured.lock();
        assert_eq!(shown.len(), 1);
        assert!(shown[0].1.contains("image"), "{:?}", shown[0]);
    }
}
