//! How a failure reads to the people who mend it: the step that failed, then every cause under it.
//! The studio shows this text on the job (`docs/architecture/flows.md`).

/// The step that failed and its causes, outermost first, joined by `: `.  A cause already quoted by
/// the layer above it (a `thiserror` type that prints its source) is said once.
pub fn whole_cause(error: &anyhow::Error) -> String {
    let mut said: Vec<String> = Vec::new();
    for cause in error.chain() {
        let text = cause.to_string();
        if !said.last().is_some_and(|above| above.contains(&text)) {
            said.push(text);
        }
    }
    said.join(": ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    #[test]
    fn a_failure_names_the_step_and_what_stopped_it() {
        let error = anyhow!("acemusic exited exit 1: nvidia-smi did not answer")
            .context("preparing ACE Music's Python environment (acemusic setup)");
        assert_eq!(
            whole_cause(&error),
            "preparing ACE Music's Python environment (acemusic setup): \
             acemusic exited exit 1: nvidia-smi did not answer"
        );
    }

    #[test]
    fn a_failure_without_a_cause_reads_as_it_is() {
        assert_eq!(whole_cause(&anyhow!("network timeout")), "network timeout");
    }

    #[derive(Debug, thiserror::Error)]
    #[error("starting the runner failed: {0}")]
    struct QuotesItsSource(#[source] std::io::Error);

    #[test]
    fn a_cause_the_layer_above_quotes_is_said_once() {
        let error = anyhow::Error::from(QuotesItsSource(std::io::Error::other("no such program")))
            .context("making a song");
        assert_eq!(
            whole_cause(&error),
            "making a song: starting the runner failed: no such program"
        );
    }
}
