//! The lender program as this side sees it: a child process that hears lines of JSON on standard
//! input and says what it does on standard output.
//! Rule: docs/runtime/lend-to-spinner.md, "Running".

use std::fs::{File, OpenOptions};
use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Deserialize;

use crate::process::one_line;

/// The code it ends with when a newer program lies in its place.
pub const REPLACED: i32 = 75;
/// How long the last words of a program that ended may take to arrive.
const DRAIN: Duration = Duration::from_millis(500);

/// What the program says it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Doing {
    Connecting,
    Ready,
    Running,
    /// It ends by itself after this, and is not to be started again.
    Refused,
}

/// A job it began.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct JobStarted {
    pub job: String,
    pub name: String,
    pub repository: String,
}

/// A job that ended: with an exit code, or why it has none.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobEnded {
    pub job: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub why: Option<String>,
}

/// One line it said.  A program older than this worker names no job.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Said {
    pub state: Doing,
    #[serde(default)]
    pub jobs: u32,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub started: Option<JobStarted>,
    #[serde(default)]
    pub ended: Option<JobEnded>,
}

/// What there is to hear.
#[derive(Debug, PartialEq, Eq)]
pub enum Heard {
    Said(Said),
    /// It closed its standard output: it has ended, or is about to.
    Ended,
    /// Nothing for as long as was asked.
    Nothing,
}

/// A lender program that runs.  Dropping it ends it.
pub struct LenderProgram {
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<Said>,
    last_words: Arc<Mutex<String>>,
    /// Closes once everything it said on standard error is in `last_words`.
    drained: Receiver<()>,
}

impl LenderProgram {
    /// Start `command`; what it says beside its states is added to `log`.
    pub fn start(mut command: Command, log: &Path) -> std::io::Result<Self> {
        let log = OpenOptions::new().create(true).append(true).open(log)?;
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let last_words: Arc<Mutex<String>> = Arc::default();
        let (said, lines) = mpsc::channel();
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let notes = Notes {
            log: log.try_clone()?,
            last_words: last_words.clone(),
        };
        std::thread::spawn(move || {
            each_line(stdout, |line| match serde_json::from_str(line) {
                Ok(state) => drop(said.send(state)),
                // `wsl` itself, which says on standard output what is wrong.
                Err(_) => notes.keep(line),
            });
        });
        let notes = Notes {
            log,
            last_words: last_words.clone(),
        };
        let (draining, drained) = mpsc::channel();
        std::thread::spawn(move || {
            let _draining: mpsc::Sender<()> = draining;
            each_line(stderr, |line| notes.keep(line));
        });
        Ok(Self {
            input: child.stdin.take(),
            child,
            lines,
            last_words,
            drained,
        })
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Tell it one line.  One that has ended hears nothing, which [`Heard::Ended`] says.
    pub fn tell(&mut self, line: &serde_json::Value) {
        if let Some(input) = &mut self.input {
            let _ = writeln!(input, "{line}").and_then(|()| input.flush());
        }
    }

    pub fn hear(&self, patience: Duration) -> Heard {
        match self.lines.recv_timeout(patience) {
            Ok(said) => Heard::Said(said),
            Err(RecvTimeoutError::Timeout) => Heard::Nothing,
            Err(RecvTimeoutError::Disconnected) => Heard::Ended,
        }
    }

    /// Ask it to stop, and see to it that it has within `patience`.
    pub fn stop(mut self, patience: Duration) {
        self.tell(&serde_json::json!({ "stop": true }));
        self.input = None;
        self.ended(patience);
    }

    /// Its exit code and its last words, once it has ended; one that lingers is ended.
    pub fn ended(&mut self, patience: Duration) -> (Option<i32>, String) {
        let until = Instant::now() + patience;
        let code = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    self.kill();
                    break None;
                }
            }
        };
        let _ = self.drained.recv_timeout(DRAIN);
        (code, self.last_words.lock().clone())
    }

    fn kill(&mut self) {
        // One that has ended meanwhile cannot be killed, and needs no killing.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for LenderProgram {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.kill();
        }
    }
}

/// Where a line goes that is no state.
struct Notes {
    log: File,
    last_words: Arc<Mutex<String>>,
}

impl Notes {
    fn keep(&self, line: &str) {
        // A full disk must not end the program, whose pipe this empties.
        let _ = writeln!(&self.log, "{line}");
        if !line.trim().is_empty() {
            *self.last_words.lock() = one_line(line);
        }
    }
}

fn each_line(pipe: impl Read, mut act: impl FnMut(&str)) {
    let mut pipe = BufReader::new(pipe);
    let mut bytes = Vec::new();
    while matches!(pipe.read_until(b'\n', &mut bytes), Ok(read) if read > 0) {
        act(String::from_utf8_lossy(&bytes).trim_end_matches(['\r', '\n']));
        bytes.clear();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(20);

    fn program(script: &str, dir: &tempfile::TempDir) -> LenderProgram {
        let mut command = crate::process::command("sh");
        command.args(["-c", script]);
        LenderProgram::start(command, &dir.path().join("lender.log")).unwrap()
    }

    #[test]
    fn its_states_are_heard_and_the_rest_is_kept_in_its_log() {
        let dir = tempfile::tempdir().unwrap();
        let mut program = program(
            r#"echo '{"state":"connecting","jobs":0,"detail":"installing"}'
               echo '{"state":"dancing"}'
               echo '{"state":"running","jobs":2}'
               echo 'a word' >&2
               exit 7"#,
            &dir,
        );
        assert!(program.id() > 0);
        assert_eq!(
            program.hear(LONG),
            Heard::Said(Said {
                state: Doing::Connecting,
                jobs: 0,
                detail: Some("installing".into()),
                started: None,
                ended: None,
            })
        );
        assert_eq!(
            program.hear(LONG),
            Heard::Said(Said {
                state: Doing::Running,
                jobs: 2,
                detail: None,
                started: None,
                ended: None,
            })
        );
        assert_eq!(program.hear(LONG), Heard::Ended);
        assert_eq!(program.ended(LONG).0, Some(7));
        let log = std::fs::read_to_string(dir.path().join("lender.log")).unwrap();
        assert!(log.contains(r#"{"state":"dancing"}"#), "{log}");
    }

    #[test]
    fn it_hears_what_it_is_told_until_it_is_told_to_stop() {
        let dir = tempfile::tempdir().unwrap();
        let mut program = program(
            r#"while read -r line; do echo "$line" >&2; done; echo 'the end' >&2"#,
            &dir,
        );
        program.tell(&serde_json::json!({ "take": true }));
        assert_eq!(program.hear(Duration::from_millis(1)), Heard::Nothing);
        program.stop(LONG);
        // Its log is written by the thread that empties its pipe, a moment behind.
        let until = Instant::now() + LONG;
        let log = loop {
            let log = std::fs::read_to_string(dir.path().join("lender.log")).unwrap();
            if log.contains("the end") || Instant::now() > until {
                break log;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(log, "{\"take\":true}\n{\"stop\":true}\nthe end\n");
    }

    #[test]
    fn one_that_does_not_stop_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        let mut lingering = program("exec sleep 30", &dir);
        assert_eq!(lingering.ended(Duration::from_millis(30)).0, None);
        // Told something after its end: nothing happens.
        lingering.tell(&serde_json::json!({ "take": false }));

        let dropped = program("exec sleep 30", &dir);
        let id = dropped.id();
        drop(dropped);
        let stat = std::fs::read_to_string(format!("/proc/{id}/stat")).unwrap_or_default();
        assert!(!stat.contains("sleep"), "{stat}");
    }

    #[test]
    fn its_log_must_be_writable() {
        let command = crate::process::command("sh");
        assert!(LenderProgram::start(command, Path::new("/nowhere/lender.log")).is_err());
    }
}
