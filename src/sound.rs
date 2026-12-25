//! A sound as samples: read from a WAV, cut to length, made to loop, measured, written back
//! (`docs/engines/sa3.md`).  Pure, so the `sound` kind is tested without a GPU.

use std::f32::consts::FRAC_PI_2;
use std::io::Cursor;

use anyhow::{bail, Context, Result};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use sha2::{Digest, Sha256};

use crate::types::SoundParams;

/// A sound that can never be made as asked, however often it is tried: a permanent failure, so a
/// studio job ends `retryable: false` (`runtime::is_permanent_failure`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Refusal(pub String);

/// Refuse what no engine can make, before anything is downloaded or run: blank words, a format
/// other than wav, a length not above 0, or one past the model's `max_seconds`, a `denoise` outside
/// of 0 to 1 or without a sound to vary.
pub fn check(params: &SoundParams, max_seconds: Option<f32>) -> Result<(), Refusal> {
    let refuse = |why: String| Err(Refusal(why));
    if params.prompt.trim().is_empty() {
        return refuse("a sound needs words: the prompt is blank".into());
    }
    if params.ext != "wav" {
        return refuse(format!("a sound is made as wav only, not {}", params.ext));
    }
    if !params.seconds.is_finite() || params.seconds <= 0.0 {
        return refuse(format!("seconds must be above 0, not {}", params.seconds));
    }
    match (params.denoise, &params.init_audio_url) {
        (Some(_), None) => {
            return refuse(
                "denoise says how far to go from a start sound, and none is given".into(),
            )
        }
        (Some(denoise), Some(_)) if !(denoise > 0.0 && denoise <= 1.0) => {
            return refuse(format!(
                "denoise must be above 0 and at most 1, not {denoise}"
            ))
        }
        _ => {}
    }
    match max_seconds {
        Some(max) if params.seconds > max => refuse(format!(
            "this model makes sounds of at most {max} seconds, not {}",
            params.seconds
        )),
        _ => Ok(()),
    }
}

/// The sound `params` varies, if it names one: inline by now, whoever asked.
pub fn start_of(params: &SoundParams) -> Result<Option<Sound>, Refusal> {
    let read = |url: &str| {
        crate::job_input::audio(url)
            .and_then(|bytes| Sound::read(&bytes))
            .map_err(|e| Refusal(format!("the start sound is not a WAV: {e:#}")))
    };
    params.init_audio_url.as_deref().map(read).transpose()
}

/// The seconds an engine makes for `params`: its length, plus the overlap of a loop.
pub fn seconds_to_make(params: &SoundParams) -> f32 {
    if params.looped {
        params.seconds + loop_overlap_seconds(params.seconds)
    } else {
        params.seconds
    }
}

/// What was made, shaped into what was asked: cut to the asked length, or made to loop with the
/// designed overlap ([`loop_overlap_seconds`]) however much more was made.  A sound more than a
/// frame shorter than asked is refused.
pub fn shape(made: Sound, params: &SoundParams) -> Result<Sound> {
    let asked = made.frames_in(params.seconds);
    if made.frames() + 1 < asked {
        bail!(
            "sound shorter than asked: {:.3} s of {} s",
            made.seconds(),
            params.seconds
        );
    }
    if params.looped {
        let overlap = made.frames_in(loop_overlap_seconds(params.seconds)).max(1);
        made.cut(asked + overlap).looped(asked)
    } else {
        Ok(made.cut(asked))
    }
}

/// The synthetic engine's sound: a tone whose pitch is keyed by the words (16-bit mono,
/// 22 050 Hz), exactly as long as asked, looping when asked.
pub fn synthetic(params: &SoundParams) -> Result<Vec<u8>> {
    check(params, None)?;
    start_of(params)?;
    let digest = Sha256::digest(params.prompt.as_bytes());
    let hz = 220.0 + f32::from(digest[0]) * (660.0 / 255.0);
    let spec = WavSpec {
        channels: 1,
        sample_rate: 22_050,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let frames = (f64::from(seconds_to_make(params)) * f64::from(spec.sample_rate)).ceil() as usize;
    let samples = (0..frames)
        .map(|n| 0.4 * (n as f32 / spec.sample_rate as f32 * std::f32::consts::TAU * hz).sin())
        .collect();
    shape(Sound { spec, samples }, params)?.to_wav()
}

/// The longest crossfade a loop gets, in seconds.  Safe range 0.05..=5.
pub const LOOP_OVERLAP_MAX_SECONDS: f32 = 1.0;

/// The overlap a loop of `seconds` is made with: a quarter of it, at most
/// [`LOOP_OVERLAP_MAX_SECONDS`].
pub fn loop_overlap_seconds(seconds: f32) -> f32 {
    (seconds / 4.0).min(LOOP_OVERLAP_MAX_SECONDS)
}

/// Samples interleaved by channel, each in -1..=1, with the WAV format they came in.
#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    pub spec: WavSpec,
    pub samples: Vec<f32>,
}

impl Sound {
    /// Read a WAV: PCM of 8 to 32 bits, or 32-bit float.
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let reader = WavReader::new(Cursor::new(bytes)).context("not a WAV file")?;
        let spec = reader.spec();
        if spec.channels == 0 || spec.sample_rate == 0 {
            bail!("a WAV without channels or sample rate");
        }
        let samples = match spec.sample_format {
            SampleFormat::Float => reader
                .into_samples::<f32>()
                .collect::<Result<Vec<_>, _>>()
                .context("reading the WAV's samples")?,
            SampleFormat::Int => {
                let full_scale = (1u64 << (spec.bits_per_sample - 1)) as f32;
                reader
                    .into_samples::<i32>()
                    .map(|s| s.map(|s| s as f32 / full_scale))
                    .collect::<Result<Vec<_>, _>>()
                    .context("reading the WAV's samples")?
            }
        };
        Ok(Self { spec, samples })
    }

    /// Write it back as a WAV in the format it was read in.
    pub fn to_wav(&self) -> Result<Vec<u8>> {
        let mut out = Cursor::new(Vec::new());
        let mut writer = WavWriter::new(&mut out, self.spec).context("starting the WAV")?;
        match self.spec.sample_format {
            SampleFormat::Float => {
                for s in &self.samples {
                    writer.write_sample(*s)?;
                }
            }
            SampleFormat::Int => {
                let full_scale = (1u64 << (self.spec.bits_per_sample - 1)) as f32;
                let (low, high) = (-full_scale, full_scale - 1.0);
                for s in &self.samples {
                    writer.write_sample((s * full_scale).round().clamp(low, high) as i32)?;
                }
            }
        }
        writer.finalize().context("finishing the WAV")?;
        Ok(out.into_inner())
    }

    /// The same sound as 16-bit PCM: CD quality, two thirds of the bytes of 24 bits, so two
    /// minutes of a 48 kHz stereo loop (23 MB) fit the studio's 25 MiB upload.
    pub fn pcm16(self) -> Self {
        Self {
            spec: WavSpec {
                bits_per_sample: 16,
                sample_format: SampleFormat::Int,
                ..self.spec
            },
            samples: self.samples,
        }
    }

    /// Samples per channel.
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.spec.channels)
    }

    pub fn seconds(&self) -> f32 {
        self.frames() as f32 / self.spec.sample_rate as f32
    }

    /// The frames `seconds` takes at this sound's sample rate.
    pub fn frames_in(&self, seconds: f32) -> usize {
        (f64::from(seconds) * f64::from(self.spec.sample_rate)).round() as usize
    }

    /// The level of the quietest `window_seconds` (RMS over every channel, in dBFS; negative
    /// infinity for digital silence).  Steady noise never goes quiet; a sound with gaps does.  The
    /// whole sound when it is shorter than one window.
    pub fn quietest_dbfs(&self, window_seconds: f32) -> f32 {
        let channels = usize::from(self.spec.channels);
        let window = self.frames_in(window_seconds).max(1) * channels;
        let rms_db = |chunk: &[f32]| {
            let mean = chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32;
            10.0 * mean.log10()
        };
        if self.samples.is_empty() {
            return f32::NEG_INFINITY;
        }
        if self.samples.len() <= window {
            return rms_db(&self.samples);
        }
        self.samples
            .chunks_exact(window)
            .map(rms_db)
            .fold(f32::INFINITY, f32::min)
    }

    /// The loudest sample in dBFS; negative infinity for silence.
    pub fn peak_dbfs(&self) -> f32 {
        let peak = self.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        20.0 * peak.log10()
    }

    /// Exactly `frames` frames: cut, or silence after its end.
    pub fn lasting(self, frames: usize) -> Self {
        let samples = frames * usize::from(self.spec.channels);
        let mut out = self.cut(frames);
        out.samples.resize(samples, 0.0);
        out
    }

    /// The first `frames` frames.
    pub fn cut(mut self, frames: usize) -> Self {
        self.samples
            .truncate(frames * usize::from(self.spec.channels));
        self
    }

    /// `frames` frames whose end runs into their start: the frames past `frames` are crossfaded
    /// into the start with equal-power curves, then cut off.  Needs at least one frame past
    /// `frames`.
    pub fn looped(self, frames: usize) -> Result<Self> {
        let have = self.frames();
        if have <= frames {
            bail!("a loop of {frames} frames needs more than {frames}; the sound has {have}");
        }
        let overlap = (have - frames).min(frames);
        let channels = usize::from(self.spec.channels);
        let tail = self.samples[frames * channels..(frames + overlap) * channels].to_vec();
        let mut out = self.cut(frames);
        for i in 0..overlap {
            let t = (i as f32 + 0.5) / overlap as f32;
            let (fade_in, fade_out) = ((t * FRAC_PI_2).sin(), (t * FRAC_PI_2).cos());
            for c in 0..channels {
                let at = i * channels + c;
                out.samples[at] = out.samples[at] * fade_in + tail[at] * fade_out;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(channels: u16, bits: u16, format: SampleFormat) -> WavSpec {
        WavSpec {
            channels,
            sample_rate: 100,
            bits_per_sample: bits,
            sample_format: format,
        }
    }

    fn ramp(frames: usize, channels: u16) -> Sound {
        Sound {
            spec: spec(channels, 32, SampleFormat::Float),
            samples: (0..frames * usize::from(channels))
                .map(|i| (i / usize::from(channels)) as f32 / frames as f32)
                .collect(),
        }
    }

    #[test]
    fn a_float_wav_round_trips() {
        let sound = ramp(50, 2);
        let back = Sound::read(&sound.to_wav().unwrap()).unwrap();
        assert_eq!(back, sound);
        assert_eq!(back.frames(), 50);
        assert_eq!(back.seconds(), 0.5);
    }

    #[test]
    fn a_16_bit_wav_reads_to_full_scale_and_writes_back_the_same_bytes() {
        let mut bytes = Cursor::new(Vec::new());
        let mut writer = WavWriter::new(&mut bytes, spec(1, 16, SampleFormat::Int)).unwrap();
        for s in [i16::MIN, -1, 0, 1, i16::MAX] {
            writer.write_sample(s).unwrap();
        }
        writer.finalize().unwrap();
        let bytes = bytes.into_inner();
        let sound = Sound::read(&bytes).unwrap();
        assert_eq!(sound.samples[0], -1.0);
        assert_eq!(sound.samples[2], 0.0);
        assert!(sound.samples[4] < 1.0 && sound.samples[4] > 0.999);
        assert_eq!(sound.to_wav().unwrap(), bytes);
    }

    #[test]
    fn a_sound_as_16_bit_pcm_is_written_rounded_and_clamped() {
        let mut sound = ramp(4, 1);
        sound.samples = vec![0.25, -0.5, 1.5, -1.5];
        let wav = sound.pcm16().to_wav().unwrap();
        let back = Sound::read(&wav).unwrap();
        assert_eq!(back.spec, spec(1, 16, SampleFormat::Int));
        assert_eq!(back.samples[..2], [0.25, -0.5]);
        assert_eq!(back.samples[2], 32_767.0 / 32_768.0);
        assert_eq!(back.samples[3], -1.0);
    }

    #[test]
    fn what_is_not_a_wav_is_refused() {
        let err = Sound::read(b"RIFF but not really").unwrap_err();
        assert!(format!("{err:#}").contains("not a WAV"), "{err:#}");
    }

    #[test]
    fn the_peak_is_measured_in_dbfs_and_silence_is_minus_infinity() {
        let mut sound = ramp(10, 1);
        sound.samples = vec![0.0, -0.5, 0.25];
        assert!((sound.peak_dbfs() - -6.0206).abs() < 0.001);
        sound.samples = vec![0.0; 4];
        assert_eq!(sound.peak_dbfs(), f32::NEG_INFINITY);
    }

    #[test]
    fn frames_in_rounds_seconds_at_the_sample_rate() {
        let sound = ramp(1, 1);
        assert_eq!(sound.frames_in(0.5), 50);
        assert_eq!(sound.frames_in(0.004), 0);
        assert_eq!(sound.frames_in(0.006), 1);
    }

    #[test]
    fn cut_keeps_whole_frames_of_every_channel() {
        let sound = ramp(10, 2).cut(4);
        assert_eq!(sound.frames(), 4);
        assert_eq!(sound.samples.len(), 8);
    }

    #[test]
    fn a_loop_is_exactly_as_long_as_asked_and_its_end_runs_into_its_start() {
        // Frames 0..8 are asked, frames 8..12 overlap: the start fades from them into its own.
        let sound = ramp(12, 2);
        let original = sound.samples.clone();
        let looped = sound.looped(8).unwrap();
        assert_eq!(looped.frames(), 8);
        // Past the overlap nothing changes.
        assert_eq!(&looped.samples[8..], &original[8..16]);
        // The first frame is mostly the frame that followed the end; the last overlapped frame
        // is mostly its own.
        let first = looped.samples[0];
        assert!((first - original[16]).abs() < (first - original[0]).abs());
        let fourth = looped.samples[6];
        assert!((fourth - original[6]).abs() < (fourth - original[22]).abs());
        // Both channels get the same fade.
        assert_eq!(looped.samples[0], looped.samples[1]);
    }

    #[test]
    fn equal_power_keeps_a_steady_tone_steady_across_the_seam() {
        let sound = Sound {
            spec: spec(1, 32, SampleFormat::Float),
            samples: vec![0.5; 20],
        };
        let looped = sound.looped(15).unwrap();
        // sin + cos of the same angle never falls below 1: no dip in level at the seam.
        assert!(
            looped.samples.iter().all(|s| *s >= 0.5 - 1e-6),
            "{:?}",
            looped.samples
        );
    }

    #[test]
    fn the_overlap_is_never_longer_than_the_loop() {
        let looped = ramp(30, 1).looped(5).unwrap();
        assert_eq!(looped.frames(), 5);
    }

    #[test]
    fn a_loop_without_frames_past_its_end_is_refused() {
        let err = ramp(8, 1).looped(8).unwrap_err();
        assert!(err.to_string().contains("needs more than 8"), "{err}");
    }

    fn params(seconds: f32, looped: bool) -> SoundParams {
        SoundParams {
            prompt: "a horn".into(),
            seconds,
            seed: None,
            looped,
            ext: "wav".into(),
            init_audio_url: None,
            denoise: None,
        }
    }

    #[test]
    fn a_plain_request_passes_the_check() {
        check(&params(5.0, false), None).unwrap();
    }

    #[test]
    fn a_start_sound_is_taken_with_or_without_a_word_on_how_far() {
        for denoise in [None, Some(0.1), Some(1.0)] {
            let varied = SoundParams {
                init_audio_url: Some("data:audio/wav;base64,UklGRg==".into()),
                denoise,
                ..params(0.35, false)
            };
            check(&varied, None).unwrap();
        }
    }

    #[test]
    fn how_far_is_refused_out_of_its_range_and_without_a_start_sound() {
        for denoise in [0.0, -0.1, 1.1, f32::NAN] {
            let varied = SoundParams {
                init_audio_url: Some("data:audio/wav;base64,UklGRg==".into()),
                denoise: Some(denoise),
                ..params(0.35, false)
            };
            let err = check(&varied, None).unwrap_err().to_string();
            assert!(err.contains("above 0 and at most 1"), "{err}");
        }
        let alone = SoundParams {
            denoise: Some(0.3),
            ..params(0.35, false)
        };
        let err = check(&alone, None).unwrap_err().to_string();
        assert!(err.contains("none is given"), "{err}");
    }

    #[test]
    fn a_start_sound_is_read_inline_and_anything_else_is_refused() {
        assert_eq!(start_of(&params(1.0, false)).unwrap(), None);
        let varied = |url: &str| SoundParams {
            init_audio_url: Some(url.into()),
            ..params(1.0, false)
        };
        for url in [
            "data:audio/mpeg;base64,SUQzBAAAAAAA",
            "https://studio.invalid/a.wav",
        ] {
            let err = start_of(&varied(url)).unwrap_err().to_string();
            assert!(err.contains("not a WAV"), "{err}");
            assert!(synthetic(&varied(url)).is_err());
        }
    }

    #[test]
    fn a_sound_is_made_to_last_by_silence_after_it_or_by_a_cut() {
        let longer = ramp(4, 2).lasting(6);
        assert_eq!(longer.frames(), 6);
        assert_eq!(longer.samples[..8], ramp(4, 2).samples[..]);
        assert_eq!(longer.samples[8..], [0.0; 4]);
        assert_eq!(ramp(4, 2).lasting(3).samples, ramp(4, 2).samples[..6]);
    }

    #[test]
    fn blank_words_another_format_and_no_length_are_refused() {
        let blank = SoundParams {
            prompt: "  ".into(),
            ..params(5.0, false)
        };
        assert!(check(&blank, None)
            .unwrap_err()
            .to_string()
            .contains("blank"));
        let ogg = SoundParams {
            ext: "ogg".into(),
            ..params(5.0, false)
        };
        assert!(check(&ogg, None)
            .unwrap_err()
            .to_string()
            .contains("wav only"));
        for seconds in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let err = check(&params(seconds, false), None).unwrap_err();
            assert!(err.to_string().contains("above 0"), "{seconds}: {err}");
        }
    }

    #[test]
    fn the_models_longest_sound_is_enforced() {
        check(&params(60.0, false), Some(60.0)).unwrap();
        let err = check(&params(61.0, false), Some(60.0)).unwrap_err();
        assert!(err.to_string().contains("at most 60 seconds"), "{err}");
    }

    #[test]
    fn a_loop_is_made_longer_by_its_overlap() {
        assert_eq!(seconds_to_make(&params(4.0, false)), 4.0);
        assert_eq!(seconds_to_make(&params(4.0, true)), 5.0);
    }

    #[test]
    fn shape_cuts_to_the_asked_length_or_loops_and_refuses_a_short_sound() {
        let cut = shape(ramp(80, 1), &params(0.5, false)).unwrap();
        assert_eq!(cut.frames(), 50);
        let looped = shape(ramp(80, 1), &params(0.5, true)).unwrap();
        assert_eq!(looped.frames(), 50);
        assert_ne!(looped.samples[0], 0.0, "the start carries the crossfade");
        // A frame short is rounding; more is a failure.
        assert_eq!(
            shape(ramp(49, 1), &params(0.5, false)).unwrap().frames(),
            49
        );
        let err = shape(ramp(40, 1), &params(0.5, false)).unwrap_err();
        assert!(err.to_string().contains("shorter than asked"), "{err}");
    }

    #[test]
    fn the_synthetic_sound_is_as_long_as_asked_audible_and_keyed_by_its_words() {
        let wav = synthetic(&params(2.0, false)).unwrap();
        let sound = Sound::read(&wav).unwrap();
        assert_eq!(sound.frames(), 44_100);
        assert_eq!(sound.spec.sample_rate, 22_050);
        assert!(sound.peak_dbfs() > -10.0);
        assert_eq!(wav, synthetic(&params(2.0, false)).unwrap());
        let other = SoundParams {
            prompt: "a bell".into(),
            ..params(2.0, false)
        };
        assert_ne!(wav, synthetic(&other).unwrap());
        let looped = Sound::read(&synthetic(&params(2.0, true)).unwrap()).unwrap();
        assert_eq!(looped.frames(), 44_100);
        assert!(synthetic(&params(0.0, false)).is_err());
    }

    #[test]
    fn the_quietest_window_finds_a_gap_and_steady_noise_has_none() {
        let spec = spec(2, 32, SampleFormat::Float);
        // 0.5 s at 100 Hz: loud, then a silent tenth, then loud again.
        let mut gap = vec![0.5f32; 100];
        gap[40..60].fill(0.0);
        let gap = Sound { spec, samples: gap };
        assert_eq!(gap.quietest_dbfs(0.1), f32::NEG_INFINITY);
        let steady = Sound {
            spec,
            samples: vec![0.5; 100],
        };
        assert!((steady.quietest_dbfs(0.1) - -6.0206).abs() < 0.01);
        let short = Sound {
            spec,
            samples: vec![0.5; 4],
        };
        assert!((short.quietest_dbfs(0.1) - -6.0206).abs() < 0.01);
        let empty = Sound {
            spec,
            samples: vec![],
        };
        assert_eq!(empty.quietest_dbfs(0.1), f32::NEG_INFINITY);
    }

    #[test]
    fn a_loop_keeps_its_designed_overlap_however_much_more_was_made() {
        // 0.4 s asked at 100 Hz: overlap 0.1 s (10 frames), though 0.6 s more was made.
        let made = ramp(100, 1);
        let original = made.samples.clone();
        let looped = shape(made, &params(0.4, true)).unwrap();
        assert_eq!(looped.frames(), 40);
        assert_ne!(
            looped.samples[9], original[9],
            "inside the overlap: crossfaded"
        );
        assert_eq!(
            looped.samples[10], original[10],
            "past the overlap: untouched"
        );
    }

    #[test]
    fn the_overlap_is_a_quarter_of_the_loop_at_most_a_second() {
        assert_eq!(loop_overlap_seconds(2.0), 0.5);
        assert_eq!(loop_overlap_seconds(5.0), LOOP_OVERLAP_MAX_SECONDS);
        assert_eq!(loop_overlap_seconds(60.0), LOOP_OVERLAP_MAX_SECONDS);
    }
}
