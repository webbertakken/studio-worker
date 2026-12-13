//! What a song request may ask, checked before anything is downloaded or run, and the synthetic
//! engine's stand-in song (`docs/engines/acemusic.md`).  Pure, so the `music` kind is tested
//! without a GPU.

use hound::{SampleFormat, WavSpec};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::sound::Sound;
use crate::types::MusicParams;

/// The longest song ACE Music makes, in seconds: the service counts anything longer as this.
pub const MAX_SECONDS: f32 = 600.0;

/// Description and lyrics together may hold at most this many characters (the model's contract).
pub const MAX_TEXT_CHARS: usize = 4096;

/// The formats a song is made in.
pub const FORMATS: [&str; 3] = ["mp3", "flac", "wav"];

/// A song that can never be made as asked, however often it is tried: a permanent failure, so a
/// studio job ends `retryable: false` (`runtime::is_permanent_failure`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Refusal(pub String);

/// Refuse what no engine can make: a blank description, text past [`MAX_TEXT_CHARS`], a format
/// other than [`FORMATS`], a length not above 0 or past the model's `max_seconds` (else
/// [`MAX_SECONDS`]), or a blank score.
pub fn check(params: &MusicParams, max_seconds: Option<f32>) -> Result<(), Refusal> {
    let refuse = |why: String| Err(Refusal(why));
    if params.caption.trim().is_empty() {
        return refuse("a song needs a description: the caption is blank".into());
    }
    let chars = params.caption.chars().count() + params.lyrics.chars().count();
    if chars > MAX_TEXT_CHARS {
        return refuse(format!(
            "description and lyrics hold {chars} characters; at most {MAX_TEXT_CHARS} fit"
        ));
    }
    if !FORMATS.contains(&params.ext.as_str()) {
        return refuse(format!(
            "a song is made as {}, not {}",
            FORMATS.join(", "),
            params.ext
        ));
    }
    let max = max_seconds.unwrap_or(MAX_SECONDS).min(MAX_SECONDS);
    if let Some(seconds) = params.duration {
        if !seconds.is_finite() || seconds <= 0.0 || seconds > f64::from(max) {
            return refuse(format!(
                "duration must be above 0 and at most {max} seconds, not {seconds}"
            ));
        }
    }
    if params.score.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return refuse("a score to follow is blank".into());
    }
    Ok(())
}

/// The seconds the synthetic song lasts: the asked length, else 4.
const SYNTHETIC_DEFAULT_SECONDS: f64 = 4.0;

/// The synthetic engine's song: a chord keyed by the description, as long as asked (16-bit
/// stereo, 22 050 Hz WAV whatever the asked format), and a plan like the model's, so the studio
/// path is tested without a GPU.
pub fn synthetic(params: &MusicParams) -> anyhow::Result<(Vec<u8>, Value)> {
    check(params, None)?;
    let digest = Sha256::digest(params.caption.as_bytes());
    let root = 110.0 + f32::from(digest[0]);
    let seconds = params.duration.unwrap_or(SYNTHETIC_DEFAULT_SECONDS);
    let spec = WavSpec {
        channels: 2,
        sample_rate: 22_050,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let frames = (seconds * f64::from(spec.sample_rate)).round() as usize;
    let samples = (0..frames)
        .flat_map(|n| {
            let t = n as f32 / spec.sample_rate as f32 * std::f32::consts::TAU;
            let s = 0.15 * ((t * root).sin() + (t * root * 1.25).sin() + (t * root * 1.5).sin());
            [s, s]
        })
        .collect();
    let bytes = Sound { spec, samples }.to_wav()?;
    let seed = params.seed.unwrap_or(u64::from(digest[1]));
    let meta = json!({
        "seed": seed,
        "seconds": seconds,
        "plan": {
            "bpm": params.bpm.unwrap_or(120),
            "keyscale": params.keyscale.clone().unwrap_or_else(|| "C major".into()),
            "timesignature": params.timesignature.unwrap_or(4),
            "duration": seconds,
            "language": if params.lyrics.trim().is_empty() { "unknown" } else { "en" },
            "caption": params.caption,
        },
        "score": params.score.clone().or(params.abc.then(|| "X:1\nK:C\nCEG|".to_string())),
    });
    Ok((bytes, meta))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> MusicParams {
        MusicParams {
            caption: "warm jazz piano".into(),
            ext: "mp3".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_description_alone_passes_the_check() {
        check(&params(), None).unwrap();
    }

    #[test]
    fn what_cannot_be_made_is_refused_with_its_reason() {
        let cases = [
            (
                MusicParams {
                    caption: " ".into(),
                    ..params()
                },
                "caption is blank",
            ),
            (
                MusicParams {
                    lyrics: "la ".repeat(1400),
                    ..params()
                },
                "at most 4096",
            ),
            (
                MusicParams {
                    ext: "ogg".into(),
                    ..params()
                },
                "mp3, flac, wav",
            ),
            (
                MusicParams {
                    duration: Some(0.0),
                    ..params()
                },
                "above 0",
            ),
            (
                MusicParams {
                    duration: Some(f64::NAN),
                    ..params()
                },
                "above 0",
            ),
            (
                MusicParams {
                    duration: Some(601.0),
                    ..params()
                },
                "at most 600",
            ),
            (
                MusicParams {
                    score: Some(" \n".into()),
                    ..params()
                },
                "score",
            ),
        ];
        for (asked, says) in cases {
            let err = check(&asked, None).unwrap_err();
            assert!(err.to_string().contains(says), "{err}");
        }
    }

    #[test]
    fn the_models_longest_song_is_enforced_and_never_past_the_services() {
        let long = MusicParams {
            duration: Some(240.0),
            ..params()
        };
        check(&long, Some(240.0)).unwrap();
        assert!(check(&long, Some(180.0))
            .unwrap_err()
            .to_string()
            .contains("at most 180"));
        let past = MusicParams {
            duration: Some(700.0),
            ..params()
        };
        assert!(check(&past, Some(900.0))
            .unwrap_err()
            .to_string()
            .contains("at most 600"));
    }

    #[test]
    fn the_synthetic_song_lasts_as_asked_and_reports_a_plan() {
        let asked = MusicParams {
            duration: Some(2.0),
            seed: Some(7),
            bpm: Some(90),
            abc: true,
            lyrics: "[Verse]\nla la".into(),
            ..params()
        };
        let (bytes, meta) = synthetic(&asked).unwrap();
        let song = Sound::read(&bytes).unwrap();
        assert_eq!(song.frames(), 44_100);
        assert!(song.peak_dbfs() > -12.0);
        assert_eq!(meta["seed"], 7);
        assert_eq!(meta["plan"]["bpm"], 90);
        assert_eq!(meta["plan"]["language"], "en");
        assert!(meta["score"].as_str().unwrap().starts_with("X:1"));
        let (again, _) = synthetic(&asked).unwrap();
        assert_eq!(bytes, again, "the same request, the same bytes");
        let (default_length, meta) = synthetic(&params()).unwrap();
        assert_eq!(Sound::read(&default_length).unwrap().frames(), 88_200);
        assert!(meta["score"].is_null());
        assert_eq!(meta["plan"]["language"], "unknown");
        assert!(synthetic(&MusicParams {
            caption: String::new(),
            ..params()
        })
        .is_err());
    }
}
