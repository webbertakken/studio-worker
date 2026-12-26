//! One streaming speech-to-text session: the `/transcribe` protocol over
//! any streaming transcriber.  Pure (no sockets), so every rule is tested.
//!
//! Client: binary frames of 16 kHz mono s16le PCM; text `end` finalises;
//! text `cancel` closes without a final.  Server: `{"partial":true,"text"}`
//! as the transcript grows, `{"final":true,"text"}` once, `{"error"}`.
//!
//! Who ends the utterance is the client's choice at the handshake
//! ([`Endpointing`]): the server's own VAD after a short pause, or the
//! client, which sends `end` when it decides the user has finished.

use super::vad::{Vad, SAMPLE_RATE};

/// Silence the model hears after the last sound before its transcript is
/// final, so it emits its last words (a streaming model lags its input by up
/// to a chunk plus look-ahead).  What was still already counts towards it.
/// Measured on 107 sentences, loud and quiet at their end: the last word came
/// within 0.77 s.  Safe range 1..=3 s.
pub const FLUSH_SILENCE_MS: usize = 1500;

/// Post-speech silence that ends a client-endpointed session anyway, so a
/// client that never sends `end` cannot hold the model's lane.  Safe range
/// 10_000..=120_000.
pub const CLIENT_SILENCE_CEILING_MS: usize = 30_000;

/// Who decides that the utterance is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Endpointing {
    /// The server's VAD finalises after [`super::vad::VAD_SILENCE_MS`].
    #[default]
    Server,
    /// The client sends `end`; the server only finalises after
    /// [`CLIENT_SILENCE_CEILING_MS`] of silence.
    Client,
}

impl Endpointing {
    /// The `endpoint` query value; absent means [`Endpointing::Server`],
    /// anything unknown is `None`.
    pub fn parse(value: Option<&str>) -> Option<Self> {
        match value {
            None | Some("server") => Some(Self::Server),
            Some("client") => Some(Self::Client),
            Some(_) => None,
        }
    }

    fn vad(self) -> Vad {
        match self {
            Self::Server => Vad::default(),
            Self::Client => Vad::with_silence_ms(CLIENT_SILENCE_CEILING_MS),
        }
    }
}

/// A streaming speech model with per-utterance state.
pub trait StreamingTranscriber {
    /// Samples the model takes per step (e.g. 2560 = 160 ms).
    fn chunk_samples(&self) -> usize;
    /// Feed one chunk; returns the text it adds (may be empty).
    fn step(&mut self, chunk: &[f32]) -> anyhow::Result<String>;
    /// Forget the previous utterance.
    fn reset(&mut self);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientFrame {
    /// 16 kHz mono s16le PCM.
    Audio(Vec<u8>),
    End,
    Cancel,
}

impl ClientFrame {
    /// A text frame by name; `None` for anything unknown.
    pub fn from_text(text: &str) -> Option<Self> {
        match text.trim() {
            "end" => Some(Self::End),
            "cancel" => Some(Self::Cancel),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerFrame {
    Partial(String),
    Final(String),
    Error(String),
}

impl ServerFrame {
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Self::Partial(text) => serde_json::json!({ "partial": true, "text": text }),
            Self::Final(text) => serde_json::json!({ "final": true, "text": text }),
            Self::Error(error) => serde_json::json!({ "error": error }),
        }
    }
}

/// Keep the socket open, or close it after sending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Continue,
    Close,
}

/// SentencePiece word markers to spaces, whitespace collapsed.
pub fn normalise(raw: &str) -> String {
    raw.replace('\u{2581}', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// One utterance over a transcriber.
pub struct StreamSession<'a> {
    transcriber: &'a mut dyn StreamingTranscriber,
    pending: Vec<f32>,
    odd_byte: Option<u8>,
    raw: String,
    sent: String,
    vad: Vad,
}

impl<'a> StreamSession<'a> {
    pub fn new(transcriber: &'a mut dyn StreamingTranscriber) -> Self {
        Self::with_endpointing(transcriber, Endpointing::Server)
    }

    /// A session whose utterance ends as [`Endpointing`] says.
    pub fn with_endpointing(
        transcriber: &'a mut dyn StreamingTranscriber,
        endpointing: Endpointing,
    ) -> Self {
        transcriber.reset();
        Self {
            transcriber,
            pending: Vec::new(),
            odd_byte: None,
            raw: String::new(),
            sent: String::new(),
            vad: endpointing.vad(),
        }
    }

    /// Handle one client frame: the frames to send, then whether to close.
    pub fn handle(&mut self, frame: ClientFrame) -> (Vec<ServerFrame>, Next) {
        match frame {
            ClientFrame::Audio(bytes) => {
                let samples = self.decode(&bytes);
                let ended = self.vad.feed(&samples);
                self.pending.extend_from_slice(&samples);
                let mut out = Vec::new();
                if let Err(err) = self.drain(&mut out, true) {
                    out.push(failure(&err));
                    return (out, Next::Close);
                }
                if ended {
                    return self.finish(out);
                }
                (out, Next::Continue)
            }
            ClientFrame::End => self.finish(Vec::new()),
            ClientFrame::Cancel => (Vec::new(), Next::Close),
        }
    }

    fn decode(&mut self, bytes: &[u8]) -> Vec<f32> {
        let mut joined = Vec::with_capacity(bytes.len() + 1);
        joined.extend(self.odd_byte.take());
        joined.extend_from_slice(bytes);
        if joined.len() % 2 == 1 {
            self.odd_byte = joined.pop();
        }
        joined
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)
            .collect()
    }

    /// Step every whole chunk; send a partial when the transcript changed.
    fn drain(&mut self, out: &mut Vec<ServerFrame>, partials: bool) -> anyhow::Result<()> {
        let chunk = self.transcriber.chunk_samples().max(1);
        while self.pending.len() >= chunk {
            let piece: Vec<f32> = self.pending.drain(..chunk).collect();
            self.raw.push_str(&self.transcriber.step(&piece)?);
            let text = normalise(&self.raw);
            if partials && text != self.sent {
                out.push(ServerFrame::Partial(text.clone()));
                self.sent = text;
            }
        }
        Ok(())
    }

    /// Flush the tail with the silence it has not heard yet, then send the
    /// final transcript.
    fn finish(&mut self, mut out: Vec<ServerFrame>) -> (Vec<ServerFrame>, Next) {
        let chunk = self.transcriber.chunk_samples().max(1);
        let flush_ms = FLUSH_SILENCE_MS.saturating_sub(self.vad.still_ms());
        let flush = SAMPLE_RATE * flush_ms / 1000;
        let target = (self.pending.len() + flush).div_ceil(chunk) * chunk;
        self.pending.resize(target, 0.0);
        match self.drain(&mut out, false) {
            Ok(()) => out.push(ServerFrame::Final(normalise(&self.raw))),
            Err(err) => out.push(failure(&err)),
        }
        (out, Next::Close)
    }
}

fn failure(err: &anyhow::Error) -> ServerFrame {
    ServerFrame::Error(format!("transcription failed: {err:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Emits one word per chunk from a script; counts resets.
    struct Scripted {
        words: Vec<&'static str>,
        next: usize,
        resets: usize,
        chunk: usize,
        fail_at: Option<usize>,
    }

    impl Scripted {
        fn new(words: &[&'static str]) -> Self {
            Self {
                words: words.to_vec(),
                next: 0,
                resets: 0,
                chunk: 1600,
                fail_at: None,
            }
        }
    }

    impl StreamingTranscriber for Scripted {
        fn chunk_samples(&self) -> usize {
            self.chunk
        }
        fn step(&mut self, _chunk: &[f32]) -> anyhow::Result<String> {
            if self.fail_at == Some(self.next) {
                anyhow::bail!("cuda went away");
            }
            let piece = self.words.get(self.next).copied().unwrap_or("");
            self.next += 1;
            Ok(piece.to_string())
        }
        fn reset(&mut self) {
            self.resets += 1;
            self.next = 0;
        }
    }

    /// `ms` of PCM at a constant level, as s16le bytes.
    fn pcm(ms: usize, level: i16) -> Vec<u8> {
        (0..ms * 16)
            .flat_map(|i| (if i % 2 == 0 { level } else { -level }).to_le_bytes())
            .collect()
    }

    fn texts(frames: &[ServerFrame]) -> Vec<String> {
        frames
            .iter()
            .map(|f| match f {
                ServerFrame::Partial(t) => format!("partial:{t}"),
                ServerFrame::Final(t) => format!("final:{t}"),
                ServerFrame::Error(e) => format!("error:{e}"),
            })
            .collect()
    }

    #[test]
    fn a_session_starts_from_a_clean_transcriber() {
        let mut t = Scripted::new(&[]);
        StreamSession::new(&mut t);
        assert_eq!(t.resets, 1);
    }

    #[test]
    fn partials_grow_as_chunks_arrive() {
        let mut t = Scripted::new(&["\u{2581}hello", "\u{2581}runa"]);
        let mut s = StreamSession::new(&mut t);
        let (out, next) = s.handle(ClientFrame::Audio(pcm(200, 8000)));
        assert_eq!(next, Next::Continue);
        assert_eq!(texts(&out), ["partial:hello", "partial:hello runa"]);
    }

    #[test]
    fn an_unchanged_transcript_sends_no_partial() {
        let mut t = Scripted::new(&["hi", "", ""]);
        let mut s = StreamSession::new(&mut t);
        let (out, _) = s.handle(ClientFrame::Audio(pcm(300, 8000)));
        assert_eq!(texts(&out), ["partial:hi"]);
    }

    #[test]
    fn audio_is_buffered_until_a_whole_chunk_arrives() {
        let mut t = Scripted::new(&["one"]);
        let mut s = StreamSession::new(&mut t);
        let (out, _) = s.handle(ClientFrame::Audio(pcm(50, 8000)));
        assert!(out.is_empty(), "50 ms is less than one 100 ms chunk");
        let (out, _) = s.handle(ClientFrame::Audio(pcm(50, 8000)));
        assert_eq!(texts(&out), ["partial:one"]);
    }

    #[test]
    fn an_odd_byte_carries_over_to_the_next_frame() {
        let mut t = Scripted::new(&["one"]);
        let mut s = StreamSession::new(&mut t);
        let bytes = pcm(100, 8000);
        let (a, b) = bytes.split_at(1601);
        assert!(s.handle(ClientFrame::Audio(a.to_vec())).0.is_empty());
        let (out, _) = s.handle(ClientFrame::Audio(b.to_vec()));
        assert_eq!(texts(&out), ["partial:one"]);
    }

    #[test]
    fn end_flushes_and_sends_the_final_then_closes() {
        let mut t = Scripted::new(&["hello", " there", " friend"]);
        let mut s = StreamSession::new(&mut t);
        s.handle(ClientFrame::Audio(pcm(100, 8000)));
        let (out, next) = s.handle(ClientFrame::End);
        assert_eq!(next, Next::Close);
        assert_eq!(texts(&out).last().unwrap(), "final:hello there friend");
    }

    /// Chunks the model was fed once `end` followed `frames`, a chunk being 100 ms.
    fn chunks_fed(frames: &[Vec<u8>]) -> usize {
        let mut t = Scripted::new(&[]);
        let mut s = StreamSession::with_endpointing(&mut t, Endpointing::Client);
        for frame in frames {
            s.handle(ClientFrame::Audio(frame.clone()));
        }
        let (_, next) = s.handle(ClientFrame::End);
        assert_eq!(next, Next::Close);
        t.next
    }

    #[test]
    fn end_right_after_speech_flushes_all_of_the_silence() {
        assert_eq!(chunks_fed(&[pcm(400, 8000)]), 4 + 15);
    }

    #[test]
    fn end_after_a_silence_flushes_only_what_is_missing_of_it() {
        assert_eq!(chunks_fed(&[pcm(400, 8000), pcm(800, 0)]), 4 + 15);
        assert_eq!(chunks_fed(&[pcm(400, 8000), pcm(1000, 60)]), 4 + 15);
    }

    #[test]
    fn end_after_enough_silence_only_fills_the_last_chunk() {
        assert_eq!(chunks_fed(&[pcm(400, 8000), pcm(2050, 0)]), 4 + 21);
    }

    #[test]
    fn a_last_word_too_quiet_for_the_detector_is_flushed_in_full() {
        let quiet = (super::super::vad::VAD_THRESHOLD * 0.5 * 32768.0) as i16;
        let spoken = [pcm(400, 20), pcm(400, 8000), pcm(600, quiet)];
        assert_eq!(chunks_fed(&spoken), 14 + 15);
    }

    #[test]
    fn the_servers_own_endpoint_repeats_no_silence() {
        let mut t = Scripted::new(&[]);
        let mut s = StreamSession::new(&mut t);
        s.handle(ClientFrame::Audio(pcm(400, 8000)));
        let (_, next) = s.handle(ClientFrame::Audio(pcm(1600, 0)));
        assert_eq!(next, Next::Close);
        assert_eq!(t.next, 4 + 16);
    }

    #[test]
    fn cancel_closes_without_a_final() {
        let mut t = Scripted::new(&["x"]);
        let mut s = StreamSession::new(&mut t);
        let (out, next) = s.handle(ClientFrame::Cancel);
        assert_eq!(next, Next::Close);
        assert!(out.is_empty());
    }

    #[test]
    fn silence_after_speech_finalises_hands_free() {
        let mut t = Scripted::new(&["hi"]);
        let mut s = StreamSession::new(&mut t);
        s.handle(ClientFrame::Audio(pcm(400, 8000)));
        let (out, next) = s.handle(ClientFrame::Audio(pcm(1600, 0)));
        assert_eq!(next, Next::Close);
        assert_eq!(texts(&out).last().unwrap(), "final:hi");
    }

    #[test]
    fn client_endpointing_keeps_going_through_a_pause() {
        let mut t = Scripted::new(&["hi", " there"]);
        let mut s = StreamSession::with_endpointing(&mut t, Endpointing::Client);
        s.handle(ClientFrame::Audio(pcm(400, 8000)));
        let (_, next) = s.handle(ClientFrame::Audio(pcm(2000, 0)));
        assert_eq!(next, Next::Continue, "a 2 s pause does not finalise");
        let (_, next) = s.handle(ClientFrame::Audio(pcm(400, 8000)));
        assert_eq!(next, Next::Continue);
        let (out, next) = s.handle(ClientFrame::End);
        assert_eq!(next, Next::Close);
        assert!(texts(&out).last().unwrap().starts_with("final:"));
    }

    #[test]
    fn client_endpointing_still_ends_a_forgotten_session() {
        let mut t = Scripted::new(&["hi"]);
        let mut s = StreamSession::with_endpointing(&mut t, Endpointing::Client);
        s.handle(ClientFrame::Audio(pcm(400, 8000)));
        let (_, next) = s.handle(ClientFrame::Audio(pcm(CLIENT_SILENCE_CEILING_MS - 200, 0)));
        assert_eq!(next, Next::Continue);
        let (out, next) = s.handle(ClientFrame::Audio(pcm(200, 0)));
        assert_eq!(next, Next::Close);
        assert_eq!(texts(&out).last().unwrap(), "final:hi");
    }

    #[test]
    fn endpointing_parses_from_the_query_value() {
        assert_eq!(Endpointing::parse(None), Some(Endpointing::Server));
        assert_eq!(
            Endpointing::parse(Some("server")),
            Some(Endpointing::Server)
        );
        assert_eq!(
            Endpointing::parse(Some("client")),
            Some(Endpointing::Client)
        );
        assert_eq!(Endpointing::parse(Some("both")), None);
    }

    #[test]
    fn a_transcriber_failure_is_reported_and_closes() {
        let mut t = Scripted::new(&["a", "b"]);
        t.fail_at = Some(1);
        let mut s = StreamSession::new(&mut t);
        let (out, next) = s.handle(ClientFrame::Audio(pcm(200, 8000)));
        assert_eq!(next, Next::Close);
        assert_eq!(
            texts(&out),
            ["partial:a", "error:transcription failed: cuda went away"]
        );
    }

    #[test]
    fn frames_serialise_to_the_wire_protocol() {
        assert_eq!(
            ServerFrame::Partial("hi".into()).to_json(),
            serde_json::json!({ "partial": true, "text": "hi" })
        );
        assert_eq!(
            ServerFrame::Final("hi".into()).to_json(),
            serde_json::json!({ "final": true, "text": "hi" })
        );
        assert_eq!(
            ServerFrame::Error("x".into()).to_json(),
            serde_json::json!({ "error": "x" })
        );
    }

    #[test]
    fn client_text_frames_parse_by_name() {
        assert_eq!(ClientFrame::from_text("end"), Some(ClientFrame::End));
        assert_eq!(
            ClientFrame::from_text(" cancel "),
            Some(ClientFrame::Cancel)
        );
        assert_eq!(ClientFrame::from_text("hello"), None);
    }

    #[test]
    fn pieces_normalise_to_plain_text() {
        assert_eq!(
            normalise("\u{2581}hello\u{2581}\u{2581}world  "),
            "hello world"
        );
        assert_eq!(normalise(" Hello Runa, please "), "Hello Runa, please");
    }
}
