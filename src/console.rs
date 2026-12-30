//! The console window Windows opens beside a console program that is started without one, such as
//! the tray UI by its login entry.  From Windows 11 24H2 on, the manifest (`build.rs`) keeps it from
//! opening.  An older Windows opens it, and [`leave_own`] closes it.
//! Rule: docs/runtime/daemon-and-tray.md, "The tray UI never shows a terminal".

use std::io::IsTerminal as _;

use windows_sys::Win32::System::Console::{
    FreeConsole, GetConsoleProcessList, SetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
    STD_OUTPUT_HANDLE,
};

/// Leave this process's console when no other process holds it, which closes its window.  A
/// shell's console is kept: the shell holds it too.  Answers whether a console was left.
pub fn leave_own() -> bool {
    let mut pids = [0u32; 2];
    // SAFETY: `pids` has room for the number of ids that is passed.
    let holders = unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) };
    if holders != 1 {
        return false;
    }
    // Asked while the console is there: only the handles that lead to it go with it.
    let to_the_console = [
        (STD_INPUT_HANDLE, std::io::stdin().is_terminal()),
        (STD_OUTPUT_HANDLE, std::io::stdout().is_terminal()),
        (STD_ERROR_HANDLE, std::io::stderr().is_terminal()),
    ];
    // SAFETY: it takes no pointers.
    if unsafe { FreeConsole() } == 0 {
        return false;
    }
    for (stream, _) in to_the_console.iter().filter(|(_, console)| *console) {
        // A handle that is closed may be given to the next file, which then got our output.
        // SAFETY: a null handle is what a process without a console has; std writes nowhere then.
        unsafe { SetStdHandle(*stream, std::ptr::null_mut()) };
    }
    true
}
