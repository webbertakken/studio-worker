//! `reflex-vocabulary.json` holds all that the worker may tell its makers of an error
//! (`docs/operations/error-reports.md`).  It is read out of the source, so a new sentence of the
//! worker is known without anybody listing it:
//!
//!     UPDATE_REFLEX_VOCABULARY=1 cargo test --test integration reflex_vocabulary

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use reflex_telemetry::Vocabulary;
use serde_json::json;
use studio_worker::error_reports::step_of_job;
use studio_worker::types::TaskKind;

/// What the machine of a person says, whatever the worker was doing.  It comes first, for it
/// explains more than what the worker was doing, and no release of the worker mends it.
const OF_THE_MACHINE: [(&str, &str); 14] = [
    ("No space left on device", "The disk is full."),
    ("There is not enough space on the disk", "The disk is full."),
    ("Read-only file system", "The disk cannot be written to."),
    (
        "Permission denied",
        "The worker may not use a file or a folder.",
    ),
    (
        "Access is denied",
        "The worker may not use a file or a folder.",
    ),
    (
        "Too many open files",
        "The computer has too many files open.",
    ),
    ("dns error", "The computer has no way to the network."),
    (
        "Network is unreachable",
        "The computer has no way to the network.",
    ),
    ("Connection refused", "A server took no connection."),
    (
        "Connection reset by peer",
        "A server broke the connection off.",
    ),
    ("operation timed out", "An answer took too long."),
    (
        "other programs hold it",
        "Other programs hold the memory of the graphics card.",
    ),
    ("cancelled", "Somebody stopped the job."),
    ("the client left", "Somebody stopped the job."),
];

/// What libraries say, which stands in no string of ours.
const OF_LIBRARIES: [&str; 5] = [
    "CUDA out of memory",
    "Cannot allocate memory",
    "No such file or directory",
    "error sending request for url",
    "error decoding response body",
];

/// Files whose errors are refusals: whoever asked for the job asked for what cannot be done.
const REFUSALS: [&str; 8] = [
    "audio_judge.rs",
    "engine/mod.rs",
    "engine/options.rs",
    "job_input.rs",
    "music.rs",
    "sound.rs",
    "task_limits.rs",
    "vision/",
];

/// What the person or their computer brought about, by a part of the sentence.
const OF_THE_PERSON: [&str; 14] = [
    "Vulkan runtime not available",
    "deadline passed",
    "is busy",
    "is disabled",
    "is switched off",
    "lender code",
    "must be a whole number of GB",
    "not enough disk space",
    "not in the local catal",
    "out of disk space",
    "parsing config.toml",
    "registration rejected",
    "registration revoked",
    "threshold must be",
];

/// Fewer letters than this around the blanks would be found in anything.
const FEWEST_LETTERS: usize = 12;

/// Reflex takes no longer sentence, so a longer one is told by how it begins.
const MOST_LETTERS: usize = 200;

const MACROS: [&str; 7] = [
    "error!(",
    "bail!(",
    "anyhow!(",
    "ensure!(",
    ".context(",
    "with_context(",
    "#[error(",
];

#[derive(Default)]
struct Found {
    steps: BTreeSet<String>,
    /// Each sentence, and whether the person's request caused it.
    sentences: BTreeMap<String, bool>,
}

fn files_in(folder: &Path, into: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_in(&path, into);
        } else if path.extension().is_some_and(|ending| ending == "rs") {
            into.push(path);
        }
    }
}

/// A string literal of a macro call, and the letter that stands before it.
struct Literal {
    text: String,
    before: char,
    /// What the field before it is called, as `op` in `op = "load"`.
    field: String,
}

/// The string literals between a macro's opening bracket and its closing one.
fn literals(call: &str) -> Vec<Literal> {
    let mut found = Vec::new();
    let (mut depth, mut at) = (1, 0);
    let bytes = call.as_bytes();
    while depth > 0 && at < bytes.len() {
        match bytes[at] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'/' if call[at..].starts_with("//") => {
                at += call[at..].find('\n').unwrap_or(0);
            }
            b'"' => {
                let start = at + 1;
                at = start;
                while bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                let head = call[..start - 1].trim_end();
                let field = head.trim_end_matches('=').trim_end();
                let name = field
                    .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                    .next();
                found.push(Literal {
                    text: unescaped(&call[start..at]),
                    before: head.chars().next_back().unwrap_or('('),
                    field: name.unwrap_or_default().to_string(),
                });
            }
            _ => {}
        }
        at += 1;
    }
    found
}

fn unescaped(text: &str) -> String {
    let mut plain = String::new();
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        if letter != '\\' {
            plain.push(letter);
            continue;
        }
        match letters.next() {
            Some('n') => plain.push('\n'),
            Some('\n') => while letters.next_if(|c| c.is_whitespace()).is_some() {},
            Some('u') => {
                let code: String = letters.by_ref().skip(1).take_while(|c| *c != '}').collect();
                plain.extend(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32));
            }
            Some(other) => plain.push(other),
            None => {}
        }
    }
    plain
}

/// `could not read {path}` as Reflex writes it, `could not read [path]`, up to its last word that is
/// always there.  `None` when too little of it is.
fn sentence(format: &str) -> Option<String> {
    let first_line = format.split('\n').next()?;
    let (mut words, mut letters, mut whole) = (String::new(), 0, 0);
    let mut rest = first_line;
    while let Some(letter) = rest.chars().next() {
        if rest.starts_with("{{") || rest.starts_with("}}") {
            words.push(letter);
            rest = &rest[2..];
        } else if letter == '{' {
            let (blank, after) = rest[1..].split_once('}')?;
            words.push_str(&format!("[{}]", name_of(blank)));
            rest = after;
            continue;
        } else {
            words.push(letter);
            rest = &rest[letter.len_utf8()..];
        }
        if letter.is_alphanumeric() {
            letters += 1;
            whole = words.len();
        }
    }
    words.truncate(whole);
    while words.chars().count() > MOST_LETTERS
        || words.matches('[').count() > words.matches(']').count()
    {
        words.truncate(words.rfind(' ')?);
    }
    let start = words.find(|c: char| c != ' ')?;
    (letters >= FEWEST_LETTERS).then(|| words[start..].to_string())
}

/// A blank is named by what stands in it, when that is a plain word.
fn name_of(blank: &str) -> String {
    let name = blank
        .split(':')
        .next()
        .unwrap_or_default()
        .replace('_', " ");
    let is_plain = |word: &str| word.len() > 1 && word.bytes().all(|b| b.is_ascii_lowercase());
    if name.split(' ').all(is_plain) {
        name
    } else {
        "value".into()
    }
}

/// The module of a tracing target, as `engine::sa3` of `studio_worker::engine::sa3`.
fn module(target: &str) -> Option<&str> {
    target.strip_prefix("studio_worker::")
}

fn read(name: &str, source: &str, found: &mut Found) {
    // What the tests of a file say is not told.
    let code = source.split("#[cfg(test)]\nmod ").next().unwrap_or(source);
    let own_target = code
        .split_once("TRACE_TARGET: &str = \"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(target, _)| target);
    let is_refusal = REFUSALS.iter().any(|refusal| name.starts_with(refusal));

    for opening in MACROS {
        for (at, _) in code.match_indices(opening) {
            let said = literals(&code[at + opening.len()..]);
            let is_event = opening == "error!(";
            let mut messages = said.iter().filter(|literal| literal.before != '=');
            let message = if is_event {
                messages.next_back()
            } else {
                messages.next()
            };
            if let Some(words) = message.and_then(|literal| sentence(&literal.text)) {
                *found.sentences.entry(words).or_insert(is_refusal) &= is_refusal;
            }
            if is_event {
                let named = |field: &str| said.iter().find(|literal| literal.field == field);
                let target = named("target").map(|literal| literal.text.as_str());
                if let Some(module) = target.or(own_target).and_then(module) {
                    found.steps.insert(module.to_string());
                    if let Some(op) = named("op") {
                        found.steps.insert(format!("{module} {}", op.text));
                    }
                }
            }
        }
    }
}

fn vocabulary() -> String {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    files_in(&source, &mut files);
    files.sort();

    let mut found = Found::default();
    found.steps.extend(TaskKind::ALL.map(step_of_job));
    found.steps.insert("update".into());
    for file in &files {
        let name = file
            .strip_prefix(&source)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let text = fs::read_to_string(file).unwrap().replace("\r\n", "\n");
        read(&name, &text, &mut found);
        // The step of a panic is its file.
        found.steps.insert(format!("src/{name}"));
    }

    let machine = OF_THE_MACHINE
        .iter()
        .map(|(words, means)| json!({ "words": words, "owner": "user", "means": means }));
    // The longest says the most, and the first that fits is told.
    let mut own: Vec<_> = found.sentences.iter().collect();
    own.sort_by_key(|(words, _)| std::cmp::Reverse(words.len()));
    let own = own.into_iter().map(|(words, is_refusal)| {
        let is_theirs = *is_refusal || OF_THE_PERSON.iter().any(|part| words.contains(part));
        json!({ "words": words, "owner": if is_theirs { "user" } else { "project" } })
    });
    let libraries = OF_LIBRARIES
        .iter()
        .map(|words| json!({ "words": words, "owner": "project" }));

    let steps: Vec<String> = ["run".to_string(), "panic".to_string()]
        .into_iter()
        .chain(found.steps)
        .collect();
    let all = json!({
        "users": "visits",
        "steps": steps,
        "platforms": ["linux", "macos", "windows"],
        "sentences": machine.chain(own).chain(libraries).collect::<Vec<_>>(),
    });
    serde_json::to_string_pretty(&all).unwrap() + "\n"
}

#[test]
fn the_vocabulary_is_what_the_source_says() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("reflex-vocabulary.json");
    let expected = vocabulary();
    if std::env::var_os("UPDATE_REFLEX_VOCABULARY").is_some() {
        fs::write(&file, &expected).unwrap();
    }
    let kept = fs::read_to_string(&file)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    assert!(
        kept == expected,
        "the source says something else than reflex-vocabulary.json: run \
         `UPDATE_REFLEX_VOCABULARY=1 cargo test --test integration reflex_vocabulary`"
    );
}

#[test]
fn the_worker_can_read_its_vocabulary() {
    let vocabulary = Vocabulary::from_json(&vocabulary()).unwrap();
    let told = |text: &str| vocabulary.sentence_in(text).map(str::to_string);
    assert_eq!(told("anna's own words"), None);
    assert_eq!(
        told("the runner failed (exit code 1): anna's words").as_deref(),
        Some("the runner failed")
    );
}

#[test]
fn a_format_string_becomes_a_sentence() {
    let of = |format| sentence(format);
    assert_eq!(
        of("could not read {path}").as_deref(),
        Some("could not read")
    );
    assert_eq!(
        of("the {job_id} went to {0:?} too often").as_deref(),
        Some("the [job id] went to [value] too often")
    );
    assert_eq!(
        of("a set {{of}} things\nand more").as_deref(),
        Some("a set {of} things")
    );
    assert_eq!(of("{}: {error}"), None);
    let long = of(&"a {long_word} and ".repeat(20)).unwrap();
    assert_eq!(long, "a [long word] and ".repeat(11) + "a");
}
