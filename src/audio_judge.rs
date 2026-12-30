//! A hearing: one judge hears takes of a sound or a song and says how well each fits its brief
//! (`docs/engines/judges.md`, "The job"; the studio's `audio-judges.md` is the
//! contract).
//!
//! [`check`] refuses what no judge can hear, [`Hearing`] is the answer every engine gives, and
//! [`synthetic`] is the GPU-free stand-in, so a hearing runs end to end in CI.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::types::{AudioJudgeParams, JudgeQuestion, JudgeSubject, JudgeTake};

/// Most characters of a brief.
pub const MAX_BRIEF_CHARS: usize = 4_000;
/// Most questions in one hearing.
pub const MAX_QUESTIONS: usize = 16;
/// Most characters of one question.
pub const MAX_ASK_CHARS: usize = 200;
/// Most captions of the wanted sound.
pub const MAX_CAPTIONS: usize = 6;
/// Most characters of one caption.
pub const MAX_CAPTION_CHARS: usize = 400;
/// Most takes in one hearing.
pub const MAX_TAKES: usize = 64;
/// Most takes in one hearing when they are songs.
pub const MAX_SONGS: usize = 24;
/// Most takes a judge writes notes on.
pub const MAX_NOTES: u32 = 24;
/// Bytes of a take's print: the sound's embedding, one signed byte a dimension.
pub const PRINT_BYTES: usize = 512;
/// Equal parts of a song its shape is drawn from.
pub const SHAPE_PARTS: usize = 200;

/// A hearing no judge can hold, however often it is tried: a permanent failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Refusal(pub String);

/// What a judge answers: the result of an `audio_judge` job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hearing {
    /// The pipeline that heard.
    pub judge: String,
    /// The probability of yes silence was given, by question.
    pub silence: BTreeMap<String, f64>,
    pub takes: Vec<Verdict>,
    pub seconds: f64,
}

/// What the judge says of one take.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Verdict {
    /// The take could not be read; the others were heard.
    Failed {
        id: String,
        failed: String,
    },
    Heard(Box<Heard>),
}

/// One take, heard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Heard {
    pub id: String,
    /// The probability of yes, by question.
    pub answers: BTreeMap<String, f64>,
    /// The likeness of the sound and the captions; none without captions.
    pub likeness: Option<f64>,
    pub production: f64,
    pub enjoyment: f64,
    /// [`PRINT_BYTES`] signed bytes, base64.
    pub print: String,
    pub measured: Measured,
    /// What the judge heard, and one thing to change: on the best takes, when notes were asked.
    pub heard: Option<String>,
    pub change: Option<String>,
}

/// What is measured of a take, on the file as it came (`docs/engines/judges.md`, "What is
/// measured").  Every level is in dB.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Measured {
    pub seconds: f64,
    /// LUFS, over the whole.
    pub loudness: f64,
    /// dBFS.
    pub peak: f64,
    /// The share of samples at full scale.
    pub clipped: f64,
    /// Seconds until it sounds.
    pub starts_at: f64,
    /// How far its last 50 ms lie under its loudest 50 ms.
    pub ends_under: f64,
    /// How far what lies above 8 kHz is under the whole; none when nothing is there.
    pub high_under: Option<f64>,
    /// Of a song alone.
    pub music: Option<MeasuredMusic>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MeasuredMusic {
    /// None when no beat is clear.
    pub bpm: Option<f64>,
    /// `A minor`, `B♭ major`; none when no key is clear.
    pub key: Option<String>,
    /// LUFS of its loud and its soft passages, over windows of 3 s.
    pub loudest: f64,
    pub softest: f64,
    /// How far its last and its first 50 ms differ.
    pub seam: f64,
    /// The loudest sample in each of [`SHAPE_PARTS`] equal parts, 0 to 100 against the loudest of all.
    pub shape: Vec<u8>,
}

impl Verdict {
    pub fn id(&self) -> &str {
        match self {
            Verdict::Failed { id, .. } => id,
            Verdict::Heard(heard) => &heard.id,
        }
    }
}

/// Refuse a hearing outside the contract's limits.
pub fn check(params: &AudioJudgeParams) -> Result<(), Refusal> {
    let refuse = |why: String| Err(Refusal(why));
    let brief = params.brief.trim().chars().count();
    if !(1..=MAX_BRIEF_CHARS).contains(&brief) {
        return refuse(format!(
            "a brief has 1 to {MAX_BRIEF_CHARS} characters, not {brief}"
        ));
    }
    if !(1..=MAX_QUESTIONS).contains(&params.questions.len()) {
        return refuse(format!(
            "a hearing asks 1 to {MAX_QUESTIONS} questions, not {}",
            params.questions.len()
        ));
    }
    for question in &params.questions {
        let ask = question.ask.trim().chars().count();
        if !(1..=MAX_ASK_CHARS).contains(&ask) {
            return refuse(format!(
                "question {:?} has 1 to {MAX_ASK_CHARS} characters, not {ask}",
                question.id
            ));
        }
    }
    if params.captions.len() > MAX_CAPTIONS {
        return refuse(format!(
            "a hearing carries at most {MAX_CAPTIONS} captions, not {}",
            params.captions.len()
        ));
    }
    for caption in &params.captions {
        let length = caption.trim().chars().count();
        if !(1..=MAX_CAPTION_CHARS).contains(&length) {
            return refuse(format!(
                "a caption has 1 to {MAX_CAPTION_CHARS} characters, not {length}"
            ));
        }
    }
    let most = match params.subject {
        JudgeSubject::Sound => MAX_TAKES,
        JudgeSubject::Music => MAX_SONGS,
    };
    if !(1..=most).contains(&params.takes.len()) {
        return refuse(format!(
            "a hearing of {} has 1 to {most} takes, not {}",
            params.subject.plural(),
            params.takes.len()
        ));
    }
    if params.notes > MAX_NOTES {
        return refuse(format!(
            "a judge writes notes on at most {MAX_NOTES} takes, not {}",
            params.notes
        ));
    }
    distinct("question", params.questions.iter().map(|q| q.id.as_str()))?;
    distinct("take", params.takes.iter().map(|t| t.id.as_str()))
}

fn distinct<'a>(what: &str, ids: impl Iterator<Item = &'a str>) -> Result<(), Refusal> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if id.is_empty() {
            return Err(Refusal(format!("a {what} has no id")));
        }
        if !seen.insert(id) {
            return Err(Refusal(format!("two {what}s have the id {id:?}")));
        }
    }
    Ok(())
}

/// The format a take's bytes say they have: `wav`, `flac`, `mp3` or `ogg`.
pub fn sniff_audio_extension(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => Some("wav"),
        [b'f', b'L', b'a', b'C', ..] => Some("flac"),
        [b'O', b'g', b'g', b'S', ..] => Some("ogg"),
        [b'I', b'D', b'3', ..] => Some("mp3"),
        // An MPEG frame: eleven set bits, layer III.
        [0xff, second, ..] if second & 0xe6 == 0xe2 => Some("mp3"),
        _ => None,
    }
}

/// A take's bytes and the format they have, or why it cannot be heard.
pub fn read_take(take: &JudgeTake) -> Result<(Vec<u8>, &'static str), String> {
    if let Some(why) = &take.unread {
        return Err(why.clone());
    }
    let bytes = crate::job_input::audio(&take.url).map_err(|e| format!("{e:#}"))?;
    let extension = sniff_audio_extension(&bytes)
        .ok_or_else(|| "not a WAV, FLAC, MP3 or OGG file".to_string())?;
    Ok((bytes, extension))
}

/// Refuse a hearing in which no take could be heard, naming why the first could not.
pub fn refuse_deaf(takes: &[Verdict]) -> Result<(), Refusal> {
    if takes.iter().any(|t| matches!(t, Verdict::Heard(_))) {
        return Ok(());
    }
    let why = takes
        .iter()
        .find_map(|take| match take {
            Verdict::Failed { failed, .. } => Some(failed.as_str()),
            Verdict::Heard(_) => None,
        })
        .unwrap_or("there are none");
    Err(Refusal(format!("no take could be heard: {why}")))
}

/// Check that `hearing` answers `params`: every take once and in order, every question of each,
/// probabilities, and a print of the agreed size.
pub fn check_hearing(hearing: &Hearing, params: &AudioJudgeParams) -> Result<(), String> {
    let asked: BTreeSet<&str> = params.questions.iter().map(|q| q.id.as_str()).collect();
    let answers_all = |what: &str, answers: &BTreeMap<String, f64>| {
        if answers.keys().map(String::as_str).ne(asked.iter().copied()) {
            return Err(format!("{what} does not answer every question once"));
        }
        match answers.iter().find(|(_, p)| !(0.0..=1.0).contains(*p)) {
            Some((id, p)) => Err(format!("{what} answers {id:?} with {p}, not a probability")),
            None => Ok(()),
        }
    };
    answers_all("silence", &hearing.silence)?;
    let ids: Vec<&str> = hearing.takes.iter().map(Verdict::id).collect();
    let wanted: Vec<&str> = params.takes.iter().map(|t| t.id.as_str()).collect();
    if ids != wanted {
        return Err(format!("the judge answered takes {ids:?}, not {wanted:?}"));
    }
    for take in &hearing.takes {
        let Verdict::Heard(heard) = take else {
            continue;
        };
        let what = format!("take {:?}", heard.id);
        answers_all(&what, &heard.answers)?;
        if let Some(music) = &heard.measured.music {
            if music.shape.len() != SHAPE_PARTS || music.shape.iter().any(|loud| *loud > 100) {
                return Err(format!(
                    "{what} has a shape that is not {SHAPE_PARTS} numbers of 0 to 100"
                ));
            }
        }
        let print = base64::engine::general_purpose::STANDARD
            .decode(&heard.print)
            .map_err(|e| format!("{what} has an unreadable print: {e}"))?;
        if print.len() != PRINT_BYTES {
            return Err(format!(
                "{what} has a print of {} bytes, not {PRINT_BYTES}",
                print.len()
            ));
        }
    }
    Ok(())
}

/// A number from 0 to 1 that follows from `parts` alone.
fn chance(parts: &[&[u8]]) -> f64 {
    let digest = digest(parts);
    let head = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
    f64::from(head) / f64::from(u32::MAX)
}

fn digest(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// The mean probability of the wanted answers: which takes the synthetic judge writes notes on.
fn wanted_mean(answers: &BTreeMap<String, f64>, questions: &[JudgeQuestion]) -> f64 {
    let sum: f64 = questions
        .iter()
        .map(|q| q.wants.probability(answers[&q.id]))
        .sum();
    sum / questions.len() as f64
}

/// A hearing made up from the takes' bytes and the words asked: the same bytes and words always
/// answer the same.
pub fn synthetic(params: &AudioJudgeParams) -> Result<Hearing, Refusal> {
    check(params)?;
    let answers = |bytes: &[u8]| -> BTreeMap<String, f64> {
        params
            .questions
            .iter()
            .map(|q| (q.id.clone(), chance(&[b"answer", bytes, q.ask.as_bytes()])))
            .collect()
    };
    let mut takes: Vec<Verdict> = params
        .takes
        .iter()
        .map(|take| match read_take(take) {
            Err(failed) => Verdict::Failed {
                id: take.id.clone(),
                failed,
            },
            Ok((bytes, _)) => Verdict::Heard(Box::new(Heard {
                id: take.id.clone(),
                answers: answers(&bytes),
                likeness: (!params.captions.is_empty())
                    .then(|| chance(&[b"likeness", &bytes, params.captions.join("\n").as_bytes()])),
                production: 1.0 + 9.0 * chance(&[b"production", &bytes]),
                enjoyment: 1.0 + 9.0 * chance(&[b"enjoyment", &bytes]),
                print: synthetic_print(&bytes),
                measured: synthetic_measures(&bytes, params.subject),
                heard: None,
                change: None,
            })),
        })
        .collect();
    refuse_deaf(&takes)?;
    let mut heard: Vec<&mut Heard> = takes
        .iter_mut()
        .filter_map(|take| match take {
            Verdict::Heard(heard) => Some(heard.as_mut()),
            Verdict::Failed { .. } => None,
        })
        .collect();
    heard.sort_by(|a, b| {
        wanted_mean(&b.answers, &params.questions)
            .total_cmp(&wanted_mean(&a.answers, &params.questions))
    });
    for take in heard.into_iter().take(params.notes as usize) {
        take.heard = Some(format!("A synthetic {}.", params.subject.as_str()));
        take.change = Some("Nothing: a synthetic judge hears no fault.".into());
    }
    Ok(Hearing {
        judge: "synthetic_judge".into(),
        silence: answers(b""),
        takes,
        seconds: 0.0,
    })
}

fn synthetic_measures(bytes: &[u8], subject: JudgeSubject) -> Measured {
    let of = |what: &str| chance(&[what.as_bytes(), bytes]);
    Measured {
        seconds: 0.1 + of("seconds"),
        loudness: -30.0 + 20.0 * of("loudness"),
        peak: -6.0 * of("peak"),
        clipped: 0.0,
        starts_at: 0.01 * of("starts at"),
        ends_under: 60.0 * of("ends under"),
        high_under: Some(40.0 * of("high under")),
        music: (subject == JudgeSubject::Music).then(|| MeasuredMusic {
            bpm: Some((60.0 + 100.0 * of("bpm")).round()),
            key: Some("C major".into()),
            loudest: -12.0,
            softest: -24.0,
            seam: 6.0 * of("seam"),
            shape: (0..SHAPE_PARTS)
                .map(|part| (100.0 * of(&format!("shape {part}"))).round() as u8)
                .collect(),
        }),
    }
}

fn synthetic_print(bytes: &[u8]) -> String {
    let print: Vec<u8> = (0u8..)
        .flat_map(|block| digest(&[b"print", bytes, &[block]]))
        .take(PRINT_BYTES)
        .collect();
    base64::engine::general_purpose::STANDARD.encode(print)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{JudgeAnswer, Task, TaskKind};
    use serde_json::json;

    fn wav(seed: u8) -> String {
        let bytes = crate::sound::synthetic(&crate::types::SoundParams {
            prompt: format!("take {seed}"),
            seconds: 0.2,
            seed: Some(seed.into()),
            looped: false,
            ext: "wav".into(),
            init_audio_url: None,
            denoise: None,
        })
        .unwrap();
        data_url(&bytes)
    }

    fn data_url(bytes: &[u8]) -> String {
        format!(
            "data:audio/wav;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )
    }

    fn take(id: &str, url: String) -> JudgeTake {
        JudgeTake {
            id: id.into(),
            url,
            unread: None,
        }
    }

    fn hearing() -> AudioJudgeParams {
        AudioJudgeParams {
            subject: JudgeSubject::Sound,
            brief: "A card laid on felt.".into(),
            questions: vec![
                JudgeQuestion {
                    id: "dry-knock".into(),
                    ask: "Is it a dry knock?".into(),
                    wants: JudgeAnswer::Yes,
                },
                JudgeQuestion {
                    id: "voice".into(),
                    ask: "Is there a voice?".into(),
                    wants: JudgeAnswer::No,
                },
            ],
            captions: vec!["A card slaps onto felt.".into()],
            takes: vec![take("a1", wav(1)), take("a2", wav(2)), take("a3", wav(3))],
            notes: 1,
        }
    }

    fn heard(verdict: &Verdict) -> &Heard {
        match verdict {
            Verdict::Heard(heard) => heard,
            Verdict::Failed { failed, .. } => panic!("not heard: {failed}"),
        }
    }

    #[test]
    fn reads_the_contracts_task() {
        let task: Task = serde_json::from_value(json!({
            "kind": "audio_judge",
            "subject": "music",
            "brief": "A tavern at night.",
            "questions": [{ "id": "calm", "ask": "Is it calm?", "wants": "yes" }],
            "takes": [{ "id": "a", "url": "https://example.com/a.mp3" }]
        }))
        .unwrap();
        assert_eq!(task.kind(), TaskKind::AudioJudge);
        let Task::AudioJudge(params) = task else {
            panic!("another kind")
        };
        assert_eq!(params.subject, JudgeSubject::Music);
        assert!(params.captions.is_empty());
        assert_eq!(params.notes, 0);
    }

    #[test]
    fn what_the_sender_calls_unread_is_not_read_from_the_wire() {
        let take: JudgeTake =
            serde_json::from_value(json!({ "id": "a", "url": "u", "unread": "no" })).unwrap();
        assert_eq!(take.unread, None);
    }

    #[test]
    fn hears_every_take_the_same_way_twice() {
        let first = synthetic(&hearing()).unwrap();
        assert_eq!(first, synthetic(&hearing()).unwrap());
        check_hearing(&first, &hearing()).unwrap();
        assert_ne!(
            heard(&first.takes[0]).answers,
            heard(&first.takes[1]).answers
        );
        assert_ne!(heard(&first.takes[0]).print, heard(&first.takes[1]).print);
    }

    #[test]
    fn answers_in_the_contracts_words() {
        let json = serde_json::to_value(synthetic(&hearing()).unwrap()).unwrap();
        assert_eq!(json["judge"], "synthetic_judge");
        assert!(json["silence"]["dry-knock"].is_number());
        let take = &json["takes"][0];
        for field in [
            "id",
            "answers",
            "likeness",
            "production",
            "enjoyment",
            "print",
            "measured",
            "heard",
            "change",
        ] {
            assert!(take.get(field).is_some(), "{field}");
        }
    }

    #[test]
    fn measures_music_of_songs_alone() {
        let mut params = hearing();
        assert_eq!(
            heard(&synthetic(&params).unwrap().takes[0]).measured.music,
            None
        );
        params.subject = JudgeSubject::Music;
        let json = serde_json::to_value(synthetic(&params).unwrap()).unwrap();
        let measured = &json["takes"][0]["measured"];
        for field in [
            "seconds",
            "loudness",
            "peak",
            "clipped",
            "startsAt",
            "endsUnder",
            "highUnder",
        ] {
            assert!(measured[field].is_number(), "{field}");
        }
        for field in ["bpm", "loudest", "softest", "seam"] {
            assert!(measured["music"][field].is_number(), "{field}");
        }
        assert_eq!(measured["music"]["key"], "C major");
        assert_eq!(measured["music"]["shape"].as_array().unwrap().len(), 200);
        let mut said = synthetic(&params).unwrap();
        check_hearing(&said, &params).unwrap();
        let Verdict::Heard(first) = &mut said.takes[0] else {
            unreachable!()
        };
        first.measured.music.as_mut().unwrap().shape.pop();
        assert!(check_hearing(&said, &params).unwrap_err().contains("shape"));
    }

    #[test]
    fn writes_notes_on_the_best_takes_only() {
        let mut params = hearing();
        params.questions.truncate(1);
        let said = synthetic(&params).unwrap();
        let best = said
            .takes
            .iter()
            .map(heard)
            .max_by(|a, b| a.answers["dry-knock"].total_cmp(&b.answers["dry-knock"]))
            .unwrap();
        for take in said.takes.iter().map(heard) {
            assert_eq!(take.heard.is_some(), take.id == best.id);
            assert_eq!(take.change.is_some(), take.id == best.id);
        }
    }

    #[test]
    fn has_no_likeness_without_captions() {
        let mut params = hearing();
        params.captions.clear();
        assert_eq!(heard(&synthetic(&params).unwrap().takes[0]).likeness, None);
    }

    #[test]
    fn a_take_that_cannot_be_read_fails_alone() {
        let mut params = hearing();
        params.takes[1].url = data_url(b"plain words");
        params.takes[2].unread = Some("it could not be fetched".into());
        let said = synthetic(&params).unwrap();
        check_hearing(&said, &params).unwrap();
        assert!(matches!(&said.takes[0], Verdict::Heard(_)));
        let json = serde_json::to_value(&said.takes).unwrap();
        assert_eq!(
            json[1],
            json!({ "id": "a2", "failed": "not a WAV, FLAC, MP3 or OGG file" })
        );
        assert_eq!(
            json[2],
            json!({ "id": "a3", "failed": "it could not be fetched" })
        );
    }

    #[test]
    fn a_hearing_without_one_readable_take_is_refused_for_good() {
        let mut params = hearing();
        for take in &mut params.takes {
            take.url = data_url(b"plain words");
        }
        let refusal = synthetic(&params).unwrap_err();
        assert!(refusal.0.contains("not a WAV"), "{refusal}");
        assert!(crate::runtime::is_permanent_failure(&refusal.into()));
    }

    #[test]
    fn refuses_what_is_outside_the_limits() {
        type Change = fn(&mut AudioJudgeParams);
        let cases: [(Change, &str); 17] = [
            (|p| p.brief = "x".repeat(4_001), "1 to 4000 characters"),
            (|p| p.brief = " ".into(), "1 to 4000 characters"),
            (|p| p.captions = vec![String::new()], "1 to 400 characters"),
            (
                |p| p.captions = vec!["x".repeat(401)],
                "1 to 400 characters",
            ),
            (|p| p.questions.clear(), "1 to 16 questions"),
            (
                |p| p.questions = vec![p.questions[0].clone(); 17],
                "1 to 16 questions",
            ),
            (|p| p.questions[0].ask = " ".into(), "1 to 200 characters"),
            (
                |p| p.questions[0].ask = "x".repeat(201),
                "1 to 200 characters",
            ),
            (|p| p.questions[1].id = "dry-knock".into(), "two questions"),
            (
                |p| p.questions[1].id = String::new(),
                "a question has no id",
            ),
            (|p| p.captions = vec!["x".into(); 7], "at most 6 captions"),
            (|p| p.takes.clear(), "sounds has 1 to 64 takes"),
            (
                |p| p.takes = vec![p.takes[0].clone(); 65],
                "sounds has 1 to 64 takes",
            ),
            (|p| p.takes[1].id = "a1".into(), "two takes"),
            (|p| p.takes[1].id = String::new(), "a take has no id"),
            (|p| p.notes = 25, "at most 24 takes"),
            (
                |p| {
                    p.subject = JudgeSubject::Music;
                    p.takes = vec![p.takes[0].clone(); 25];
                },
                "songs has 1 to 24 takes",
            ),
        ];
        for (change, says) in cases {
            let mut params = hearing();
            change(&mut params);
            let refusal = check(&params).unwrap_err();
            assert!(refusal.0.contains(says), "{refusal} lacks {says:?}");
        }
        check(&hearing()).unwrap();
    }

    #[test]
    fn knows_the_four_formats_by_their_bytes() {
        for (bytes, extension) in [
            (b"RIFF\0\0\0\0WAVE".as_slice(), Some("wav")),
            (b"fLaC\0", Some("flac")),
            (b"OggS\0", Some("ogg")),
            (b"ID3\x04", Some("mp3")),
            (b"\xff\xfb\x90\x00", Some("mp3")),
            (b"\xff\xf3\x90\x00", Some("mp3")),
            (b"\xff\xf1\x50\x80", None), // AAC
            (b"RIFF\0\0\0\0WEBP", None),
            (b"", None),
        ] {
            assert_eq!(sniff_audio_extension(bytes), extension, "{bytes:?}");
        }
    }

    #[test]
    fn an_answer_that_is_not_the_contracts_is_named() {
        type Change = fn(&mut Hearing);
        fn first(hearing: &mut Hearing) -> &mut Heard {
            match &mut hearing.takes[0] {
                Verdict::Heard(heard) => heard,
                Verdict::Failed { .. } => unreachable!(),
            }
        }
        let cases: [(Change, &str); 6] = [
            (|h| h.silence.clear(), "silence"),
            (|h| h.takes.swap(0, 1), "answered takes"),
            (|h| first(h).answers.clear(), "every question"),
            (
                |h| *first(h).answers.get_mut("voice").unwrap() = f64::NAN,
                "not a probability",
            ),
            (|h| first(h).print = "AAAA".into(), "3 bytes"),
            (|h| first(h).print = "?".into(), "unreadable print"),
        ];
        for (change, says) in cases {
            let mut said = synthetic(&hearing()).unwrap();
            change(&mut said);
            let why = check_hearing(&said, &hearing()).unwrap_err();
            assert!(why.contains(says), "{why} lacks {says:?}");
        }
    }
}
