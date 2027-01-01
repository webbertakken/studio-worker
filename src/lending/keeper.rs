//! Brings about what the person wants: joins the main, sees to WSL and the Linux environment,
//! runs the lender program in it, and undoes it all when lending is turned off.
//!
//! Every pass starts from what is there, so a daemon that starts again goes on where it was.
//! Rule: docs/runtime/lend-to-spinner.md, "What it goes through".

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::awake::{Awake, Stand};
use super::lent_runs::LentRuns;
use super::main_link::{self, Computer, Environment, Image, MainError};
use super::mishaps::{self, WindowsLog};
use super::program::{Doing, Heard, LenderProgram, Said, REPLACED};
use super::readings::Readings;
use super::wire::{LendingPhase, Main};
use super::wsl::{Tools, Wsl};
use super::{Lending, TRACE_TARGET};
use crate::control::DaemonControl;
use crate::presence::{holds_back, PresenceSlot};
use crate::runtime::{push_log_with_observers, WorkerObservers};
use crate::types::LogEntry;

/// How long the keeper does as it pleases.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// How often it looks whether it may take jobs and whether the daemon ends.
    /// Safe range 0.2..=5 s.
    pub tick: Duration,
    /// The first wait after a failure, which doubles.  Safe range 0.5..=10 s.
    pub first_wait: Duration,
    /// Safe range 1..=30 min.
    pub longest_wait: Duration,
    /// A program that ran this long has settled: what came before it is forgotten.
    /// Safe range 10 s..=5 min.
    pub settled: Duration,
    /// How long the program may take to stop.  Safe range 5..=60 s.
    pub stop_grace: Duration,
    /// How long this computer stays awake while the main is out of reach.  Safe range 10 min..=2 h.
    pub awake_without_main: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(1),
            first_wait: Duration::from_secs(1),
            longest_wait: Duration::from_secs(300),
            settled: Duration::from_secs(60),
            stop_grace: Duration::from_secs(10),
            awake_without_main: Duration::from_secs(30 * 60),
        }
    }
}

/// Takes a line for the studio: its level and its text.
pub type TellStudio = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// The one thread that acts on what [`Lending`] says.
pub struct Keeper {
    pub lending: Lending,
    /// What this computer says of itself when it joins.
    pub computer: Computer,
    /// The worker's own pause.
    pub paused: Arc<AtomicBool>,
    /// The worker waits to be updated, which ends the program.
    pub update_pending: Arc<AtomicBool>,
    /// What it tells the updater: jobs run, or may start at any moment.
    pub lent_jobs: Arc<AtomicBool>,
    pub presence: PresenceSlot,
    /// Where the lent jobs are listed.
    pub observers: WorkerObservers,
    pub awake: Mutex<Awake>,
    pub windows_log: WindowsLog,
    pub tell_studio: TellStudio,
    pub readings: Readings,
    /// The daemon ends.
    pub stop: Arc<AtomicBool>,
    pub log: PathBuf,
    pub timing: Timing,
}

/// Why a pass went no further.
enum Halt {
    /// What the person wants changed, or the daemon ends.
    Wish,
    /// It goes on once somebody does something.
    Needs(LendingPhase, Option<String>),
    /// It may go better later.
    Failed(String),
    /// It is over until somebody turns lending on again.
    Refused(String),
}

/// What the keeper remembers from one pass to the next.
#[derive(Default)]
struct Memory {
    /// Since a program last settled, or a person wished for something.
    failures: u32,
    /// WSL was installed and waits for a restart of the computer.
    restart_due: bool,
    /// The program was replaced, and the new one has not settled yet.
    replaced: bool,
    /// The studio was told what Windows wrote down.
    told_of_mishaps: bool,
}

/// Start the keeper of `control`'s daemon and give the daemon its [`Lending`]; nothing on a
/// computer that cannot lend.
pub fn start(
    control: &mut DaemonControl,
    observers: &WorkerObservers,
    logs: &Arc<Mutex<Vec<LogEntry>>>,
) -> Option<Running> {
    let tools = Tools::of_this_computer()?;
    let windows_log = WindowsLog::new(tools.wevtutil.clone());
    let powershell = tools.powershell.clone();
    let folder = super::environment_folder(&control.config_path);
    let lending = Lending::new(
        control.cfg.clone(),
        control.config_path.clone(),
        Wsl::new(tools, folder),
    );
    let log = super::lender_log_path(&control.config_path);
    crate::log_trim::spawn(log.clone());
    let tell_as = |category: &'static str| -> TellStudio {
        let (for_studio, seen_here) = (logs.clone(), observers.clone());
        Arc::new(move |level, line| {
            push_log_with_observers(&for_studio, Some(&seen_here), level, category, line, None)
        })
    };
    let keeper = Keeper {
        lending: lending.clone(),
        computer: Computer::this_one(),
        paused: control.paused.clone(),
        update_pending: observers.update_pending.clone(),
        lent_jobs: observers.lent_jobs.clone(),
        presence: observers.user_presence.clone(),
        observers: observers.clone(),
        awake: Mutex::new(Awake::of_this_computer()),
        windows_log,
        tell_studio: tell_as("mishap"),
        readings: Readings::new(powershell, tell_as("reading")),
        stop: control.stop.clone(),
        log,
        timing: Timing::default(),
    };
    match keeper.spawn() {
        Ok(running) => {
            control.lending = Some(lending);
            Some(running)
        }
        Err(e) => {
            tracing::error!(target: TRACE_TARGET, op = "lending", step = "start", error = %e, "this computer cannot lend: its keeper did not start");
            None
        }
    }
}

/// A keeper at work.
pub struct Running {
    thread: std::thread::JoinHandle<()>,
    patience: Duration,
}

impl Running {
    /// Wait until the keeper has ended, for as long as the program may take to stop.  A step that
    /// takes longer (an import, an installation) is Windows' own work and needs nobody.
    pub fn settle(self) {
        let until = Instant::now() + self.patience;
        while !self.thread.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Keeper {
    /// Start the thread.  It ends with the daemon.
    pub fn spawn(self) -> std::io::Result<Running> {
        let patience = self.timing.stop_grace + 2 * self.timing.tick;
        let thread = std::thread::Builder::new()
            .name("lending".into())
            .spawn(move || self.run())?;
        Ok(Running { thread, patience })
    }

    fn run(self) {
        let mut memory = Memory::default();
        // Why lending turned itself off, or what turning it off left undone.
        let mut farewell = None;
        while !self.ends() {
            let seen = self.lending.wishes();
            let halt = if self.lending.take(|desk| &mut desk.remove) {
                self.remove_environment()
            } else if self.lending.kept().on {
                farewell = None;
                self.lend(&mut memory)
            } else {
                self.turned_off(farewell.take())
            };
            match halt {
                Halt::Wish => {}
                Halt::Needs(phase, detail) => {
                    self.lending.show(phase, 0, detail);
                    self.stand(Stand::Rests);
                    self.wait(seen, None);
                    memory.failures = 0;
                }
                Halt::Failed(why) => {
                    let wait = self.wait_after(memory.failures);
                    memory.failures += 1;
                    tracing::warn!(
                        target: TRACE_TARGET,
                        op = "lending",
                        step = "failed",
                        again_in_secs = wait.as_secs(),
                        error = %why,
                        "lending failed; it tries again"
                    );
                    self.lending.show(LendingPhase::TryingAgain, 0, Some(why));
                    if self.wait(seen, Some(wait)) {
                        memory.failures = 0;
                    }
                }
                Halt::Refused(why) => {
                    tracing::warn!(
                        target: TRACE_TARGET,
                        op = "lending",
                        step = "refused",
                        error = %why,
                        "lending turns itself off"
                    );
                    self.keep(|kept| kept.on = false);
                    farewell = Some(why);
                }
            }
        }
    }

    // --- Turned on -----------------------------------------------------------------------

    /// Go through every step to a running program, and stay with it until it ends.
    fn lend(&self, memory: &mut Memory) -> Halt {
        self.steps(memory).unwrap_or_else(|halt| halt)
    }

    fn steps(&self, memory: &mut Memory) -> Result<Halt, Halt> {
        let main = self.joined()?;
        if !std::mem::replace(&mut memory.told_of_mishaps, true) {
            self.tell_of_mishaps();
        }
        self.keep_awake(None);
        self.see_to_wsl(memory)?;
        self.see_to_environment(&main)?;
        self.run_program(&main, memory)
    }

    fn joined(&self) -> Result<Main, Halt> {
        if let Some(main) = self.lending.kept().main {
            return Ok(main);
        }
        let Some(code) = self.lending.take(|desk| &mut desk.code) else {
            return Err(Halt::Needs(LendingPhase::NeedsCode, None));
        };
        self.lending.show(LendingPhase::Joining, 0, None);
        match main_link::join(&code, &self.computer, self.lending.road()) {
            Ok(main) => {
                self.keep(|kept| kept.main = Some(main.clone()));
                tracing::info!(
                    target: TRACE_TARGET,
                    op = "lending",
                    step = "joined",
                    main = %main.name,
                    address = %main.address,
                    "this computer lends to a Spinner"
                );
                Ok(main)
            }
            // The code is as good as before: it is tried again, unless another came meanwhile.
            Err(MainError::Away(why)) => {
                self.lending.0.desk.lock().code.get_or_insert(code);
                Err(Halt::Failed(why))
            }
            Err(refused) => Err(Halt::Needs(
                LendingPhase::NeedsCode,
                Some(refused.to_string()),
            )),
        }
    }

    fn see_to_wsl(&self, memory: &mut Memory) -> Result<(), Halt> {
        let wsl = &self.lending.0.wsl;
        if wsl.is_there() {
            memory.restart_due = false;
            return Ok(());
        }
        if memory.restart_due {
            return Err(Halt::Needs(LendingPhase::NeedsRestart, None));
        }
        if !self.lending.take(|desk| &mut desk.install) {
            return Err(Halt::Needs(LendingPhase::NeedsWsl, None));
        }
        self.lending.show(LendingPhase::InstallingWsl, 0, None);
        wsl.install()
            .map_err(|why| Halt::Needs(LendingPhase::NeedsWsl, Some(why)))?;
        if wsl.is_there() {
            return Ok(());
        }
        memory.restart_due = true;
        Err(Halt::Needs(LendingPhase::NeedsRestart, None))
    }

    fn see_to_environment(&self, main: &Main) -> Result<(), Halt> {
        let wsl = &self.lending.0.wsl;
        let is_there = wsl.has_environment().map_err(Halt::Failed)?;
        let image = wsl.image_file();
        let made = match self.fetch_image(main, is_there, &image) {
            Ok(Image::Same) => return Ok(()),
            // The one that is there does until the main can be asked.
            Err(Halt::Failed(why)) if is_there => {
                tracing::warn!(target: TRACE_TARGET, op = "lending", step = "failed", error = %why, "it is not known whether the Linux environment is the newest");
                Ok(())
            }
            Err(halt) => Err(halt),
            Ok(Image::Fetched { name, .. }) => self.import(is_there, &image, name),
        };
        if let Err(e) = std::fs::remove_file(&image) {
            tracing::debug!(target: TRACE_TARGET, op = "lending", error = %e, "no image to remove");
        }
        made
    }

    /// Make the environment of a fetched image, in the place of one of another.
    fn import(
        &self,
        is_there: bool,
        image: &std::path::Path,
        name: Option<String>,
    ) -> Result<(), Halt> {
        let wsl = &self.lending.0.wsl;
        self.lending.show(LendingPhase::Importing, 0, None);
        if is_there {
            wsl.remove().map_err(Halt::Failed)?;
            tracing::info!(target: TRACE_TARGET, op = "lending", step = "removed", "the Linux environment makes way for a newer one");
        }
        wsl.import(image).map_err(Halt::Failed)?;
        self.keep(|kept| kept.image.clone_from(&name));
        Ok(())
    }

    fn fetch_image(
        &self,
        main: &Main,
        is_there: bool,
        image: &std::path::Path,
    ) -> Result<Image, Halt> {
        let made_of = self.lending.kept().image;
        let environment = match is_there {
            true => Environment::Of(made_of.as_deref()),
            false => Environment::None,
        };
        let show = |bytes: u64| {
            let far = format!("{} MB", bytes / 1_000_000);
            self.lending.show(LendingPhase::Fetching, 0, Some(far));
        };
        let phase = match is_there {
            true => LendingPhase::Connecting,
            false => LendingPhase::Fetching,
        };
        self.lending.show(phase, 0, None);
        let folder = image.parent().unwrap_or(image);
        std::fs::create_dir_all(folder)
            .map_err(|e| Halt::Failed(format!("{}: {e}", folder.display())))?;
        let fetched = main_link::reach(main, self.lending.road(), |main| {
            main_link::fetch_image(main, &environment, image, &mut |bytes| show(bytes), &|| {
                self.ends() || !self.lending.kept().on
            })
        });
        match fetched {
            Ok(image) => {
                if let Image::Fetched { bytes, .. } = &image {
                    tracing::info!(target: TRACE_TARGET, op = "lending", step = "fetched", bytes, "the Linux environment's image is here");
                }
                Ok(image)
            }
            Err(MainError::Unwanted) => Err(Halt::Wish),
            Err(forgotten @ MainError::Forgotten) => Err(Halt::Refused(forgotten.to_string())),
            Err(other) => Err(Halt::Failed(other.to_string())),
        }
    }

    // --- The program ---------------------------------------------------------------------

    fn run_program(&self, main: &Main, memory: &mut Memory) -> Result<Halt, Halt> {
        self.lent_jobs.store(true, Ordering::SeqCst);
        let end = self.watch_program(main, memory);
        self.lent_jobs.store(false, Ordering::SeqCst);
        end
    }

    fn watch_program(&self, main: &Main, memory: &mut Memory) -> Result<Halt, Halt> {
        self.lending.show(LendingPhase::Connecting, 0, None);
        let mut program = LenderProgram::start(self.lending.0.wsl.lender_program(), &self.log)
            .map_err(|e| Halt::Failed(format!("the lender program cannot be started: {e}")))?;
        tracing::info!(target: TRACE_TARGET, op = "lending", step = "started", pid = program.id(), "the lender program runs");
        let started = Instant::now();
        let mut held = self.held_back();
        let mut told =
            serde_json::json!({ "address": main.address, "ca": main.ca, "token": main.token });
        if main.through_studio {
            let road = self.lending.road().ok_or_else(|| {
                Halt::Failed("the studio has not let this computer in yet".into())
            })?;
            told["road"] = serde_json::json!(road);
        }
        program.tell(&serde_json::json!({ "main": told }));
        program.tell(&serde_json::json!({ "take": held.is_none() }));

        let mut refusal = None;
        let mut said = None;
        let mut runs = LentRuns::new(&self.observers, &main.name);
        loop {
            self.keep_awake(said.as_ref().map(|said: &Said| said.state));
            if self.ends() || !self.lending.kept().on {
                program.stop(self.timing.stop_grace);
                return Ok(Halt::Wish);
            }
            let now_held = self.held_back();
            if now_held != held {
                if now_held.is_none() {
                    self.lent_jobs.store(true, Ordering::SeqCst);
                }
                if now_held.is_none() != held.is_none() {
                    program.tell(&serde_json::json!({ "take": now_held.is_none() }));
                }
                held = now_held;
                tracing::info!(target: TRACE_TARGET, op = "lending", step = "take", held_back = held, "whether it takes jobs changed");
                self.show_doing(said.as_ref(), held);
            }
            match program.hear(self.timing.tick) {
                // Told to take none, it has had a tick to say that one came just before.
                Heard::Nothing => {
                    let running = said.as_ref().is_some_and(|said| said.jobs > 0);
                    if running {
                        self.readings.go_on();
                    }
                    self.lent_jobs
                        .store(held.is_none() || running, Ordering::SeqCst);
                }
                Heard::Ended => break,
                Heard::Said(news) => {
                    if news.state == Doing::Refused {
                        refusal = Some(news.detail.clone().unwrap_or_default());
                    }
                    runs.hear(&news);
                    if news.jobs > 0 {
                        self.lent_jobs.store(true, Ordering::SeqCst);
                        self.readings.go_on();
                    }
                    said = Some(news);
                    self.show_doing(said.as_ref(), held);
                }
            }
        }
        let (code, last_words) = program.ended(self.timing.stop_grace);
        tracing::info!(target: TRACE_TARGET, op = "lending", step = "ended", code, "the lender program ended");
        if let Some(why) = refusal {
            return Err(Halt::Refused(why));
        }
        if started.elapsed() >= self.timing.settled {
            (memory.failures, memory.replaced) = (0, false);
        }
        if code == Some(REPLACED) && !std::mem::replace(&mut memory.replaced, true) {
            return Ok(Halt::Wish);
        }
        let how = code.map_or("was ended".into(), |code| format!("ended with {code}"));
        Err(Halt::Failed(
            format!("the lender program {how}. {last_words}")
                .trim_end()
                .to_string(),
        ))
    }

    /// Show what the program does, in the light of whether it may.
    fn show_doing(&self, said: Option<&Said>, held: Option<&'static str>) {
        let Some(said) = said else { return };
        let (phase, detail) = match (said.state, held) {
            (Doing::Connecting, _) => (LendingPhase::Connecting, said.detail.clone()),
            (Doing::Running, _) => (LendingPhase::Running, held.map(String::from)),
            (Doing::Ready, Some(why)) => (LendingPhase::HeldBack, Some(why.into())),
            (Doing::Ready, None) => (LendingPhase::Ready, None),
            // It ends in a moment, and then this is said with its reason.
            (Doing::Refused, _) => return,
        };
        self.lending.show(phase, said.jobs, detail);
    }

    /// Why no job may be taken now, if so.
    fn held_back(&self) -> Option<&'static str> {
        if self.paused.load(Ordering::SeqCst) {
            return Some("this worker is paused");
        }
        if self.update_pending.load(Ordering::SeqCst) {
            return Some("an update waits");
        }
        let presence = *self.presence.lock();
        let why = match presence {
            Some(_) => "this computer is in use",
            None => "it cannot be told whether this computer is in use",
        };
        holds_back(self.lending.kept().only_when_idle, presence).then_some(why)
    }

    // --- Turned off ----------------------------------------------------------------------

    /// Leave the main this computer still has a token of, and be off.
    fn turned_off(&self, farewell: Option<String>) -> Halt {
        let mut detail = farewell;
        if let Some(main) = self.lending.kept().main {
            self.lending.show(LendingPhase::Leaving, 0, None);
            match main_link::reach(&main, self.lending.road(), main_link::leave) {
                Ok(()) => {
                    tracing::info!(target: TRACE_TARGET, op = "lending", step = "left", main = %main.name, "this computer lends no more")
                }
                Err(why) => {
                    tracing::warn!(target: TRACE_TARGET, op = "lending", step = "left", main = %main.name, error = %why, "the main does not know that this computer left");
                    detail = Some(format!(
                        "{} could not be told, so forget this computer there: {why}",
                        main.name
                    ));
                }
            }
            self.keep(|kept| kept.main = None);
        }
        Halt::Needs(LendingPhase::Off, detail)
    }

    fn remove_environment(&self) -> Halt {
        self.lending.show(LendingPhase::Removing, 0, None);
        let detail = match self.lending.0.wsl.remove() {
            Ok(()) => {
                tracing::info!(target: TRACE_TARGET, op = "lending", step = "removed", "the Linux environment is gone");
                None
            }
            Err(why) => {
                tracing::warn!(target: TRACE_TARGET, op = "lending", step = "removed", error = %why, "the Linux environment could not be removed");
                Some(format!("The Linux environment could not be removed: {why}"))
            }
        };
        Halt::Needs(LendingPhase::Off, detail)
    }

    // --- Mishaps -------------------------------------------------------------------------

    /// Beside the lending, which waits for nothing that Windows is slow to answer.
    fn tell_of_mishaps(&self) {
        let lending = self.lending.clone();
        let (log, tell) = (self.windows_log.clone(), Arc::clone(&self.tell_studio));
        let readings = self.readings.clone();
        let telling = std::thread::Builder::new()
            .name("mishaps".into())
            .spawn(move || {
                mishaps::tell_the_studio(&lending, &log, &*tell);
                readings.tell_the_build();
            });
        if let Err(e) = telling {
            tracing::warn!(target: TRACE_TARGET, op = "lending", step = "failed", error = %e, "the studio is not told what Windows wrote down");
        }
    }

    // --- Awake ---------------------------------------------------------------------------

    /// Stay awake while the program does this, if it runs; a pause lets go once no job runs.
    fn keep_awake(&self, doing: Option<Doing>) {
        self.stand(match doing {
            Some(Doing::Running) => Stand::Lends,
            _ if self.paused.load(Ordering::SeqCst) => Stand::Rests,
            Some(Doing::Ready) => Stand::Lends,
            _ => Stand::Tries,
        });
    }

    fn stand(&self, stand: Stand) {
        self.awake
            .lock()
            .look(stand, self.timing.awake_without_main);
    }

    // --- Its own time --------------------------------------------------------------------

    fn ends(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Wait for a wish newer than `seen`, for `patience` at most when there is any, or for the
    /// daemon's end.  Whether a wish came.
    fn wait(&self, seen: u64, patience: Option<Duration>) -> bool {
        let until = patience.map(|patience| Instant::now() + patience);
        while !self.ends() {
            // With an end to it, it is a wait for the next try.
            if patience.is_some() {
                self.keep_awake(None);
            }
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            if left == Some(Duration::ZERO) {
                return false;
            }
            let tick = left.unwrap_or(self.timing.tick).min(self.timing.tick);
            if self.lending.wait_for_a_wish(seen, tick) {
                return true;
            }
        }
        false
    }

    fn wait_after(&self, failures: u32) -> Duration {
        let doubled = 2_u32.saturating_pow(failures);
        self.timing
            .first_wait
            .saturating_mul(doubled)
            .min(self.timing.longest_wait)
    }

    /// Keep a change of the keeper's own.  A disk that refuses is logged where it is written; what
    /// was wanted then holds until the daemon ends.
    fn keep(&self, change: impl Fn(&mut super::wire::LendingConfig)) {
        if self.lending.keep(&change).is_err() {
            change(&mut self.lending.0.cfg.lock().lending);
        }
    }
}
