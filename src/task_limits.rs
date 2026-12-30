//! The most a task may ask for, whoever queued it (`docs/runtime/job-inputs.md`, "The most a task
//! may ask").
//!
//! An engine reserves memory by its task's numbers, and an allocation that fails ends the whole
//! program with every other job.  So a task is held to these before an engine sees it.  How long a
//! sound or a song may last depends on its model: `crate::sound::check`, `crate::music::check`.

use crate::types::Task;

/// Longest side of a picture or a video, in pixels: an 8K picture fits.  Safe range 4096..=16384.
pub const MAX_SIDE: u32 = 8_192;

/// Longest video, in seconds.  Safe range 1..=600.
pub const MAX_VIDEO_SECONDS: f32 = 60.0;

/// Most characters said in one speech task: about a quarter of an hour aloud.  Safe range
/// 1000..=100000.
pub const MAX_SPOKEN_CHARS: usize = 10_000;

/// A task no worker makes, however often it is tried: a permanent failure, so a studio job ends
/// `retryable: false` (`runtime::is_permanent_failure`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct TooMuch(pub String);

/// Refuse a task that asks for more than any task may.
pub fn check(task: &Task) -> Result<(), TooMuch> {
    match task {
        Task::Image(p) => check_sides("a picture", p.width, p.height),
        Task::Video(p) => {
            check_sides("a video", p.width, p.height)?;
            if p.seconds.is_nan() || p.seconds > MAX_VIDEO_SECONDS {
                return Err(TooMuch(format!(
                    "a video lasts at most {MAX_VIDEO_SECONDS} seconds, not {}",
                    p.seconds
                )));
            }
            Ok(())
        }
        Task::AudioTts(p) => {
            let chars = p.text.chars().count();
            if chars > MAX_SPOKEN_CHARS {
                return Err(TooMuch(format!(
                    "at most {MAX_SPOKEN_CHARS} characters are said in one task, not {chars}"
                )));
            }
            Ok(())
        }
        Task::Llm(_)
        | Task::AudioStt(_)
        | Task::Mesh(_)
        | Task::Svg(_)
        | Task::ModelConvert(_)
        | Task::Sound(_)
        | Task::Music(_) => Ok(()),
        Task::AudioJudge(p) => crate::audio_judge::check(p).map_err(|refusal| TooMuch(refusal.0)),
    }
}

fn check_sides(what: &str, width: u32, height: u32) -> Result<(), TooMuch> {
    if width.max(height) > MAX_SIDE {
        return Err(TooMuch(format!(
            "{what} has at most {MAX_SIDE} pixels a side, not {width}x{height}"
        )));
    }
    Ok(())
}
