//! What a song request may ask, checked before anything is downloaded or run, and the synthetic
//! engine's stand-in song (`docs/engines/acemusic.md`).  Pure, so the `music` kind is tested
//! without a GPU.

use anyhow::{bail, Context};
use hound::{SampleFormat, WavSpec};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[cfg(test)]
use crate::sound::LOOP_OVERLAP_MAX_SECONDS;
use crate::sound::{loop_overlap_seconds, Sound};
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
    if params.looped {
        match params.duration {
            None => return refuse("a loop needs a length: the duration is not set".into()),
            Some(seconds) if seconds > LOOP_MAX_SECONDS => {
                return refuse(format!(
                    "a loop lasts at most {LOOP_MAX_SECONDS} seconds, not {seconds}"
                ))
            }
            Some(_) => {}
        }
    }
    if params.looped && params.ext != "wav" {
        return refuse(format!(
            "a loop is made as wav, not {}: mp3 pads its ends, so its seam would click",
            params.ext
        ));
    }
    if params.score.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return refuse("a score to follow is blank".into());
    }
    Ok(())
}

/// The longest loop: two minutes of 16-bit 48 kHz stereo WAV (23 MB) fit the studio's 25 MiB upload.
pub const LOOP_MAX_SECONDS: f64 = 120.0;

/// The words a loop's description gets: ACE Music has no loop mode, so the song is asked to
/// keep one groove from its first second to its last.
pub const LOOP_WORDS: &str = "seamless loop, steady groove, no intro, no outro, no fade";

/// The seconds a loop is asked for past its length and overlap, so it can be cut to the whole
/// bars nearest its length: half a bar of 4/4 at 60 bpm.  Safe range 0..=4.
pub const LOOP_BAR_MARGIN_SECONDS: f64 = 2.0;

/// What the engine asks the model for: as asked, or for a loop its length, its overlap
/// ([`loop_overlap_seconds`]) and [`LOOP_BAR_MARGIN_SECONDS`], with [`LOOP_WORDS`], as WAV for
/// [`shape`] to cut.
pub fn to_make(params: &MusicParams) -> MusicParams {
    match params.duration {
        Some(seconds) if params.looped => MusicParams {
            caption: format!("{}, {LOOP_WORDS}", params.caption),
            duration: Some(
                seconds + f64::from(loop_overlap_seconds(seconds as f32)) + LOOP_BAR_MARGIN_SECONDS,
            ),
            ext: "wav".into(),
            ..params.clone()
        },
        _ => params.clone(),
    }
}

/// A number the plan wrote as a number or as text (`"4"`, `"4/4"`: its first number).
fn plan_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .next()?
            .parse()
            .ok(),
        _ => None,
    }
    .filter(|n| n.is_finite() && *n > 0.0)
}

/// The seconds a bar of the song's `plan` lasts: its beats per bar (4 when unsaid) at its tempo;
/// `None` without a tempo.
pub fn bar_seconds(plan: &Value) -> Option<f64> {
    let bpm = plan_number(&plan["bpm"])?;
    let beats = plan_number(&plan["timesignature"]).unwrap_or(4.0);
    Some(60.0 / bpm * beats)
}

/// How long a loop asked `seconds` lasts when `available` seconds can be looped: the whole bars
/// nearest `seconds` (at least one) when the bar is known, fewer when those do not fit; else
/// `seconds`.  A seam inside a bar would shift the beat on every pass.
pub fn loop_seconds(seconds: f64, bar: Option<f64>, available: f64) -> f64 {
    let Some(bar) = bar else { return seconds };
    let nearest = (seconds / bar).round().max(1.0);
    let fitting = (available / bar + 1e-9).floor();
    nearest.min(fitting).max(1.0) * bar
}

/// A song made from [`to_make`]'s request, shaped into what was asked, with its length: a song
/// as it came, or a loop of [`loop_seconds`] whose overlap is crossfaded into its start (equal
/// power, `sound::Sound::looped`) and written as 16-bit WAV.  `plan` is the model's plan (its tempo
/// and metre).  A loop made too short for its length and overlap is refused.
pub fn shape(
    made: Vec<u8>,
    params: &MusicParams,
    plan: &Value,
) -> anyhow::Result<(Vec<u8>, Option<f64>)> {
    let Some(seconds) = params.duration.filter(|_| params.looped) else {
        return Ok((made, None));
    };
    let song = Sound::read(&made).context("reading the loop's song")?;
    let overlap_seconds = f64::from(loop_overlap_seconds(seconds as f32));
    let length = loop_seconds(
        seconds,
        bar_seconds(plan),
        f64::from(song.seconds()) - overlap_seconds,
    );
    let frames = song.frames_in(length as f32);
    let overlap = song.frames_in(overlap_seconds as f32).max(1);
    if song.frames() < frames + overlap {
        bail!(
            "the loop's song is shorter than its length and overlap: {:.3} s of {:.3} s",
            song.seconds(),
            length + overlap_seconds
        );
    }
    let rate = f64::from(song.spec.sample_rate);
    let bytes = song
        .cut(frames + overlap)
        .looped(frames)?
        .pcm16()
        .to_wav()?;
    Ok((bytes, Some(frames as f64 / rate)))
}

/// The seconds the synthetic song lasts: the asked length, else 4.
const SYNTHETIC_DEFAULT_SECONDS: f64 = 4.0;

/// The synthetic engine's song: a chord keyed by the description, as long as asked (16-bit
/// stereo, 22 050 Hz WAV whatever the asked format; a loop as asked, of whole bars), and a plan
/// like the model's, so the studio path is tested without a GPU.
pub fn synthetic(params: &MusicParams) -> anyhow::Result<(Vec<u8>, Value)> {
    check(params, None)?;
    let (made, mut meta) = synthetic_song(&to_make(params))?;
    let (bytes, looped) = shape(made, params, &meta["plan"])?;
    if let Some(seconds) = looped {
        meta["seconds"] = json!(seconds);
    }
    Ok((bytes, meta))
}

fn synthetic_song(params: &MusicParams) -> anyhow::Result<(Vec<u8>, Value)> {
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

#[cfg(test)]
mod loop_tests {
    use super::*;

    fn looped(seconds: f64, ext: &str) -> MusicParams {
        MusicParams {
            caption: "dusty boom-bap drums".into(),
            duration: Some(seconds),
            looped: true,
            ext: ext.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_loop_is_refused_as_mp3_past_two_minutes_and_without_a_length() {
        let refusal = |params: MusicParams| check(&params, None).unwrap_err().to_string();
        assert!(refusal(looped(20.0, "mp3")).contains("made as wav, not mp3"));
        assert!(refusal(looped(20.0, "flac")).contains("made as wav, not flac"));
        assert!(refusal(looped(121.0, "wav")).contains("at most 120"));
        let open = MusicParams {
            duration: None,
            ..looped(20.0, "wav")
        };
        assert!(refusal(open).contains("length"));
        check(&looped(120.0, "wav"), None).unwrap();
    }

    #[test]
    fn a_loop_is_asked_longer_by_its_overlap_and_margin_as_wav_with_loop_words() {
        let made = to_make(&looped(20.0, "wav"));
        let overlap = f64::from(LOOP_OVERLAP_MAX_SECONDS);
        assert_eq!(
            made.duration,
            Some(20.0 + overlap + LOOP_BAR_MARGIN_SECONDS)
        );
        assert_eq!(made.ext, "wav");
        assert_eq!(made.caption, format!("dusty boom-bap drums, {LOOP_WORDS}"));
        let short = to_make(&looped(4.0, "wav"));
        assert_eq!(short.duration, Some(4.0 + 1.0 + LOOP_BAR_MARGIN_SECONDS));
    }

    #[test]
    fn a_song_that_is_no_loop_is_made_and_kept_as_asked() {
        let asked = MusicParams {
            looped: false,
            ..looped(20.0, "mp3")
        };
        assert_eq!(to_make(&asked), asked);
        let (bytes, seconds) = shape(b"mp3 bytes".to_vec(), &asked, &Value::Null).unwrap();
        assert_eq!((bytes.as_slice(), seconds), (b"mp3 bytes".as_slice(), None));
    }

    #[test]
    fn a_bar_lasts_its_beats_at_the_plans_tempo() {
        assert_eq!(
            bar_seconds(&json!({ "bpm": 120, "timesignature": 3 })),
            Some(1.5)
        );
        assert_eq!(
            bar_seconds(&json!({ "bpm": "60", "timesignature": "4/4" })),
            Some(4.0)
        );
        assert_eq!(
            bar_seconds(&json!({ "bpm": 120 })),
            Some(2.0),
            "4/4 when unsaid"
        );
        assert_eq!(bar_seconds(&json!({ "bpm": 0 })), None);
        assert_eq!(bar_seconds(&json!({ "keyscale": "A minor" })), None);
        assert_eq!(bar_seconds(&Value::Null), None);
    }

    #[test]
    fn a_loop_lasts_the_whole_bars_nearest_its_length_that_fit() {
        // 83 bpm in 4/4: a bar is 2.892 s, so 20 s is nearest 7 bars.
        let bar = 60.0 / 83.0 * 4.0;
        assert!((loop_seconds(20.0, Some(bar), 22.0) - 7.0 * bar).abs() < 1e-9);
        // Only 6 bars fit in what was made.
        assert!((loop_seconds(20.0, Some(bar), 20.0) - 6.0 * bar).abs() < 1e-9);
        // Never fewer than one bar, and the asked length without a tempo.
        assert_eq!(loop_seconds(1.0, Some(4.0), 10.0), 4.0);
        assert_eq!(loop_seconds(20.0, None, 22.0), 20.0);
    }

    /// A stereo sine of `seconds` at 22 050 Hz, as WAV bytes.
    fn sine(seconds: f64) -> Vec<u8> {
        let spec = WavSpec {
            channels: 2,
            sample_rate: 22_050,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let frames = (seconds * 22_050.0).round() as usize;
        let samples = (0..frames)
            .flat_map(|n| {
                let s = 0.5 * (n as f32 / 22_050.0 * std::f32::consts::TAU * 441.0).sin();
                [s, s]
            })
            .collect();
        Sound { spec, samples }.to_wav().unwrap()
    }

    #[test]
    fn a_loop_is_cut_to_whole_bars_and_written_as_16_bit_wav() {
        let plan = json!({ "bpm": 120, "timesignature": 4 });
        let (wav, seconds) = shape(sine(7.0), &looped(5.0, "wav"), &plan).unwrap();
        assert_eq!(seconds, Some(6.0), "5 s at 2 s a bar rounds to 3 bars");
        assert_eq!(Sound::read(&wav).unwrap().frames(), 6 * 22_050);
        let (free, seconds) = shape(sine(7.0), &looped(5.0, "wav"), &Value::Null).unwrap();
        assert_eq!(seconds, Some(5.0), "the asked length without a tempo");
        assert_eq!(Sound::read(&free).unwrap().frames(), 5 * 22_050);
    }

    #[test]
    fn a_loop_made_shorter_than_its_overlap_needs_is_refused() {
        let err = shape(sine(4.0), &looped(4.0, "wav"), &Value::Null).unwrap_err();
        assert!(format!("{err:#}").contains("shorter"), "{err:#}");
    }

    #[test]
    fn the_synthetic_loop_lasts_whole_bars_of_its_plan() {
        let (bytes, meta) = synthetic(&MusicParams {
            bpm: Some(90),
            ..looped(3.0, "wav")
        })
        .unwrap();
        // 90 bpm in 4/4: a bar is 2.667 s.
        assert_eq!(Sound::read(&bytes).unwrap().frames(), 58_800);
        assert!((meta["seconds"].as_f64().unwrap() - 8.0 / 3.0).abs() < 1e-3);
    }
}
