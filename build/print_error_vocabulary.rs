//! Prints all that the worker may tell of an error, without building the worker:
//!
//!     rustc --edition 2021 -o print-vocabulary build/print_error_vocabulary.rs && ./print-vocabulary src

mod error_vocabulary;

fn main() -> std::io::Result<()> {
    let source = std::env::args_os().nth(1).unwrap_or("src".into());
    print!("{}", error_vocabulary::vocabulary(source.as_ref())?);
    Ok(())
}
