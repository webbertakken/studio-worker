//! The lent jobs as people see them: each one the lender program tells of is listed on this
//! worker's own Jobs page like any other job, and in the [`LentLedger`], from which the studio is
//! told.  They pass no queue and no gate.
//! Rules: docs/runtime/lend-to-spinner.md, "On the Jobs page" and "What the studio is told".

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use jiff::Timestamp;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::job_run::JobRun;
use crate::runtime::{truncate_prompt, CurrentJob, JobOutcome, JobSource, WorkerObservers};
use crate::types::TaskKind;

use super::program::{JobEnded, JobStarted, Said};

/// Why a job ended whose program is gone.
const PROGRAM_GONE: &str = "the lender program stopped before the job had ended";

/// Ended runs the ledger remembers, for a studio that was away as they ended.
const MOST_ENDED: usize = 32;
/// Runs one telling names: the studio takes no more.
const MOST_TOLD: usize = 64;

/// One lent run as the studio is told of it.  Mirrors `LentRun` in the studio's
/// `src/shared/types/lentRun.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LentRun {
    pub id: String,
    /// The name of the main it runs for.
    pub lent_to: String,
    pub name: String,
    pub repository: String,
    pub started_at: Timestamp,
    /// Absent while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Why it has no exit code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// The runs of now and the last that ended, the oldest first.
#[derive(Debug, Default)]
pub struct LentLedger {
    runs: VecDeque<LentRun>,
}

pub type SharedLedger = Arc<Mutex<LentLedger>>;

impl LentLedger {
    fn begin(&mut self, run: LentRun) {
        self.runs.push_back(run);
    }

    fn end(&mut self, id: &str, exit_code: Option<i32>, why: Option<String>) {
        let running = |run: &&mut LentRun| run.id == id && run.ended_at.is_none();
        if let Some(run) = self.runs.iter_mut().find(running) {
            (run.ended_at, run.exit_code, run.why) = (Some(Timestamp::now()), exit_code, why);
        }
        let ended = self.runs.iter().filter(|run| run.ended_at.is_some());
        let mut surplus = ended.count().saturating_sub(MOST_ENDED);
        self.runs.retain(|run| {
            let goes = surplus > 0 && run.ended_at.is_some();
            surplus -= usize::from(goes);
            !goes
        });
    }
}

/// What one session has told the studio: it tells all that runs at every change and each
/// [`Self::EVERY`] meanwhile, and each end once.
#[derive(Debug, Default)]
pub struct LentTelling {
    told: Option<(Timestamp, Vec<String>)>,
    ended: HashSet<String>,
}

impl LentTelling {
    /// The studio counts a run as gone after three minutes without a word.
    pub const EVERY: jiff::SignedDuration = jiff::SignedDuration::from_secs(60);

    /// What is to be told now, if anything.  The first telling is always due: a run that an
    /// earlier daemon left behind is over, and only an empty list says so.
    pub fn due(&mut self, ledger: &LentLedger, now: Timestamp) -> Option<Vec<LentRun>> {
        let running = || ledger.runs.iter().filter(|run| run.ended_at.is_none());
        let ids: Vec<String> = running().map(|run| run.id.clone()).collect();
        let ended: Vec<&LentRun> = ledger
            .runs
            .iter()
            .filter(|run| run.ended_at.is_some() && !self.ended.contains(&run.id))
            .collect();
        let is_due = match &self.told {
            None => true,
            Some((at, told)) => {
                let waited = now.duration_since(*at);
                !ended.is_empty() || *told != ids || (!ids.is_empty() && waited >= Self::EVERY)
            }
        };
        if !is_due {
            return None;
        }
        let runs = running().chain(ended.iter().copied());
        let runs = runs.take(MOST_TOLD).cloned().collect();
        let over = |run: &&LentRun| run.ended_at.is_some();
        self.ended = ledger
            .runs
            .iter()
            .filter(over)
            .map(|run| run.id.clone())
            .collect();
        self.told = Some((now, ids));
        Some(runs)
    }
}

/// The jobs one lender program runs.  Those still running when it is dropped have failed.
pub struct LentRuns<'a> {
    observers: &'a WorkerObservers,
    /// The name of the main they run for.
    main: &'a str,
    running: HashMap<String, JobRun>,
}

impl<'a> LentRuns<'a> {
    pub fn new(observers: &'a WorkerObservers, main: &'a str) -> Self {
        Self {
            observers,
            main,
            running: HashMap::new(),
        }
    }

    /// Take in what the program said of its jobs.
    pub fn hear(&mut self, said: &Said) {
        if let Some(started) = &said.started {
            self.start(started);
        }
        if let Some(ended) = &said.ended {
            self.end(ended);
        }
    }

    fn start(&mut self, started: &JobStarted) {
        if self.running.contains_key(&started.job) {
            return;
        }
        let job = CurrentJob {
            job_id: started.job.clone(),
            kind: TaskKind::Tests,
            model: started.repository.clone(),
            prompt: truncate_prompt(&started.name),
            started_at: Timestamp::now(),
            source: JobSource::Spinner,
        };
        self.observers.lent_ledger.lock().begin(LentRun {
            id: started.job.clone(),
            lent_to: self.main.into(),
            name: job.prompt.clone(),
            repository: started.repository.clone(),
            started_at: job.started_at,
            ended_at: None,
            exit_code: None,
            why: None,
        });
        let run = JobRun::begin(self.observers, job);
        self.running.insert(started.job.clone(), run);
    }

    fn end(&mut self, ended: &JobEnded) {
        if let Some(run) = self.running.remove(&ended.job) {
            let outcome = outcome_of(ended);
            let why = match &outcome {
                JobOutcome::Failed { reason } if ended.exit_code.is_none() => Some(reason.clone()),
                _ => None,
            };
            let mut ledger = self.observers.lent_ledger.lock();
            ledger.end(&ended.job, ended.exit_code, why);
            drop(ledger);
            run.finish(outcome);
        }
    }
}

impl Drop for LentRuns<'_> {
    fn drop(&mut self) {
        for (id, run) in self.running.drain() {
            let mut ledger = self.observers.lent_ledger.lock();
            ledger.end(&id, None, Some(PROGRAM_GONE.into()));
            drop(ledger);
            run.finish(JobOutcome::Failed {
                reason: PROGRAM_GONE.into(),
            });
        }
    }
}

fn outcome_of(ended: &JobEnded) -> JobOutcome {
    let reason = match (ended.exit_code, &ended.why) {
        (Some(0), _) => return JobOutcome::Completed,
        (Some(code), _) => format!("ended with exit code {code}"),
        (None, Some(why)) => why.clone(),
        (None, None) => "ended without saying how".into(),
    };
    JobOutcome::Failed { reason }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(line: &str) -> Said {
        serde_json::from_str(line).unwrap()
    }

    fn started(job: &str) -> Said {
        said(&format!(
            r#"{{"state":"running","jobs":1,"started":{{"job":"{job}","name":"vitest","repository":"repo"}}}}"#
        ))
    }

    fn ended(job: &str, how: &str) -> Said {
        said(&format!(
            r#"{{"state":"ready","jobs":0,"ended":{{"job":"{job}"{how}}}}}"#
        ))
    }

    fn failed(reason: &str) -> JobOutcome {
        JobOutcome::Failed {
            reason: reason.into(),
        }
    }

    #[test]
    fn a_job_is_listed_while_it_runs_and_kept_once_it_ended() {
        let observers = WorkerObservers::default();
        let mut runs = LentRuns::new(&observers, "Desk");
        runs.hear(&started("a"));
        runs.hear(&started("a"));
        let active = observers.active_jobs.lock().clone();
        assert_eq!(active.len(), 1, "told twice, it runs once");
        assert_eq!(active[0].source, JobSource::Spinner);
        assert_eq!(active[0].kind, TaskKind::Tests);
        assert_eq!(
            (active[0].prompt.as_str(), active[0].model.as_str()),
            ("vitest", "repo")
        );

        runs.hear(&ended("a", r#","exitCode":0"#));
        assert!(observers.active_jobs.lock().is_empty());
        let finished = observers.local_jobs.lock().clone();
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].outcome, JobOutcome::Completed);
        assert!(observers.recent_jobs.lock().is_empty(), "no studio job");
        let total = observers.job_tally.snapshot().total;
        assert!(total.is_empty(), "the studio got nothing of it: {total:?}");
    }

    #[test]
    fn a_job_that_failed_says_why() {
        for (how, reason) in [
            (r#","exitCode":2"#, "ended with exit code 2"),
            (r#","why":"cancelled""#, "cancelled"),
            ("", "ended without saying how"),
        ] {
            let observers = WorkerObservers::default();
            let mut runs = LentRuns::new(&observers, "Desk");
            runs.hear(&started("a"));
            runs.hear(&ended("a", how));
            assert_eq!(observers.local_jobs.lock()[0].outcome, failed(reason));
        }
    }

    #[test]
    fn an_end_without_a_start_is_no_job() {
        let observers = WorkerObservers::default();
        LentRuns::new(&observers, "Desk").hear(&ended("a", r#","exitCode":0"#));
        assert!(observers.local_jobs.lock().is_empty());
    }

    #[test]
    fn jobs_do_not_outlive_their_program() {
        let observers = WorkerObservers::default();
        let mut runs = LentRuns::new(&observers, "Desk");
        runs.hear(&started("a"));
        runs.hear(&started("b"));
        drop(runs);
        assert!(observers.active_jobs.lock().is_empty());
        let finished = observers.local_jobs.lock();
        assert_eq!(finished.len(), 2);
        assert!(finished.iter().all(|j| j.outcome == failed(PROGRAM_GONE)));
    }

    fn telling(
        telling: &mut LentTelling,
        observers: &WorkerObservers,
        now: Timestamp,
    ) -> Option<Vec<(String, bool)>> {
        let due = telling.due(&observers.lent_ledger.lock(), now)?;
        let ends = |run: LentRun| (run.id, run.ended_at.is_some());
        Some(due.into_iter().map(ends).collect())
    }

    #[test]
    fn the_studio_is_told_of_every_change_once() {
        let observers = WorkerObservers::default();
        let (mut session, now) = (LentTelling::default(), Timestamp::now());
        let mut told = || telling(&mut session, &observers, now);
        assert_eq!(
            told(),
            Some(vec![]),
            "nothing runs, which ends what was left"
        );
        assert_eq!(told(), None);

        let mut runs = LentRuns::new(&observers, "Desk");
        runs.hear(&started("a"));
        assert_eq!(told(), Some(vec![("a".into(), false)]));
        assert_eq!(told(), None);

        runs.hear(&started("b"));
        runs.hear(&ended("a", r#","exitCode":0"#));
        assert_eq!(told(), Some(vec![("b".into(), false), ("a".into(), true)]));
        drop(runs);
        assert_eq!(told(), Some(vec![("b".into(), true)]));
        assert_eq!(told(), None);
    }

    #[test]
    fn a_run_that_goes_on_is_told_each_minute() {
        let observers = WorkerObservers::default();
        let mut runs = LentRuns::new(&observers, "Desk");
        runs.hear(&started("a"));
        let (mut session, now) = (LentTelling::default(), Timestamp::now());
        assert!(telling(&mut session, &observers, now).is_some());
        let soon = now + jiff::SignedDuration::from_secs(59);
        assert_eq!(telling(&mut session, &observers, soon), None);
        let later = now + LentTelling::EVERY;
        assert!(telling(&mut session, &observers, later).is_some());
        assert_eq!(telling(&mut session, &observers, later), None);
    }

    #[test]
    fn another_session_hears_of_the_last_ends_again() {
        let observers = WorkerObservers::default();
        let mut runs = LentRuns::new(&observers, "Desk");
        for n in 0..40 {
            runs.hear(&started(&n.to_string()));
        }
        for n in 1..40 {
            runs.hear(&ended(&n.to_string(), r#","exitCode":0"#));
        }
        let told = telling(&mut LentTelling::default(), &observers, Timestamp::now()).unwrap();
        assert_eq!(told.len(), 1 + MOST_ENDED);
        assert_eq!(
            told[0],
            ("0".into(), false),
            "a run that goes on is never forgotten"
        );
        assert_eq!(told.last().unwrap().0, "39");
    }

    #[test]
    fn what_the_studio_hears_of_a_run() {
        let observers = WorkerObservers::default();
        let mut runs = LentRuns::new(&observers, "Desk");
        runs.hear(&started("a"));
        runs.hear(&started("b"));
        runs.hear(&ended("a", r#","exitCode":2"#));
        runs.hear(&ended("b", r#","why":"cancelled""#));
        let due = LentTelling::default().due(&observers.lent_ledger.lock(), Timestamp::now());
        let told = serde_json::to_value(due.unwrap()).unwrap();
        assert_eq!(told[0]["lentTo"], "Desk");
        assert_eq!(told[0]["name"], "vitest");
        assert_eq!(told[0]["repository"], "repo");
        assert!(told[0]["startedAt"].is_string() && told[0]["endedAt"].is_string());
        assert_eq!(told[0]["exitCode"], 2);
        assert!(told[0].get("why").is_none(), "{told}");
        assert_eq!(told[1]["why"], "cancelled");
        assert!(told[1].get("exitCode").is_none(), "{told}");
    }
}
