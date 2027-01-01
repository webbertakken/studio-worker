//! All that the worker may tell its makers of an error (`docs/operations/error-reports.md`), read out
//! of the source.  `build.rs` puts it into the binary, and `print_error_vocabulary.rs` hands it to
//! Reflex at a release, so a new sentence of the worker is known without anybody listing it.
//!
//! It needs nothing but the standard library, so a release prints it without a build.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{fs, io};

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

fn files_in(folder: &Path, into: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            files_in(&path, into)?;
        } else if path.extension().is_some_and(|ending| ending == "rs") {
            into.push(path);
        }
    }
    Ok(())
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
                while at < bytes.len() && bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                let head = call[..start - 1].trim_end();
                let field = head.trim_end_matches('=').trim_end();
                let name = field
                    .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                    .next();
                found.push(Literal {
                    text: unescaped(call.get(start..at).unwrap_or_default()),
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
pub fn sentence(format: &str) -> Option<String> {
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

/// The kinds of jobs, as `TaskKind::as_str` in `types.rs` names them.
fn jobs(types: &str) -> impl Iterator<Item = String> + '_ {
    types
        .lines()
        .filter_map(|line| line.trim().strip_prefix("TaskKind::")?.split_once("=> \""))
        .filter_map(|(_, name)| name.strip_suffix("\","))
        .map(|name| format!("job {}", name.replace('_', " ")))
}

/// The module of a tracing target, as `engine::sa3` of `studio_worker::engine::sa3`.
fn module(target: &str) -> Option<&str> {
    target.strip_prefix("studio_worker::")
}

/// `source` without its test modules: what tests say is not told.  A module ends at the first `}`
/// that stands at the start of a line, as `cargo fmt` writes it.
fn without_tests(source: &str) -> String {
    let mut lines = source.lines();
    let mut code = String::new();
    while let Some(line) = lines.next() {
        let mut item = vec![line];
        if ["#[cfg(test)]", "#[cfg(all(test,"]
            .iter()
            .any(|test| line.starts_with(test))
        {
            // The item itself, past any other attribute.
            item.extend(lines.by_ref().take(1));
            while item.last().is_some_and(|last| last.starts_with("#[")) {
                let Some(next) = lines.next() else { break };
                item.push(next);
            }
            let named = item.last().copied().unwrap_or_default();
            let bare = named
                .trim_start_matches("pub(crate) ")
                .trim_start_matches("pub ");
            if bare.starts_with("mod ") {
                if named.ends_with('{') {
                    lines.by_ref().find(|line| line.starts_with('}'));
                }
                continue;
            }
        }
        for line in item {
            code.push_str(line);
            code.push('\n');
        }
    }
    code
}

fn read(name: &str, source: &str, found: &mut Found) {
    let code = without_tests(source);
    let code = code.as_str();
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

/// The vocabulary as the JSON that Reflex reads, of the source in this folder.
pub fn vocabulary(source: &Path) -> io::Result<String> {
    let mut files = Vec::new();
    files_in(source, &mut files)?;
    files.sort();

    let mut found = Found::default();
    found.steps.insert("update".into());
    for file in &files {
        let name = file.strip_prefix(source).unwrap_or(file);
        let name = name.to_string_lossy().replace('\\', "/");
        let text = fs::read_to_string(file)?.replace("\r\n", "\n");
        if name == "types.rs" {
            found.steps.extend(jobs(&text));
        }
        read(&name, &text, &mut found);
        // The step of a panic is its file.
        found.steps.insert(format!("src/{name}"));
    }

    // The longest says the most, and the first that fits is told.
    let mut own: Vec<_> = found.sentences.iter().collect();
    own.sort_by_key(|(words, _)| std::cmp::Reverse(words.len()));

    let mut sentences: Vec<String> = OF_THE_MACHINE
        .iter()
        .map(|(words, means)| {
            let (words, means) = (quoted(words), quoted(means));
            format!(r#"{{"words":{words},"owner":"user","means":{means}}}"#)
        })
        .collect();
    sentences.extend(own.into_iter().map(|(words, is_refusal)| {
        let is_theirs = *is_refusal || OF_THE_PERSON.iter().any(|part| words.contains(part));
        owned(words, if is_theirs { "user" } else { "project" })
    }));
    sentences.extend(OF_LIBRARIES.iter().map(|words| owned(words, "project")));

    let steps: Vec<String> = ["run", "panic"]
        .into_iter()
        .chain(found.steps.iter().map(String::as_str))
        .map(quoted)
        .collect();
    Ok(format!(
        "{{\n\"users\":\"visits\",\n\"platforms\":[\"linux\",\"macos\",\"windows\"],\n\"steps\":[\n{}\n],\n\"sentences\":[\n{}\n]\n}}\n",
        steps.join(",\n"),
        sentences.join(",\n")
    ))
}

fn owned(words: &str, owner: &str) -> String {
    format!(r#"{{"words":{},"owner":"{owner}"}}"#, quoted(words))
}

/// A text as JSON writes it.
fn quoted(text: &str) -> String {
    let mut json = String::from('"');
    for letter in text.chars() {
        match letter {
            '"' | '\\' => json.extend(['\\', letter]),
            letter if letter.is_control() => {
                json.push_str(&format!("\\u{:04x}", u32::from(letter)))
            }
            letter => json.push(letter),
        }
    }
    json.push('"');
    json
}
