//! The stage a running job is in (`docs/architecture/flows.md`, "Stage progress").
//!
//! An engine says each stage its job enters ([`report`]); whoever runs the job listens for as long
//! as it runs ([`listen`]): the studio session tells the studio.  A report reaches the listener of
//! the thread it is made on, so an engine reports from the thread its dispatch was called on.

use std::cell::RefCell;

/// A stage a job entered: the `step`th of its `steps`, by the name its pipeline gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobStage {
    pub name: String,
    pub step: u32,
    pub steps: u32,
}

type Listener = Box<dyn Fn(JobStage)>;

thread_local! {
    static LISTENER: RefCell<Option<Listener>> = const { RefCell::new(None) };
}

/// Puts the listener before back when the work ends, however it ends.
struct Restore(Option<Listener>);

impl Drop for Restore {
    fn drop(&mut self) {
        LISTENER.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

/// Run `work` with `listener` hearing every stage reported on this thread.
pub fn listen<T>(listener: impl Fn(JobStage) + 'static, work: impl FnOnce() -> T) -> T {
    let before = LISTENER.with(|slot| slot.borrow_mut().replace(Box::new(listener)));
    let _restore = Restore(before);
    work()
}

/// Tell this thread's listener, if there is one, that its job entered `stage`.
pub fn report(stage: JobStage) {
    LISTENER.with(|slot| {
        if let Some(listener) = slot.borrow().as_ref() {
            listener(stage);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    fn stage(name: &str, step: u32) -> JobStage {
        JobStage {
            name: name.into(),
            step,
            steps: 3,
        }
    }

    #[test]
    fn a_listener_hears_the_stages_reported_while_its_work_runs() {
        let heard = Rc::new(RefCell::new(Vec::new()));
        let answer = listen(
            {
                let heard = heard.clone();
                move |stage| heard.borrow_mut().push(stage)
            },
            || {
                report(stage("shape", 1));
                report(stage("refine", 2));
                7
            },
        );
        assert_eq!(answer, 7);
        assert_eq!(*heard.borrow(), [stage("shape", 1), stage("refine", 2)]);
    }

    #[test]
    fn a_report_without_a_listener_is_dropped() {
        report(stage("shape", 1));
        let heard = Rc::new(RefCell::new(Vec::new()));
        listen(
            {
                let heard = heard.clone();
                move |stage| heard.borrow_mut().push(stage)
            },
            || {},
        );
        report(stage("texture", 3));
        assert!(heard.borrow().is_empty());
    }

    #[test]
    fn the_listener_before_is_put_back_even_when_the_work_panics() {
        let outer = Rc::new(RefCell::new(Vec::new()));
        listen(
            {
                let outer = outer.clone();
                move |stage| outer.borrow_mut().push(stage)
            },
            || {
                let inner = std::panic::catch_unwind(|| listen(|_| {}, || panic!("the job broke")));
                assert!(inner.is_err());
                report(stage("texture", 3));
            },
        );
        assert_eq!(*outer.borrow(), [stage("texture", 3)]);
    }
}
