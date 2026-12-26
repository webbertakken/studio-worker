//! Energy voice-activity detection: after speech, a long enough run of
//! silence ends the utterance (hands-free finalise).
//!
//! Same rule and numbers as the Python Parakeet server it replaces, so the
//! app's hands-free behaviour does not change: RMS over 200 ms windows,
//! 0.018 threshold, 1.5 s of post-speech silence.

/// PCM sample rate every streaming model takes.
pub const SAMPLE_RATE: usize = 16_000;
/// Window the RMS is measured over.
pub const VAD_WINDOW_MS: usize = 200;
/// RMS at or above which a window counts as speech (mic levels measured
/// on the phone by the Python server; safe range 0.005..=0.05).
pub const VAD_THRESHOLD: f32 = 0.018;
/// Post-speech silence that ends a server-endpointed utterance; safe range
/// 800..=3000.  Clients that need longer pauses ask for client endpointing.
pub const VAD_SILENCE_MS: usize = 1500;

/// How many times as loud as the quietest window heard a still one may be, as
/// a room is never evenly quiet.  Safe range 1.5..=3.
pub const STILL_ABOVE_QUIETEST: f32 = 2.0;
/// RMS a window is still at whatever the room: a microphone's own hiss.  Safe range 0.0005..=0.003.
pub const STILL_RMS: f32 = 0.002;

const WINDOW: usize = SAMPLE_RATE * VAD_WINDOW_MS / 1000;

/// Tracks speech and the silence run after it.
#[derive(Debug)]
pub struct Vad {
    carry: Vec<f32>,
    speech_ms: usize,
    silence_ms: usize,
    ends_after_ms: usize,
    /// The quietest window heard: the room without a word in it.
    quietest: f32,
    /// How loud each window since the last one of speech was.
    since_speech: Vec<f32>,
}

impl Default for Vad {
    fn default() -> Self {
        Self::with_silence_ms(VAD_SILENCE_MS)
    }
}

impl Vad {
    /// A detector that ends the utterance after `ends_after_ms` of
    /// post-speech silence.
    pub fn with_silence_ms(ends_after_ms: usize) -> Self {
        Self {
            carry: Vec::new(),
            speech_ms: 0,
            silence_ms: 0,
            ends_after_ms,
            quietest: f32::INFINITY,
            since_speech: Vec::new(),
        }
    }

    /// Feed samples; true once speech was heard and silence has lasted
    /// long enough since.
    pub fn feed(&mut self, samples: &[f32]) -> bool {
        self.carry.extend_from_slice(samples);
        let whole = self.carry.len() / WINDOW * WINDOW;
        for window in self.carry[..whole].chunks(WINDOW) {
            let rms = (window.iter().map(|x| x * x).sum::<f32>() / WINDOW as f32).sqrt();
            self.quietest = self.quietest.min(rms);
            if rms >= VAD_THRESHOLD {
                self.speech_ms += VAD_WINDOW_MS;
                self.silence_ms = 0;
                self.since_speech.clear();
            } else if self.speech_ms > 0 {
                self.silence_ms += VAD_WINDOW_MS;
                self.since_speech.push(rms);
            }
        }
        self.carry.drain(..whole);
        self.speech_ms > 0 && self.silence_ms >= self.ends_after_ms
    }

    /// How long nothing at all was heard, up to now: whole windows as quiet as the room is without a word in it.
    /// Less than the silence that ends an utterance, which a word below [`VAD_THRESHOLD`] is part of.
    pub fn still_ms(&self) -> usize {
        let still = STILL_RMS.max(self.quietest * STILL_ABOVE_QUIETEST);
        let windows = self.since_speech.iter().rev();
        windows.take_while(|rms| **rms <= still).count() * VAD_WINDOW_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(ms: usize, amplitude: f32) -> Vec<f32> {
        (0..ms * 16)
            .map(|i| if i % 2 == 0 { amplitude } else { -amplitude })
            .collect()
    }

    #[test]
    fn silence_alone_never_ends_an_utterance() {
        let mut vad = Vad::default();
        assert!(!vad.feed(&tone(5000, 0.0)));
    }

    #[test]
    fn speech_then_enough_silence_ends_it() {
        let mut vad = Vad::default();
        assert!(!vad.feed(&tone(600, 0.2)));
        assert!(!vad.feed(&tone(1400, 0.0)), "1.4 s is not yet enough");
        assert!(
            vad.feed(&tone(200, 0.0)),
            "1.6 s of silence after speech ends it"
        );
    }

    #[test]
    fn speech_resets_the_silence_run() {
        let mut vad = Vad::default();
        vad.feed(&tone(400, 0.2));
        vad.feed(&tone(1000, 0.0));
        vad.feed(&tone(200, 0.2));
        assert!(!vad.feed(&tone(1400, 0.0)));
        assert!(vad.feed(&tone(200, 0.0)));
    }

    #[test]
    fn windows_span_chunk_boundaries() {
        // 50 ms chunks: windows are only judged once 200 ms has arrived.
        let mut vad = Vad::default();
        for _ in 0..8 {
            vad.feed(&tone(50, 0.2));
        }
        let mut ended = false;
        for _ in 0..40 {
            ended |= vad.feed(&tone(50, 0.0));
        }
        assert!(ended);
    }

    #[test]
    fn a_longer_silence_threshold_waits_longer() {
        let mut vad = Vad::with_silence_ms(3000);
        vad.feed(&tone(400, 0.2));
        assert!(!vad.feed(&tone(2800, 0.0)), "2.8 s is under 3 s");
        assert!(vad.feed(&tone(200, 0.0)), "3 s of silence ends it");
    }

    #[test]
    fn the_stillness_heard_last_is_counted_from_the_last_sound() {
        let mut vad = Vad::default();
        vad.feed(&tone(600, 0.2));
        assert_eq!(vad.still_ms(), 0);
        vad.feed(&tone(700, 0.0));
        assert_eq!(vad.still_ms(), 600, "only whole windows count");
        vad.feed(&tone(100, 0.0));
        assert_eq!(vad.still_ms(), 800);
        vad.feed(&tone(200, 0.2));
        assert_eq!(vad.still_ms(), 0);
    }

    #[test]
    fn a_room_as_quiet_as_it_was_is_still() {
        let mut vad = Vad::default();
        vad.feed(&tone(400, 0.006));
        vad.feed(&tone(400, 0.2));
        vad.feed(&tone(600, 0.007));
        assert_eq!(vad.still_ms(), 600);
    }

    #[test]
    fn a_word_too_quiet_for_speech_is_not_still() {
        let mut vad = Vad::default();
        vad.feed(&tone(400, 0.001));
        vad.feed(&tone(400, 0.2));
        vad.feed(&tone(400, VAD_THRESHOLD * 0.5));
        assert_eq!(vad.still_ms(), 0, "louder than the room");
        vad.feed(&tone(400, 0.001));
        assert_eq!(vad.still_ms(), 400);
    }

    #[test]
    fn a_loud_room_is_never_still() {
        let mut vad = Vad::default();
        vad.feed(&tone(1000, VAD_THRESHOLD * 1.5));
        assert_eq!(vad.still_ms(), 0);
    }

    #[test]
    fn quiet_noise_below_the_threshold_is_silence() {
        let mut vad = Vad::default();
        assert!(!vad.feed(&tone(2000, VAD_THRESHOLD * 0.5)));
    }
}
