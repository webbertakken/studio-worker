//! The lent jobs as this worker's own person sees them: each one the lender program tells of is
//! listed like any other job, from its start to its end.  They are listed here and nowhere else:
//! no queue, no gate and no line to the studio.
//! Rule: docs/runtime/lend-to-spinner.md, "On the Jobs page".

use std::collections::HashMap;

use jiff::Timestamp;

use crate::job_run::JobRun;
use crate::runtime::{truncate_prompt, CurrentJob, JobOutcome, JobSource, WorkerObservers};
use crate::types::TaskKind;

use super::program::{JobEnded, JobStarted, Said};

/// Why a job ended whose program is gone.
const PROGRAM_GONE: &str = "the lender program stopped before the job had ended";

/// The jobs one lender program runs.  Those still running when it is dropped have failed.
pub struct LentRuns<'a> {
    observers: &'a WorkerObservers,
    running: HashMap<String, JobRun>,
}

impl<'a> LentRuns<'a> {
    pub fn new(observers: &'a WorkerObservers) -> Self {
        Self {
            observers,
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
        let run = JobRun::begin(self.observers, job);
        self.running.insert(started.job.clone(), run);
    }

    fn end(&mut self, ended: &JobEnded) {
        if let Some(run) = self.running.remove(&ended.job) {
            run.finish(outcome_of(ended));
        }
    }
}

impl Drop for LentRuns<'_> {
    fn drop(&mut self) {
        for (_, run) in self.running.drain() {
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
        let mut runs = LentRuns::new(&observers);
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
            let mut runs = LentRuns::new(&observers);
            runs.hear(&started("a"));
            runs.hear(&ended("a", how));
            assert_eq!(observers.local_jobs.lock()[0].outcome, failed(reason));
        }
    }

    #[test]
    fn an_end_without_a_start_is_no_job() {
        let observers = WorkerObservers::default();
        LentRuns::new(&observers).hear(&ended("a", r#","exitCode":0"#));
        assert!(observers.local_jobs.lock().is_empty());
    }

    #[test]
    fn jobs_do_not_outlive_their_program() {
        let observers = WorkerObservers::default();
        let mut runs = LentRuns::new(&observers);
        runs.hear(&started("a"));
        runs.hear(&started("b"));
        drop(runs);
        assert!(observers.active_jobs.lock().is_empty());
        let finished = observers.local_jobs.lock();
        assert_eq!(finished.len(), 2);
        assert!(finished.iter().all(|j| j.outcome == failed(PROGRAM_GONE)));
    }
}
