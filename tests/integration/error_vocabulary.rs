//! What the build reads out of the source is what Reflex takes, and what the worker tells by.

#[path = "../../build/error_vocabulary.rs"]
mod generated;

use std::path::Path;

use reflex_telemetry::Vocabulary;
use serde_json::Value;
use studio_worker::error_reports::step_of_job;
use studio_worker::types::TaskKind;

fn json() -> String {
    generated::vocabulary(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src")).unwrap()
}

fn texts<'a>(list: &'a Value, field: Option<&str>) -> Vec<&'a str> {
    let text = |one: &'a Value| field.map_or(one, |field| &one[field]).as_str().unwrap();
    list.as_array().unwrap().iter().map(text).collect()
}

/// What Reflex refuses, it refuses at a release: `packages/messages/src/vocabulary.ts` there.
#[test]
fn reflex_takes_it() {
    let all: Value = serde_json::from_str(&json()).unwrap();
    let (steps, words) = (
        texts(&all["steps"], None),
        texts(&all["sentences"], Some("words")),
    );
    for list in [&steps, &words] {
        assert!(!list.is_empty() && list.len() <= 5000);
        for text in list {
            assert!((1..=200).contains(&text.chars().count()), "{text}");
        }
    }
    assert!(json().len() < 1024 * 1024);
}

#[test]
fn it_has_the_steps_that_the_worker_tells() {
    let all: Value = serde_json::from_str(&json()).unwrap();
    let steps = texts(&all["steps"], None);
    let jobs = TaskKind::ALL.map(step_of_job);
    let others = ["run", "panic", "update", "lifecycle unload", "src/host.rs"];
    for step in jobs.iter().map(String::as_str).chain(others) {
        assert!(steps.contains(&step), "{step}");
    }
}

#[test]
fn the_worker_can_read_it() {
    let vocabulary = Vocabulary::from_json(&json()).unwrap();
    let told = |text: &str| vocabulary.sentence_in(text).map(str::to_string);
    assert_eq!(told("anna's own words"), None);
    assert_eq!(
        told("the runner failed (exit code 1): anna's words").as_deref(),
        Some("the runner failed")
    );
}

#[test]
fn a_format_string_becomes_a_sentence() {
    let of = generated::sentence;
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

#[test]
fn a_file_that_reads_like_no_other_breaks_no_build() {
    let folder = tempfile::tempdir().unwrap();
    let odd = "fn a() { bail!(\"it never ends and says \\\" so); }\r\nlet b = '\"'; error!(";
    std::fs::write(folder.path().join("odd.rs"), odd).unwrap();
    let json = generated::vocabulary(folder.path()).unwrap();
    assert!(serde_json::from_str::<Value>(&json).is_ok(), "{json}");
}

#[test]
fn what_tests_say_is_left_out_and_what_follows_them_is_kept() {
    let source = r#"
#[cfg(test)]
mod apply_tests;
fn a() { bail!("the first real failure") }
#[cfg(test)]
pub(crate) mod tests {
    fn b() { bail!("a failure of a test") }
}
fn c() { bail!("the second real failure") }
#[cfg(all(test, unix))]
#[allow(dead_code)]
mod more_tests {
    fn d() { bail!("another failure of a test") }
}
"#;
    for source in [source.to_string(), source.replace('\n', "\r\n")] {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.rs"), source).unwrap();
        let json = generated::vocabulary(folder.path()).unwrap();
        for real in ["the first real failure", "the second real failure"] {
            assert!(json.contains(real), "{real}");
        }
        assert!(!json.contains("of a test"), "{json}");
    }
}
