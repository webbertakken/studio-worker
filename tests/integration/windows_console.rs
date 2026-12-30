//! No terminal window opens beside the worker on Windows (`docs/runtime/daemon-and-tray.md`, "The
//! tray UI never shows a terminal").  The login entry is started by Explorer, which has no console;
//! each probe below runs in a process without one too, as this suite's own may have one.

#![allow(clippy::disallowed_methods)] // A start that hides no console is what is looked at.

use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use studio_worker::process::{output, DETACHED_PROCESS};
use windows_sys::Win32::System::Console::{
    AllocConsole, AttachConsole, FreeConsole, GetConsoleProcessList,
};

/// The first Windows that reads `consoleAllocationPolicy` (Windows 11 24H2, Server 2025).
const FIRST_BUILD_WITH_THE_POLICY: u32 = 26100;

fn windows_build() -> u32 {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|key| key.get_value::<String, _>("CurrentBuildNumber"))
        .unwrap()
        .parse()
        .unwrap()
}

/// Run the ignored test `probe` of this module in a process without a console.
fn without_a_console(probe: &str) {
    let mut suite = Command::new(std::env::current_exe().unwrap());
    suite
        .args(["--ignored", "--exact", "--nocapture"])
        .arg(format!("windows_console::{probe}"))
        .creation_flags(DETACHED_PROCESS);
    let ran = output(suite, Duration::from_secs(120)).unwrap();
    let said = String::from_utf8_lossy(&ran.stdout) + String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "{said}");
    assert!(said.contains("1 passed"), "{probe} did not run: {said}");
}

/// Wait for the first line `child` says: it has started then, and joined its console.
fn first_line(child: &mut Child) {
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(!line.is_empty(), "the program ended without a word");
}

/// Whether `program` gets a console when a process without one starts it.  It is asked once the
/// program has answered `line`, so its start is over.
fn gets_a_console(program: &mut Command, line: &str) -> bool {
    let mut child = program
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{line}").unwrap();
    first_line(&mut child);
    let attached = unsafe { AttachConsole(child.id()) } != 0;
    if attached {
        unsafe { FreeConsole() };
    }
    drop(stdin);
    studio_worker::process::kill(&mut child);
    attached
}

/// How many processes hold this process's console; 0 without one.
fn console_holders() -> u32 {
    let mut pids = [0u32; 8];
    unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) }
}

#[test]
fn windows_opens_no_terminal_for_the_worker() {
    let build = windows_build();
    if build < FIRST_BUILD_WITH_THE_POLICY {
        eprintln!("Windows build {build} does not read the policy; nothing to see here");
        return;
    }
    without_a_console("probe_the_worker_beside_a_plain_console_program");
}

#[test]
#[ignore = "run by windows_opens_no_terminal_for_the_worker"]
fn probe_the_worker_beside_a_plain_console_program() {
    assert!(
        gets_a_console(Command::new("cmd.exe").arg("/q"), "echo ready"),
        "a plain console program gets a console, or this probe sees nothing"
    );
    let mut worker = Command::new(env!("CARGO_BIN_EXE_studio-worker"));
    assert!(!gets_a_console(worker.arg("llama-serve"), "not a request"));
}

#[test]
fn a_console_of_its_own_is_left_and_a_shared_one_is_kept() {
    without_a_console("probe_leaving_a_console");
}

#[test]
#[ignore = "run by a_console_of_its_own_is_left_and_a_shared_one_is_kept"]
fn probe_leaving_a_console() {
    use studio_worker::console::leave_own;
    assert!(!leave_own(), "there is none to leave");

    assert_ne!(unsafe { AllocConsole() }, 0);
    assert_eq!(console_holders(), 1);
    assert!(leave_own());
    assert_eq!(console_holders(), 0);

    assert_ne!(unsafe { AllocConsole() }, 0);
    let mut shell = Command::new("cmd.exe")
        .arg("/q")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    first_line(&mut shell);
    assert_eq!(console_holders(), 2);
    assert!(!leave_own(), "a shell reads along in this one");
    assert_eq!(console_holders(), 2);
    studio_worker::process::kill(&mut shell);
}
