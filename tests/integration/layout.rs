//! Keeps the integration suite a single binary: no `tests/*.rs` files,
//! and every module file here declared in `main.rs`.  Keeps the tests from racing for a program too.

use std::fs;
use std::path::{Path, PathBuf};

fn tests_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

fn rust_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".rs"))
        .collect();
    names.sort();
    names
}

#[test]
fn no_test_files_outside_the_integration_binary() {
    let stray = rust_files(&tests_dir());
    assert!(
        stray.is_empty(),
        "each tests/*.rs file links a separate test binary; move {stray:?} into \
         tests/integration/ and declare it in tests/integration/main.rs"
    );
}

#[test]
fn every_integration_module_is_declared() {
    let dir = tests_dir().join("integration");
    let main = fs::read_to_string(dir.join("main.rs")).unwrap();
    let undeclared: Vec<String> = rust_files(&dir)
        .into_iter()
        .filter(|name| name != "main.rs")
        .filter(|name| {
            let module = name.trim_end_matches(".rs");
            !main
                .lines()
                .any(|line| line.trim() == format!("mod {module};"))
        })
        .collect();
    assert!(
        undeclared.is_empty(),
        "{undeclared:?} in tests/integration/ never compile; declare them in main.rs"
    );
}

fn sources_in(dir: &Path, into: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources_in(&path, into);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            into.push(path);
        }
    }
}

/// What is test code of `source`: all of a file of tests, else what follows its first `#[cfg(test)]`.
fn test_code<'a>(path: &Path, source: &'a str) -> &'a str {
    if path.starts_with(tests_dir()) || path.to_string_lossy().ends_with("tests.rs") {
        return source;
    }
    ["#[cfg(test)]", "#[cfg(all(test"]
        .iter()
        .filter_map(|start| source.find(start))
        .min()
        .map_or("", |start| &source[start..])
}

#[test]
fn no_test_writes_a_program_by_hand() {
    let by_hand = concat!("from_mode(", "0o755)");
    let mut files = Vec::new();
    sources_in(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    sources_in(&tests_dir(), &mut files);
    let mut racing: Vec<PathBuf> = files
        .into_iter()
        .filter(|path| test_code(path, &fs::read_to_string(path).unwrap()).contains(by_hand))
        .collect();
    racing.sort();
    assert!(
        racing.is_empty(),
        "a program that a test writes itself fails now and then to start (\"Text file busy\"); \
         write it with test_support::write_program: {racing:?}"
    );
}
