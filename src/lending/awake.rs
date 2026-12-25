//! Keeps this computer from going to sleep by itself while it lends: asleep it lends nothing, and
//! the main does not wake it.
//!
//! Rule: docs/runtime/lend-to-spinner.md, "Awake".

use std::time::{Duration, Instant};

use super::TRACE_TARGET;

/// How lending stands, for whether to stay awake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stand {
    /// The main can give it jobs, or it runs one.
    Lends,
    /// It means to lend, and cannot at the moment.
    Tries,
    /// Somebody wants it otherwise, or has something to do first.
    Rests,
}

/// Asks the operating system to stay awake (`true`), or no longer (`false`).
type Ask = Box<dyn FnMut(bool) -> Result<(), String> + Send>;

pub struct Awake {
    ask: Ask,
    /// What was asked last.
    stays: bool,
    /// When it lent last, or began to try.
    lent_at: Option<Instant>,
}

impl Awake {
    pub fn asking(ask: impl FnMut(bool) -> Result<(), String> + Send + 'static) -> Self {
        Self {
            ask: Box::new(ask),
            stays: false,
            lent_at: None,
        }
    }

    /// What is asked holds for the calling thread, and ends with it.
    pub fn of_this_computer() -> Self {
        Self::asking(ask_this_computer)
    }

    /// Take in how lending stands now.  One that only tries stays awake for `patience`.
    pub fn look(&mut self, stand: Stand, patience: Duration) {
        let now = Instant::now();
        self.lent_at = match stand {
            Stand::Lends => Some(now),
            Stand::Tries => self.lent_at.or(Some(now)),
            Stand::Rests => None,
        };
        let stays = self.lent_at.is_some_and(|at| now - at < patience);
        if stays == self.stays {
            return;
        }
        // Said once, also when it is refused: it is looked at every second.
        self.stays = stays;
        match (self.ask)(stays) {
            Ok(()) => {
                tracing::info!(target: TRACE_TARGET, op = "lending", step = "awake", stays, "whether this computer stays awake changed")
            }
            Err(why) => {
                tracing::warn!(target: TRACE_TARGET, op = "lending", step = "awake", stays, error = %why, "this computer could not be asked to stay awake, or no longer")
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn ask_this_computer(stay: bool) -> Result<(), String> {
    set_execution_state(stay).map(|_| ())
}

/// Answers what was asked before.
#[cfg(target_os = "windows")]
fn set_execution_state(stay: bool) -> Result<u32, String> {
    use windows_sys::Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
    };
    let state = match stay {
        true => ES_CONTINUOUS | ES_SYSTEM_REQUIRED,
        false => ES_CONTINUOUS,
    };
    // SAFETY: it takes flags and nothing else.
    match unsafe { SetThreadExecutionState(state) } {
        0 => Err(std::io::Error::last_os_error().to_string()),
        before => Ok(before),
    }
}

/// Only Windows computers lend; elsewhere the keeper runs with stand-ins alone.
#[cfg(not(target_os = "windows"))]
fn ask_this_computer(_stay: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const LONG: Duration = Duration::from_secs(3_600);

    fn asked(looks: &[(Stand, Duration)], answer: Result<(), String>) -> Vec<bool> {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&asked);
        let mut awake = Awake::asking(move |stay| {
            heard.lock().unwrap().push(stay);
            answer.clone()
        });
        for (stand, patience) in looks {
            awake.look(*stand, *patience);
        }
        let asked = asked.lock().unwrap();
        asked.clone()
    }

    #[test]
    fn it_asks_once_for_as_long_as_it_lends() {
        use Stand::{Lends, Rests, Tries};
        let looks = [Rests, Lends, Lends, Tries, Lends, Rests, Rests, Tries].map(|s| (s, LONG));
        assert_eq!(asked(&looks, Ok(())), [true, false, true]);
    }

    #[test]
    fn it_gives_up_on_a_main_that_stays_away() {
        let looks = [
            (Stand::Tries, LONG),
            (Stand::Tries, Duration::ZERO),
            (Stand::Tries, Duration::ZERO),
        ];
        assert_eq!(asked(&looks, Ok(())), [true, false]);
    }

    #[test]
    fn a_refusal_is_not_asked_again_every_second() {
        let looks = [(Stand::Lends, LONG); 3];
        assert_eq!(asked(&looks, Err("no".into())), [true]);
    }

    #[test]
    fn this_computer_can_be_asked() {
        assert_eq!(ask_this_computer(true), Ok(()));
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
            let before = set_execution_state(false);
            assert_eq!(before, Ok(ES_CONTINUOUS | ES_SYSTEM_REQUIRED));
            assert_eq!(set_execution_state(false), Ok(ES_CONTINUOUS));
        }
        assert_eq!(ask_this_computer(false), Ok(()));
        Awake::of_this_computer().look(Stand::Rests, LONG);
    }
}
