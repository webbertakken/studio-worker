//! Reads the computer while somebody looks, and rests otherwise: asking the graphics card starts
//! a program each time, and the window spends most of its life in the tray.

use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use super::machine::Readings;

/// What reads the computer.
pub trait Look: Send + 'static {
    /// The first reading follows after [`Timing::first`]: start counting.
    fn begin(&mut self);
    fn read(&mut self) -> Readings;
}

/// How often it looks.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// From the first frame to the first reading, over which the processor is measured.
    /// Safe range 0.2..=1 s: the operating systems count no finer.
    pub first: Duration,
    /// From one reading to the next.  Safe range 1..=10 s.
    pub between: Duration,
    /// Without a frame for this long nobody looks.  Safe range 1..=30 s: longer than the window
    /// waits between two frames.
    pub rest_after: Duration,
    /// A reading older than this is not shown.  Safe range 5..=60 s: longer than `between`.
    pub stale_after: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            first: Duration::from_millis(250),
            between: Duration::from_secs(2),
            rest_after: Duration::from_secs(3),
            stale_after: Duration::from_secs(10),
        }
    }
}

/// The latest readings, kept fresh by a thread of their own.  It ends with this.
pub struct Watch(Arc<Shared>);

struct Shared {
    timing: Timing,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    drawn_at: Option<Instant>,
    latest: Option<(Instant, Readings)>,
    ends: bool,
}

impl Watch {
    pub fn start(look: impl Look, timing: Timing) -> Self {
        let shared = Arc::new(Shared {
            timing,
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        let mine = Arc::clone(&shared);
        let started = std::thread::Builder::new()
            .name("meters".into())
            .spawn(move || mine.keep_fresh(look));
        if let Err(e) = started {
            tracing::warn!(target: "studio_worker::ui::meters", op = "meters", error = %e, "the meters stay empty: their thread did not start");
        }
        Self(shared)
    }

    /// The window is drawn: somebody looks.  Answers the latest readings, if there are any.
    pub fn look(&self) -> Option<Readings> {
        let mut state = self.0.state.lock();
        if state.drawn_at.replace(Instant::now()).is_none() {
            self.0.changed.notify_all();
        }
        let fresh = |(at, _): &&(Instant, Readings)| at.elapsed() < self.0.timing.stale_after;
        let latest = state.latest.as_ref().filter(fresh);
        latest.map(|(_, readings)| readings.clone())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.state.lock().ends = true;
        self.0.changed.notify_all();
    }
}

impl Shared {
    fn keep_fresh(&self, mut look: impl Look) {
        while self.rest_until_somebody_looks() {
            look.begin();
            let mut pause = self.timing.first;
            while self.is_looked_at_after(pause) {
                let readings = look.read();
                self.state.lock().latest = Some((Instant::now(), readings));
                pause = self.timing.between;
            }
        }
    }

    /// Whether somebody does; not when it ends.
    fn rest_until_somebody_looks(&self) -> bool {
        let mut state = self.state.lock();
        (state.drawn_at, state.latest) = (None, None);
        while !state.ends && state.drawn_at.is_none() {
            self.changed.wait(&mut state);
        }
        !state.ends
    }

    /// Wait for `pause`.  Whether somebody still looks then.
    fn is_looked_at_after(&self, pause: Duration) -> bool {
        let until = Instant::now() + pause;
        let mut state = self.state.lock();
        while !state.ends && !self.changed.wait_until(&mut state, until).timed_out() {}
        let looked = |at: Instant| at.elapsed() < self.timing.rest_after;
        !state.ends && state.drawn_at.is_some_and(looked)
    }
}

#[cfg(test)]
impl Watch {
    /// One that reads nothing and answers `readings`.
    pub fn that_says(readings: Readings) -> Self {
        let state = State {
            latest: Some((Instant::now(), readings)),
            ..State::default()
        };
        Self(Arc::new(Shared {
            timing: Timing::default(),
            state: Mutex::new(state),
            changed: Condvar::new(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    const LONG: Duration = Duration::from_secs(3_600);
    const FAST: Timing = Timing {
        first: Duration::from_millis(1),
        between: Duration::from_millis(1),
        rest_after: LONG,
        stale_after: LONG,
    };

    /// Counts how often it began and how often it read; the readings carry that second count.
    #[derive(Clone, Default)]
    struct Counting {
        begun: Arc<AtomicU32>,
        read: Arc<AtomicU32>,
        /// Held by a test to make a reading last.
        busy: Arc<Mutex<()>>,
    }

    impl Look for Counting {
        fn begin(&mut self) {
            self.begun.fetch_add(1, Ordering::SeqCst);
        }

        fn read(&mut self) -> Readings {
            let _held = self.busy.lock();
            Readings {
                threads: self.read.fetch_add(1, Ordering::SeqCst) as usize + 1,
                ..Readings::default()
            }
        }
    }

    impl Counting {
        fn times_read(&self) -> u32 {
            self.read.load(Ordering::SeqCst)
        }
    }

    #[track_caller]
    fn until(what: &str, holds: impl Fn() -> bool) {
        let deadline = Instant::now() + crate::test_support::PATIENCE;
        while !holds() {
            assert!(Instant::now() < deadline, "never {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn it_reads_on_while_the_window_is_drawn() {
        let counting = Counting::default();
        let watch = Watch::start(counting.clone(), FAST);
        assert_eq!(watch.look(), None, "nothing is known at the first frame");
        until("a third reading", || {
            watch.look().is_some_and(|readings| readings.threads >= 3)
        });
        assert_eq!(counting.begun.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn it_reads_nothing_before_the_window_is_drawn() {
        let counting = Counting::default();
        let watch = Watch::start(counting.clone(), FAST);
        drop(watch);
        until("over", || Arc::strong_count(&counting.read) == 1);
        assert_eq!(counting.times_read(), 0);
    }

    #[test]
    fn it_rests_once_nobody_looks_and_begins_anew() {
        let counting = Counting::default();
        let rest_after = Duration::from_millis(30);
        let watch = Watch::start(counting.clone(), Timing { rest_after, ..FAST });
        until("read", || {
            watch.look();
            counting.times_read() > 0
        });
        // Nobody looks now.  At rest it holds no reading.
        until("at rest", || {
            let state = watch.0.state.lock();
            state.latest.is_none() && state.drawn_at.is_none()
        });
        let read = counting.times_read();
        assert_eq!(watch.look(), None, "what it knew is too old to show");
        until("read again", || {
            watch.look();
            counting.times_read() > read
        });
        assert!(counting.begun.load(Ordering::SeqCst) >= 2);
    }

    #[test]
    fn a_reading_that_hangs_leaves_no_old_number_on_the_screen() {
        let counting = Counting::default();
        let stale_after = Duration::from_millis(40);
        let watch = Watch::start(
            counting.clone(),
            Timing {
                stale_after,
                ..FAST
            },
        );
        until("known", || watch.look().is_some());
        let held = counting.busy.lock();
        until("unknown", || watch.look().is_none());
        drop(held);
        until("known again", || watch.look().is_some());
    }

    #[test]
    fn its_thread_ends_with_it() {
        let counting = Counting::default();
        let slow = Timing {
            between: LONG,
            ..FAST
        };
        let watch = Watch::start(counting.clone(), slow);
        until("read", || watch.look().is_some());
        drop(watch);
        until("over", || Arc::strong_count(&counting.read) == 1);
    }
}
