//! The studio job this worker holds, kept apart from any session (`docs/architecture/flows.md`,
//! "A job outlives its session").
//!
//! A socket can drop while a job runs.  The job's stage and outcome go to whichever session is
//! live, and only while that session's studio counts the job as this worker's: a studio closes the
//! socket on a frame for a job it does not count.

use std::time::Duration;

use parking_lot::Mutex;
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::warn;

use crate::job_progress::JobStage;
use crate::ws::client::WsSender;
use crate::ws::types::WorkerInbound;

const TRACE_TARGET: &str = "studio_worker::ws::held_job";

/// Tells one session from the next.
pub type SessionId = u64;

/// How to reach the studio of a welcomed session, over its socket and over HTTP.
#[derive(Clone)]
#[allow(missing_debug_implementations)] // It carries the worker's token.
pub struct Studio {
    pub sender: WsSender,
    /// It takes `progress` frames (its welcome said so).
    pub takes_progress: bool,
    pub api_base_url: String,
    pub worker_id: String,
    pub auth_token: String,
}

/// What a welcome made of the job the hello named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reunion {
    /// The hello named none.
    NoJob,
    /// The studio counts the job as ours again.
    GivenBack(String),
    /// It does not; nothing more is told of the job.
    LetGo(String),
}

/// How far an outcome came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    /// Written to a session whose studio counts the job.
    Sent,
    /// No such session yet; it goes on the next one.
    Waiting,
    /// The studio no longer counts the job as ours.
    LetGo,
}

struct Job {
    id: String,
    /// The live session's studio counts it as ours.
    counted: bool,
    stage: Option<JobStage>,
    outcome: Option<WorkerInbound>,
    /// The session the outcome was last written to: once each, since a second frame for a job that
    /// ended is one for a job the studio does not count.
    outcome_on: Option<SessionId>,
    told: watch::Sender<Told>,
}

#[derive(Default)]
struct State {
    live: Option<(SessionId, Studio)>,
    last_session: SessionId,
    job: Option<Job>,
}

impl State {
    fn job_mut(&mut self, job_id: &str) -> Option<&mut Job> {
        self.job.as_mut().filter(|job| job.id == job_id)
    }

    /// The live studio and the job it counts as ours.
    fn counted(&mut self) -> Option<(SessionId, &Studio, &mut Job)> {
        let (session, studio) = self.live.as_ref()?;
        let job = self.job.as_mut().filter(|job| job.counted)?;
        Some((*session, studio, job))
    }

    fn let_go(&mut self) {
        if let Some(job) = self.job.take() {
            job.told.send_replace(Told::LetGo);
        }
    }
}

#[allow(missing_debug_implementations)]
pub struct HeldJob {
    state: Mutex<State>,
    /// Counts the sessions that went live, for whoever waits for one.
    sessions: watch::Sender<SessionId>,
}

impl Default for HeldJob {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            sessions: watch::Sender::new(0),
        }
    }
}

impl HeldJob {
    /// The job a hello names: one that runs, or whose outcome the studio has not acknowledged.
    pub fn named(&self) -> Option<String> {
        self.state.lock().job.as_ref().map(|job| job.id.clone())
    }

    /// A session was welcomed by a studio that counts `counted` as our job.  The held job, when that
    /// is the one, is told again: its stage, then its outcome.
    pub async fn welcomed(&self, studio: Studio, counted: Option<&str>) -> (SessionId, Reunion) {
        let (session, reunion) = {
            let mut state = self.state.lock();
            state.last_session += 1;
            let session = state.last_session;
            state.live = Some((session, studio));
            let reunion = match state.job.as_mut() {
                None => Reunion::NoJob,
                Some(job) if counted == Some(job.id.as_str()) => {
                    job.counted = true;
                    Reunion::GivenBack(job.id.clone())
                }
                Some(job) => {
                    let id = job.id.clone();
                    state.let_go();
                    Reunion::LetGo(id)
                }
            };
            (session, reunion)
        };
        self.sessions.send_replace(session);
        self.send_stage().await;
        self.send_outcome().await;
        (session, reunion)
    }

    /// The live session ended.
    pub fn disconnected(&self) {
        let mut state = self.state.lock();
        state.live = None;
        if let Some(job) = state.job.as_mut() {
            job.counted = false;
        }
    }

    /// The offer of `job_id` was accepted on `session`.
    pub fn accepted(&self, job_id: &str, session: SessionId) {
        let mut state = self.state.lock();
        let counted = state
            .live
            .as_ref()
            .is_some_and(|(live, _)| *live == session);
        state.job = Some(Job {
            id: job_id.to_string(),
            counted,
            stage: None,
            outcome: None,
            outcome_on: None,
            told: watch::Sender::new(Told::Waiting),
        });
    }

    /// Nothing is left to tell of `job_id`: its outcome was acknowledged, or its upload landed.
    pub fn done(&self, job_id: &str) {
        let mut state = self.state.lock();
        if let Some(job) = state.job.take_if(|job| job.id == job_id) {
            job.told.send_replace(Told::Sent);
        }
    }

    /// `job_id` entered `stage`; [`Self::send_stage`] tells the studio.
    pub fn entered(&self, job_id: &str, stage: JobStage) {
        if let Some(job) = self.state.lock().job_mut(job_id) {
            job.stage = Some(stage);
        }
    }

    /// Tell the studio how `job_id` ended, now or on the next session, and keep the frame until
    /// [`Self::done`].  Waits up to `wait` for it to be sent.
    pub async fn tell(&self, job_id: &str, outcome: WorkerInbound, wait: Duration) -> Told {
        let mut told = {
            let mut state = self.state.lock();
            let Some(job) = state.job_mut(job_id) else {
                return Told::LetGo;
            };
            job.outcome = Some(outcome);
            job.told.subscribe()
        };
        self.send_outcome().await;
        let _ = tokio::time::timeout(wait, told.wait_for(|told| *told != Told::Waiting)).await;
        let reached = *told.borrow();
        reached
    }

    /// The live session, when it came after `after`; else the next to be welcomed before `deadline`.
    pub async fn session_after(
        &self,
        after: Option<SessionId>,
        deadline: Instant,
    ) -> Option<(SessionId, Studio)> {
        let mut sessions = self.sessions.subscribe();
        loop {
            let live = self.state.lock().live.clone();
            if let Some(live) = live.filter(|(session, _)| Some(*session) != after) {
                return Some(live);
            }
            tokio::time::timeout_at(deadline, sessions.changed())
                .await
                .ok()?
                .ok()?;
        }
    }

    pub fn is_live(&self, session: SessionId) -> bool {
        let state = self.state.lock();
        state
            .live
            .as_ref()
            .is_some_and(|(live, _)| *live == session)
    }

    /// Send the stage the job is in now: read here, so two sends that cross both say the latest.
    pub async fn send_stage(&self) {
        let (sender, frame) = {
            let mut state = self.state.lock();
            let Some((_, studio, job)) = state.counted() else {
                return;
            };
            let Some(stage) = job.stage.as_ref().filter(|_| studio.takes_progress) else {
                return;
            };
            (studio.sender.clone(), progress_frame(&job.id, stage))
        };
        if let Err(error) = sender.send(&frame).await {
            warn!(target: TRACE_TARGET, %error, "progress frame send failed");
        }
    }

    /// Send the job's outcome on the live session, unless it went there already.
    async fn send_outcome(&self) {
        let (session, sender, frame, job_id) = {
            let mut state = self.state.lock();
            let Some((session, studio, job)) = state.counted() else {
                return;
            };
            if job.outcome_on == Some(session) {
                return;
            }
            let Some(outcome) = job.outcome.clone() else {
                return;
            };
            job.outcome_on = Some(session);
            (session, studio.sender.clone(), outcome, job.id.clone())
        };
        match sender.send(&frame).await {
            Ok(()) => {
                if let Some(job) = self.state.lock().job_mut(&job_id) {
                    job.told.send_replace(Told::Sent);
                }
            }
            Err(error) => {
                warn!(target: TRACE_TARGET, %error, job_id, session, "outcome not sent; it goes on the next session");
            }
        }
    }
}

fn progress_frame(job_id: &str, stage: &JobStage) -> WorkerInbound {
    WorkerInbound::Progress {
        job_id: job_id.to_string(),
        stage: stage.name.clone(),
        step: stage.step,
        steps: stage.steps,
    }
}
