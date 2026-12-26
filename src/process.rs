//! Child processes.
//!
//! The daemon and the tray run without a console on Windows (the daemon is started detached, the
//! tray from the login entry). A console program they start, `nvidia-smi`, `powershell`, `sd-cli`
//! or `schtasks`, then opens a console window of its own in front of the player. Every child is
//! therefore built here: [`command`] for a helper the worker waits on, [`detached`] for a process
//! that outlives the worker. `clippy.toml` refuses `std::process::Command::new` anywhere else.
//! Rule: docs/runtime/daemon-and-tray.md, "Child processes never show a window".

use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// `CREATE_NO_WINDOW`: a console program runs without a console window.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// `DETACHED_PROCESS`: the child gets no console at all, not even its parent's.
pub const DETACHED_PROCESS: u32 = 0x0000_0008;
/// `CREATE_NEW_PROCESS_GROUP`: the child leaves the parent's group, so it outlives it.
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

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
    std::thread::spawn(move || on_exit(child.wait()));
}

/// Run `command` to its end and answer what it said.  An error says what it said, or how it
/// ended when it said nothing.
pub fn run(mut command: Command, patience: Duration) -> Result<String, String> {
    let name = Path::new(command.get_program())
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{name} cannot be started: {e}"))?;
    let (said, heard) = mpsc::channel();
    listen(child.stdout.take(), said.clone());
    listen(child.stderr.take(), said);
    let until = Instant::now() + patience;
    let mut words = String::new();
    // Both ends of it closed: it has ended, or is about to.
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        match heard.recv_timeout(left) {
            Ok(bytes) => words.push_str(&text_of(&bytes)),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return match child.wait() {
                    Ok(status) if status.success() => Ok(words),
                    Ok(status) if words.trim().is_empty() => Err(format!("{name}: {status}")),
                    Ok(_) => Err(one_line(&words)),
                    Err(e) => Err(format!("{name}: {e}")),
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => break,
        }
    }
    give_up(&mut child);
    Err(format!(
        "{name} did not end within {} s",
        patience.as_secs()
    ))
}

fn listen(pipe: Option<impl Read + Send + 'static>, said: mpsc::Sender<Vec<u8>>) {
    let Some(mut pipe) = pipe else { return };
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = said.send(bytes);
    });
}

fn give_up(child: &mut Child) {
    // One that has ended meanwhile cannot be killed, and needs no killing.
    let _ = child.kill();
    let _ = child.wait();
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
        let output = command("sh").args(["-c", "echo hidden"]).output().unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hidden");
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
        let output = detached("sh")
            .args(["-c", "ps -o pgid= -p $$; echo $$"])
            .output()
            .unwrap();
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
    fn a_program_that_does_not_end_is_ended() {
        let started = Instant::now();
        let why = run(shell("exec sleep 30"), Duration::from_millis(50)).unwrap_err();
        assert!(why.contains("did not end"), "{why}");
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
