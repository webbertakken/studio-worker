//! What the worker keeps warm between jobs, as admission, pause and shutdown see it
//! (docs/runtime/model-lifecycle.md#warm-models): the warm image server (`sd_server`), the warm
//! music service (`acemusic::service`) and the warm judge (`torch::warm`).  Each is made on first use; until then it holds nothing.

/// What admission needs of a warm model.
pub trait WarmHold: Send + Sync {
    /// Whether `model` is the warm model now.
    fn holds(&self, model: &str) -> bool;
    /// Stop it, if it runs.  Whether one was stopped.  Waits for a job using it to end.
    fn evict(&self, reason: &str) -> bool;
    /// Stop it, if it runs and no job uses it now; never waits.  Whether one was stopped.  A busy
    /// warm model keeps its memory, which admission then measures as in use.
    fn evict_idle(&self, reason: &str) -> bool;
}

/// Every process-wide warm model: nothing until one was ever started.
pub struct StartedWarm;

impl WarmHold for StartedWarm {
    fn holds(&self, model: &str) -> bool {
        super::sd_server::started().is_some_and(|servers| servers.holds(model))
            || super::acemusic::service::started().is_some_and(|service| service.holds(model))
            || super::torch::warm::started().is_some_and(|runner| runner.holds(model))
    }
    fn evict(&self, reason: &str) -> bool {
        evict_started(reason)
    }
    fn evict_idle(&self, reason: &str) -> bool {
        let image = super::sd_server::started().is_some_and(|servers| servers.evict_idle(reason));
        let music =
            super::acemusic::service::started().is_some_and(|service| service.evict_idle(reason));
        let judge = super::torch::warm::started().is_some_and(|runner| runner.evict_idle(reason));
        image || music || judge
    }
}

/// Stop every warm model that was ever started (a pause, active presence, shutdown, admission).
/// Whether any was stopped.
pub fn evict_started(reason: &str) -> bool {
    let image = super::sd_server::started().is_some_and(|servers| servers.evict(reason));
    let music = super::acemusic::service::started().is_some_and(|service| service.evict(reason));
    let judge = super::torch::warm::started().is_some_and(|runner| runner.evict(reason));
    image || music || judge
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_started_means_nothing_to_evict() {
        // The process-wide instances are only made on first use, which no unit test does.
        assert!(!evict_started("paused"));
        assert!(!StartedWarm.holds("flux"));
        assert!(!StartedWarm.evict("paused"));
        assert!(!StartedWarm.evict_idle("admission"));
    }
}
