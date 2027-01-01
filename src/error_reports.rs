//! What the worker tells its makers of what goes wrong: `docs/operations/error-reports.md`.
//!
//! Reflex hears of every `tracing::error!`, every panic and every failed job, in the words of
//! the vocabulary alone.  A person who runs a worker is asked once, in the tray UI, and
//! nothing is told before they said yes.

use std::sync::OnceLock;
use std::time::Duration;

use reflex_telemetry::{Answer, Reflex, Settings, Surroundings, Vocabulary};
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::Layer;

use crate::llama_process::LIBRARY_TRACE_TARGET;
use crate::runtime::JobOutcome;
use crate::types::TaskKind;

const TRACE_TARGET: &str = "studio_worker::error_reports";

/// The address of this project at Reflex.  It is no secret: whoever posts there is not known by it.
const PROJECT: &str = "https://reflex.webber.workers.dev/webbertakken/studio-worker";

/// All that may be told, which the build reads out of the source (`build/error_vocabulary.rs`).
const VOCABULARY: &str = include_str!(concat!(env!("OUT_DIR"), "/error-vocabulary.json"));

/// The page that says what is sent.
pub const ABOUT: &str =
    "https://github.com/webbertakken/studio-worker/blob/main/docs/operations/error-reports.md";

const PATIENCE: Duration = Duration::from_secs(5);
const LAST_MOMENT: Duration = Duration::from_secs(2);

static REFLEX: OnceLock<Reflex> = OnceLock::new();
static SILENT: OnceLock<Reflex> = OnceLock::new();

/// Start to tell, as far as the environment and the person's `answer` allow it.  `main` calls it
/// once; a test that never does tells nothing.
// It reads the environment of the process and hears its panics: the parts are tested, the whole is
// tried by hand with `REFLEX_TELEMETRY=print`.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn start(answer: Option<bool>) -> &'static Reflex {
    REFLEX.get_or_init(|| {
        let reflex = reflex_of(Surroundings::here(), answer);
        reflex.hear_panics();
        reflex
    })
}

fn reflex_of(surroundings: Surroundings, answer: Option<bool>) -> Reflex {
    match Vocabulary::from_json(VOCABULARY) {
        Ok(vocabulary) => Reflex::start(Settings {
            version: crate::AGENT_VERSION.into(),
            vocabulary,
            surroundings,
            answer,
            post: Box::new(post_to(PROJECT)),
        }),
        Err(error) => {
            tracing::error!(target: TRACE_TARGET, op = "start", %error, "the vocabulary of error reports cannot be read");
            Reflex::silent()
        }
    }
}

/// Post to `address`.  The client is made with the first message, when `main` has installed the TLS
/// provider; most runs never need one.
fn post_to(address: &'static str) -> impl FnMut(&str) -> Result<Answer, String> + Send {
    let mut client = None;
    move |message| {
        if client.is_none() {
            let made = crate::net::http_client().timeout(PATIENCE).build();
            client = Some(made.map_err(|error| error.to_string())?);
        }
        let Some(client) = &client else {
            return Err("no HTTP client".into());
        };
        let answer = client
            .post(address)
            .header("content-type", "application/json")
            .body(message.to_string())
            .send()
            .map_err(|error| error.to_string())?;
        Ok(Answer {
            status: answer.status().as_u16(),
            words: answer.text().unwrap_or_default(),
        })
    }
}

fn reflex() -> &'static Reflex {
    REFLEX
        .get()
        .unwrap_or_else(|| SILENT.get_or_init(Reflex::silent))
}

/// Tells every `tracing::error!`, except those that repeat what is told with a better step: on the
/// bare `studio_worker` target `runtime::push_log` repeats [`job_ended`] and [`update_failed`], and
/// a library's line of a llama process belongs to a request that tells itself when it fails.
pub fn layer<S>(reflex: &Reflex) -> impl Layer<S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    reflex.layer().with_filter(filter_fn(|event| {
        !["studio_worker", LIBRARY_TRACE_TARGET].contains(&event.target())
    }))
}

/// Whether the person is the one to answer: nothing in the environment has done so.
pub fn asks_the_person() -> bool {
    Surroundings::here().decides().is_none()
}

/// Do as the person answered, from now on.  `None` is no answer yet.
pub fn turn(answer: Option<bool>) {
    let on = answer.unwrap_or(false);
    if reflex().turn(on) {
        tracing::info!(target: TRACE_TARGET, op = "turn", on, "error reports follow the config");
    } else {
        tracing::debug!(target: TRACE_TARGET, op = "turn", on, "the environment decides about error reports");
    }
}

/// The step of a job of this kind, as `job audio stt`.
pub fn step_of_job(kind: TaskKind) -> String {
    format!("job {}", kind.as_str().replace('_', " "))
}

/// A job is done.  Of a lent test run only that it ran: what fails there is the test's.
pub fn job_ended(kind: TaskKind, outcome: &JobOutcome) {
    tell_job(reflex(), kind, outcome);
}

fn tell_job(reflex: &Reflex, kind: TaskKind, outcome: &JobOutcome) {
    reflex.ran();
    if let (JobOutcome::Failed { reason }, false) = (outcome, kind == TaskKind::Tests) {
        reflex.error(&[&step_of_job(kind)], reason);
    }
}

/// An update could not be installed.
pub fn update_failed(reason: &str) {
    reflex().error(&["update"], reason);
}

/// The command ended with an error.
pub fn command_failed(error: &anyhow::Error) {
    reflex().error(&[], &format!("{error:#}"));
}

/// Send what waits, right before the process ends.
pub fn before_exit() {
    reflex().end(LAST_MOMENT);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use reflex_telemetry::Cause;
    use std::sync::mpsc::{channel, Receiver};
    use tracing_subscriber::layer::SubscriberExt as _;

    pub(crate) const SOON: Duration = Duration::from_secs(10);

    pub(crate) fn heard() -> (Reflex, Receiver<serde_json::Value>) {
        let (posts, posted) = channel();
        let reflex = Reflex::start(Settings {
            version: "1.2.3".into(),
            vocabulary: Vocabulary::from_json(VOCABULARY).unwrap(),
            surroundings: Surroundings {
                cause: Cause::Person,
                said: None,
            },
            answer: Some(true),
            post: Box::new(move |message| {
                posts.send(serde_json::from_str(message).unwrap()).unwrap();
                Ok(Answer {
                    status: 200,
                    words: String::new(),
                })
            }),
        });
        (reflex, posted)
    }

    fn failed(reason: &str) -> JobOutcome {
        JobOutcome::Failed {
            reason: reason.into(),
        }
    }

    #[test]
    fn a_failed_job_is_told_by_its_kind_and_a_known_sentence() {
        let (reflex, posted) = heard();
        let reason =
            "downloading onnx model /home/anna/lama.onnx: No space left on device (os error 28)";
        tell_job(&reflex, TaskKind::Image, &failed(reason));
        tell_job(&reflex, TaskKind::AudioStt, &failed("anna's words"));
        assert!(reflex.end(SOON));

        let message = posted.try_recv().unwrap();
        assert_eq!(message["runs"], 1);
        assert_eq!(message["errors"][0]["step"], "job image");
        assert_eq!(message["errors"][0]["words"], "No space left on device");
        assert_eq!(message["errors"][1]["step"], "job audio stt");
        assert!(!message.to_string().contains("anna"));
    }

    #[test]
    fn a_lent_test_that_fails_is_no_error_of_the_worker() {
        let (reflex, posted) = heard();
        tell_job(&reflex, TaskKind::Tests, &failed("ended with exit code 1"));
        assert!(reflex.end(SOON));
        let message = posted.try_recv().unwrap();
        assert_eq!(message["runs"], 1);
        assert_eq!(message["errors"], serde_json::json!([]));
    }

    #[test]
    fn an_error_event_is_told_and_the_studio_breadcrumbs_are_not() {
        let (reflex, posted) = heard();
        let subscriber = tracing_subscriber::registry().with(layer(&reflex));
        tracing::subscriber::with_default(subscriber, || {
            tracing::error!(target: "studio_worker", "[ws] dispatch failed: anna's words");
            tracing::error!(target: "studio_worker::lifecycle", op = "unload", "anna's words");
        });
        assert!(reflex.end(SOON));
        let message = posted.try_recv().unwrap();
        assert_eq!(message["errors"].as_array().unwrap().len(), 1);
        assert_eq!(message["errors"][0]["step"], "lifecycle unload");
    }

    #[test]
    fn a_process_that_never_started_it_tells_nothing() {
        turn(Some(true));
        job_ended(TaskKind::Image, &failed("cancelled"));
        update_failed("cancelled");
        command_failed(&anyhow::anyhow!("cancelled"));
        before_exit();
        assert!(!reflex().is_on());
    }

    #[test]
    fn a_test_is_never_asked_and_never_tells() {
        assert!(!asks_the_person(), "cargo started this");
        assert!(!reflex_of(Surroundings::here(), Some(true)).is_on());
    }

    #[test]
    fn a_reflex_that_is_away_says_why() {
        let _ = crate::net::ring_provider().install_default();
        let mut post = post_to("http://127.0.0.1:1/webbertakken/studio-worker");
        assert!(post("{}").is_err());
        assert!(post("{}").is_err());
    }
}
