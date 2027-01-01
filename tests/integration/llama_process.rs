//! The built binary's `llama-serve`: a llama process speaks its protocol on stdout and nothing
//! else, and a model it cannot load is a clear error, not a hang (`docs/engines/llama.md`).

use std::io::{BufReader, Read as _, Write as _};
use std::process::Stdio;
use studio_worker::llama_process::{ChildProgram, LlamaProcess, LlamaProcessError, LoadSpec};
use studio_worker::test_support::PATIENCE;

fn program() -> ChildProgram {
    let mut program = ChildProgram::this_executable().expect("this executable");
    program.program = env!("CARGO_BIN_EXE_studio-worker").into();
    program
}

#[test]
fn a_model_that_cannot_load_is_a_clear_error_on_a_clean_protocol() {
    let logs = studio_worker::test_support::capture(|| {
        let spec = LoadSpec {
            model: "missing".into(),
            model_path: "/nonexistent/missing.gguf".into(),
            projector_path: None,
            defaults: Default::default(),
        };
        let err = LlamaProcess::start(&program(), &spec)
            .err()
            .expect("nothing to load");
        assert!(matches!(err, LlamaProcessError::Failed { .. }), "{err:?}");
        let message = err.to_string();
        assert!(
            message.contains("/nonexistent/missing.gguf")
                || message.contains("no in-process llama engine"),
            "{message}"
        );
    });
    // Every line the process wrote was a protocol line: its logging never reached stdout raw.
    assert!(!logs.contains("pipe=\"stdout\""), "{logs}");
    assert!(logs.contains("op=\"start\""), "{logs}");
}

/// The daemon quotes what a llama process writes on stderr as llama.cpp's own words, so a failure
/// that the protocol told must not be printed there too.
#[test]
fn a_load_that_failed_is_told_over_the_protocol_alone() {
    let mut command = studio_worker::process::command(env!("CARGO_BIN_EXE_studio-worker"));
    command
        .arg("llama-serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("the built binary");
    let load = r#"{"type":"load","model":"missing","modelPath":"/nonexistent/missing.gguf","defaults":{"cfgScale":0,"steps":0,"width":0,"height":0}}"#;
    let mut stdin = child.stdin.take().expect("piped");
    writeln!(stdin, "{load}").expect("a process that reads");

    let (mut stdout, mut stderr) = (String::new(), String::new());
    let pipe = child.stdout.take().expect("piped");
    BufReader::new(pipe).read_to_string(&mut stdout).unwrap();
    let pipe = child.stderr.take().expect("piped");
    BufReader::new(pipe).read_to_string(&mut stderr).unwrap();

    let ended = studio_worker::process::ended_within(&mut child, PATIENCE);
    assert!(ended.is_some(), "the process goes once it has told");
    assert!(stdout.contains(r#""type":"failed""#), "{stdout}");
    assert_eq!(stderr, "");
}
