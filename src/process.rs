//! Child processes.
//!
//! The daemon and the tray run without a console on Windows (the daemon is started detached, the
//! tray from the login entry). A console program they start, `nvidia-smi`, `powershell`, `sd-cli`
//! or `schtasks`, then opens a console window of its own in front of the player. Every child is
//! therefore built here: [`command`] for a helper the worker waits on, [`detached`] for a process
//! that outlives the worker. `clippy.toml` refuses `std::process::Command::new` anywhere else.
//! Rule: docs/runtime/daemon-and-tray.md, "Child processes never show a window".
//!
//! A program stuck in a GPU driver never ends, and takes no signal either. So the worker waits for
//! none without a limit: [`output`] and [`run`] take a patience, and [`kill`] goes on without a
//! program that does not go. `clippy.toml` refuses `Command::output` and `Command::status`.
//! Rule: docs/runtime/daemon-and-tray.md, "A program that hangs never holds the worker".

pub mod stream;

use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// `CREATE_NO_WINDOW`: a console program runs without a console window.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// `DETACHED_PROCESS`: the child gets no console at all, not even its parent's.
pub const DETACHED_PROCESS: u32 = 0x0000_0008;
/// `CREATE_NEW_PROCESS_GROUP`: the child leaves the parent's group, so it outlives it.
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// How long a program that answers one question (`nvidia-smi`, `systemctl`, a `--version`) may take.
/// A machine that is still starting is slow; a hung driver never answers.  Safe range 10..=120 s.
pub const QUESTION: Duration = Duration::from_secs(60);
/// How long a killed program may take to be gone.  Safe range 1..=30 s.
const KILL_GRACE: Duration = Duration::from_secs(5);
/// How often a program that is about to end is looked at.
const POLL: Duration = Duration::from_millis(10);

/// How a child relates to the worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch {
    /// A helper the worker runs and reads: hidden, in the worker's process group.
    Background,
    /// A process that outlives the worker (the daemon, the tray, an updated binary): hidden, in
    /// a process group of its own.
    Detached,
}

impl Launch {
    /// The Windows process creation flags for this launch.
    pub const fn windows_creation_flags(self) -> u32 {
        match self {
            Launch::Background => CREATE_NO_WINDOW,
            Launch::Detached => DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW,
        }
    }
}

/// A helper process that never shows a console window.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    build(program.as_ref(), Launch::Background)
}

/// A process that outlives the worker, in its own process group, without a console window.
pub fn detached(program: impl AsRef<OsStr>) -> Command {
    build(program.as_ref(), Launch::Detached)
}

/// Wait for `child` on a thread of its own, so a detached child that exits before the worker
/// leaves no zombie behind; `on_exit` says how it ended.
pub fn reap_in_background(
    mut child: Child,
    on_exit: impl FnOnce(std::io::Result<ExitStatus>) + Send + 'static,
) {
    #[allow(clippy::disallowed_methods)] // It waits on a thread of its own, which holds up nobody.
    std::thread::spawn(move || on_exit(child.wait()));
}

/// Run `command` to its end and answer what it said.  An error says what it said, or how it
/// ended when it said nothing.
pub fn run(command: Command, patience: Duration) -> Result<String, String> {
    let name = name_of(&command);
    let child = start(command).map_err(|e| format!("{name} cannot be started: {e}"))?;
    let Output {
        status,
        stdout,
        stderr,
    } = finish(child, &name, patience).map_err(|e| e.to_string())?;
    let words = text_of(&stdout) + &text_of(&stderr);
    if status.success() {
        Ok(words)
    } else if words.trim().is_empty() {
        Err(format!("{name}: {status}"))
    } else {
        Err(one_line(&words))
    }
}

/// Run `command` to its end and answer its output, as `Command::output` does.  One that has not
/// ended within `patience` is killed, and the error is `TimedOut`.
pub fn output(command: Command, patience: Duration) -> std::io::Result<Output> {
    let name = name_of(&command);
    finish(start(command)?, &name, patience)
}

fn name_of(command: &Command) -> String {
    Path::new(command.get_program())
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn start(mut command: Command) -> std::io::Result<Child> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}

fn finish(mut child: Child, name: &str, patience: Duration) -> std::io::Result<Output> {
    let until = Instant::now() + patience;
    let left = || until.saturating_duration_since(Instant::now());
    let (stdout, stderr) = (listen(child.stdout.take()), listen(child.stderr.take()));
    let said = stdout
        .recv_timeout(left())
        .and_then(|stdout| Ok((stdout, stderr.recv_timeout(left())?)));
    // Both ends of it closed: it has ended, or is about to.
    if let Ok((stdout, stderr)) = said {
        if let Some(status) = ended_within(&mut child, left()) {
            return Ok(Output {
                status,
                stdout,
                stderr,
            });
        }
    }
    kill(&mut child);
    Err(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!("{name} did not end within {} s", patience.as_secs()),
    ))
}

/// Everything `pipe` says, once it closes.
fn listen(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (said, heard) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = said.send(bytes);
    });
    heard
}

/// Kill `child` and answer how it ended.  `None` for one that is not gone after [`KILL_GRACE`]: it is
/// stuck in the system, such as in a GPU driver, and the worker goes on without it.
pub fn kill(child: &mut Child) -> Option<ExitStatus> {
    // One that has ended meanwhile cannot be killed, and needs no killing.
    let _ = child.kill();
    let ended = ended_within(child, KILL_GRACE);
    if ended.is_none() {
        tracing::warn!(
            target: "studio_worker::process",
            op = "kill",
            pid = child.id(),
            grace_s = KILL_GRACE.as_secs(),
            "a killed program is not gone: it is stuck in the system; going on without it"
        );
    }
    ended
}

/// How `child` ended, if it does within `patience`.
pub fn ended_within(child: &mut Child, patience: Duration) -> Option<ExitStatus> {
    let until = Instant::now() + patience;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < until => std::thread::sleep(POLL),
            _ => return None,
        }
    }
}

/// What a program wrote: UTF-8, or the UTF-16 of an old `wsl`.
fn text_of(bytes: &[u8]) -> String {
    let zeros = bytes.iter().filter(|byte| **byte == 0).count();
    if zeros * 4 < bytes.len() || zeros == 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let units: Vec<u16> = bytes
        .as_chunks()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16_lossy(&units)
}

/// `text` on one line, and no longer than a person reads.
pub fn one_line(text: &str) -> String {
    const MOST: usize = 300;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}\u{2026}", &line[..end]),
        None => line,
    }
}

#[allow(clippy::disallowed_methods)] // The one place a `Command` is made.
fn build(program: &OsStr, launch: Launch) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(launch.windows_creation_flags());
    }
    #[cfg(unix)]
    if launch == Launch::Detached {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helper_never_opens_a_console_window() {
        assert_eq!(
            Launch::Background.windows_creation_flags(),
            CREATE_NO_WINDOW
        );
    }

    #[test]
    fn a_detached_process_has_no_console_and_its_own_group() {
        let flags = Launch::Detached.windows_creation_flags();
        assert_eq!(flags & CREATE_NO_WINDOW, CREATE_NO_WINDOW);
        assert_eq!(flags & DETACHED_PROCESS, DETACHED_PROCESS);
        assert_eq!(flags & CREATE_NEW_PROCESS_GROUP, CREATE_NEW_PROCESS_GROUP);
    }

    #[test]
    fn clippy_refuses_a_raw_spawn_anywhere_else() {
        let config = include_str!("../clippy.toml");
        assert!(config.contains("disallowed-methods"));
        assert!(config.contains("path = \"std::process::Command::new\""));
    }

    #[test]
    fn command_runs_the_named_program() {
        let cmd = command("nvidia-smi");
        assert_eq!(cmd.get_program(), "nvidia-smi");
    }

    #[cfg(unix)]
    #[test]
    fn a_helper_runs_and_reports_its_output() {
        let output = output(shell("echo hidden"), PATIENCE).unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"hidden\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_reaped_child_reports_how_it_ended_and_leaves_no_zombie() {
        let child = detached("sh").args(["-c", "exit 3"]).spawn().unwrap();
        let pid = child.id();
        let (tx, rx) = std::sync::mpsc::channel();
        reap_in_background(child, move |status| {
            tx.send(status.unwrap().code()).unwrap()
        });
        let code = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(code, Some(3));
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        assert!(!stat.contains(") Z "), "a zombie is left: {stat}");
    }

    #[cfg(unix)]
    #[test]
    fn a_detached_process_leads_its_own_group() {
        let mut leader = detached("sh");
        leader.args(["-c", "ps -o pgid= -p $$; echo $$"]);
        let output = output(leader, PATIENCE).unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        let mut lines = text.lines().map(str::trim);
        let group = lines.next().unwrap();
        let pid = lines.next().unwrap();
        assert_eq!(group, pid);
    }

    const PATIENCE: Duration = Duration::from_secs(60);

    #[test]
    fn what_wsl_says_is_read_in_utf_8_and_in_utf_16() {
        let utf_16: Vec<u8> = "Ubuntu\r\nSpinner-Lender\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(text_of(&utf_16), "Ubuntu\r\nSpinner-Lender\r\n");
        assert_eq!(text_of("Geïnstalleerd".as_bytes()), "Geïnstalleerd");
        assert_eq!(text_of(b""), "");
    }

    #[test]
    fn a_long_story_is_told_in_one_line() {
        assert_eq!(
            one_line("  Not enabled.\r\n\r\nError code: X\n"),
            "Not enabled. Error code: X"
        );
        let told = one_line(&"é".repeat(400));
        assert_eq!(told.chars().count(), 301);
        assert!(told.ends_with('\u{2026}'));
    }

    #[test]
    fn a_program_that_is_not_there_is_named() {
        let command = crate::process::command("no-such-program-of-windows");
        let why = run(command, PATIENCE).unwrap_err();
        assert!(
            why.starts_with("no-such-program-of-windows cannot be started"),
            "{why}"
        );
    }

    #[cfg(unix)]
    fn shell(script: &str) -> Command {
        let mut command = crate::process::command("sh");
        command.args(["-c", script]);
        command
    }

    #[cfg(unix)]
    #[test]
    fn an_error_says_what_the_program_said_or_how_it_ended() {
        assert_eq!(run(shell("echo fine"), PATIENCE), Ok("fine\n".into()));
        assert_eq!(
            run(shell("echo no; echo way >&2; exit 4"), PATIENCE).map_err(|why| {
                let mut words: Vec<_> = why.split(' ').map(String::from).collect();
                words.sort();
                words
            }),
            Err(vec!["no".into(), "way".into()])
        );
        assert_eq!(
            run(shell("exit 4"), PATIENCE),
            Err("sh: exit status: 4".into())
        );
    }

    #[cfg(unix)]
    #[test]
    fn output_keeps_both_pipes_apart_and_how_it_ended() {
        let output = output(shell("echo fine; echo odd >&2; exit 4"), PATIENCE).unwrap();
        assert_eq!(output.stdout, b"fine\n");
        assert_eq!(output.stderr, b"odd\n");
        assert_eq!(output.status.code(), Some(4));
    }

    #[cfg(unix)]
    #[test]
    fn output_reads_nothing_from_the_worker_s_own_input() {
        let output = output(shell("cat; echo ended"), PATIENCE).unwrap();
        assert_eq!(output.stdout, b"ended\n");
    }

    #[test]
    fn output_says_that_a_program_is_not_there() {
        let missing = output(command("no-such-program-of-windows"), PATIENCE).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_past_its_patience_is_killed_and_named() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("pid");
        let script = format!("echo $$ > {}; exec sleep 30", own.display());
        let started = Instant::now();
        let late = output(shell(&script), Duration::from_millis(500)).unwrap_err();
        assert_eq!(late.kind(), std::io::ErrorKind::TimedOut);
        assert!(
            late.to_string().starts_with("sh did not end within"),
            "{late}"
        );
        assert!(started.elapsed() < Duration::from_secs(20));
        let pid = std::fs::read_to_string(own).unwrap();
        assert!(
            !Path::new(&format!("/proc/{}", pid.trim())).exists(),
            "it still runs"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_does_not_go_is_waited_for_no_longer_than_asked() {
        let mut child = command("sleep").arg("30").spawn().unwrap();
        let started = Instant::now();
        assert!(ended_within(&mut child, Duration::from_millis(50)).is_none());
        assert!(started.elapsed() < Duration::from_secs(20));
        let status = kill(&mut child).expect("it goes at once");
        assert!(!status.success());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_ended_before_the_kill_keeps_its_own_end() {
        let mut child = shell("exit 3").spawn().unwrap();
        ended_within(&mut child, PATIENCE).expect("it ends by itself");
        assert_eq!(kill(&mut child).and_then(|status| status.code()), Some(3));
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_does_not_end_is_ended() {
        let started = Instant::now();
        let why = run(shell("exec sleep 30"), Duration::from_millis(50)).unwrap_err();
        assert!(why.contains("did not end"), "{why}");
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
