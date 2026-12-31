//! Why a model process of the music service failed, from the log it writes itself.
//!
//! The service's own output names only the log (`see .../logs/lm.log`): vLLM writes its root cause
//! there and nowhere else.  See docs/engines/acemusic.md#the-warm-service.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The most read of one log: a start writes a few hundred lines.  Safe range 256 KiB..=16 MiB.
const MOST_READ: u64 = 4 * 1024 * 1024;
/// The most characters quoted of one exception: vLLM lists every weight it misses.  Safe range
/// 200..=2 000.
const MOST_QUOTED: usize = 500;

/// The model processes' logs (`lm.log`, `audio.log`, ...) as they were before a start: they only
/// grow, so what lies past these sizes is what the start wrote.
pub struct ModelLogs {
    dir: PathBuf,
    sizes: HashMap<PathBuf, u64>,
}

impl ModelLogs {
    /// The logs in `dir` now; none when it is not there yet.
    pub fn before_start(dir: &Path) -> Self {
        let sizes = logs_in(dir)
            .into_iter()
            .filter_map(|log| Some((log.clone(), fs::metadata(log).ok()?.len())))
            .collect();
        Self {
            dir: dir.to_path_buf(),
            sizes,
        }
    }

    /// The exception each log written to since the start names first, behind the log's name.  Later
    /// ones only repeat it on its way up.
    pub fn causes(&self) -> Vec<String> {
        logs_in(&self.dir)
            .iter()
            .filter_map(|log| {
                let written = self.written_since(log).ok()?;
                let exception = written.lines().find_map(exception_in)?;
                let process = log.file_stem()?.to_string_lossy();
                Some(format!("{process}: {}", shortened(exception)))
            })
            .collect()
    }

    fn written_since(&self, log: &Path) -> std::io::Result<String> {
        let mut file = fs::File::open(log)?;
        let before = self.sizes.get(log).copied().unwrap_or(0);
        let begun_anew = file.metadata()?.len() < before;
        file.seek(SeekFrom::Start(if begun_anew { 0 } else { before }))?;
        let mut written = Vec::new();
        file.take(MOST_READ).read_to_end(&mut written)?;
        Ok(String::from_utf8_lossy(&written).into_owned())
    }
}

/// The logs in `dir` by name; none when it cannot be read.
fn logs_in(dir: &Path) -> Vec<PathBuf> {
    let mut logs: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "log"))
        .collect();
    logs.sort();
    logs
}

fn shortened(exception: &str) -> String {
    match exception.char_indices().nth(MOST_QUOTED) {
        Some((end, _)) => format!("{}…", &exception[..end]),
        None => exception.to_string(),
    }
}

/// The exception a line of a Python log names, from its type on: alone, or behind a log's prefix.
/// One in the source lines that a traceback quotes (`except ValueError:`) follows other source, so it is
/// none.
fn exception_in(line: &str) -> Option<&str> {
    let word = line.split_whitespace().find(|word| is_exception(word))?;
    let (prefix, _) = line.split_once(word)?;
    let prefix = prefix.trim_end();
    let alone = prefix.is_empty() || prefix.ends_with([']', ')']);
    alone.then(|| line[prefix.len()..].trim())
}

/// Whether a word is the type of a Python exception: `ValueError:`, `torch.OutOfMemoryError:`.
fn is_exception(word: &str) -> bool {
    let name = word.strip_suffix(':').unwrap_or(word);
    let is_path = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
    is_path && name != "Error" && (name.ends_with("Error") || name.ends_with("Exception"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A failed start as vLLM logs it.
    const FAILED_START: &str = "\
INFO 12-31 09:13:20 [core.py:93] Initializing a V1 LLM engine
ERROR 12-31 09:13:30 [core.py:500] EngineCore failed to start.
ERROR 12-31 09:13:30 [core.py:500] Traceback (most recent call last):
ERROR 12-31 09:13:30 [core.py:500]   File \"/venv/vllm/worker/worker.py\", line 210, in init_device
ERROR 12-31 09:13:30 [core.py:500]     raise ValueError(
ERROR 12-31 09:13:30 [core.py:500] ValueError: Free memory on device cuda:0 (2.1/23.5 GiB) on startup is less than the desired GPU memory utilization (0.2, 4.7 GiB).
Process EngineCore_0:
Traceback (most recent call last):
    raise ValueError(
ValueError: Free memory on device cuda:0 (2.1/23.5 GiB) on startup is less than the desired GPU memory utilization (0.2, 4.7 GiB).
Traceback (most recent call last):
    raise RuntimeError(\"Engine core initialization failed. \"
RuntimeError: Engine core initialization failed. See root cause above. Failed core proc(s): {}
";

    fn append(dir: &Path, log: &str, text: &str) {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(log))
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn the_first_exception_since_the_start_is_the_cause() {
        let dir = tempfile::tempdir().unwrap();
        append(dir.path(), "lm.log", "KeyError: 'of an earlier start'\n");
        let logs = ModelLogs::before_start(dir.path());
        append(dir.path(), "lm.log", FAILED_START);

        assert_eq!(
            logs.causes(),
            ["lm: ValueError: Free memory on device cuda:0 (2.1/23.5 GiB) on startup is less than the desired GPU memory utilization (0.2, 4.7 GiB)."]
        );
    }

    #[test]
    fn each_model_process_names_its_own_cause() {
        let dir = tempfile::tempdir().unwrap();
        let logs = ModelLogs::before_start(&dir.path().join("logs"));
        fs::create_dir(dir.path().join("logs")).unwrap();
        let written = dir.path().join("logs");
        append(&written, "lm.log", "RuntimeError: no lm\n");
        append(
            &written,
            "audio.log",
            "torch.OutOfMemoryError: CUDA out of memory.\n",
        );
        append(&written, "notes.txt", "ValueError: no log\n");

        assert_eq!(
            logs.causes(),
            [
                "audio: torch.OutOfMemoryError: CUDA out of memory.",
                "lm: RuntimeError: no lm"
            ]
        );
    }

    #[test]
    fn a_start_that_logged_no_exception_has_no_cause() {
        let dir = tempfile::tempdir().unwrap();
        append(dir.path(), "lm.log", FAILED_START);
        let logs = ModelLogs::before_start(dir.path());
        assert!(logs.causes().is_empty(), "nothing was written since");

        append(
            dir.path(),
            "lm.log",
            "INFO 12-31 09:13:20 [core.py:93] loading\n",
        );
        assert!(logs.causes().is_empty());
        assert!(ModelLogs::before_start(Path::new("")).causes().is_empty());
    }

    #[test]
    fn a_log_begun_anew_is_read_from_its_beginning() {
        let dir = tempfile::tempdir().unwrap();
        append(dir.path(), "lm.log", FAILED_START);
        let logs = ModelLogs::before_start(dir.path());
        fs::write(dir.path().join("lm.log"), "RuntimeError: anew\n").unwrap();
        assert_eq!(logs.causes(), ["lm: RuntimeError: anew"]);
    }

    #[test]
    fn only_a_line_that_names_an_exception_is_one() {
        for (line, exception) in [
            ("ValueError: x", Some("ValueError: x")),
            ("AssertionError", Some("AssertionError")),
            (
                "(EngineCore_DP0 pid=7) ERROR 12-31 09:13:30 [core.py:700] torch.cuda.OutOfMemoryError: a [b] c",
                Some("torch.cuda.OutOfMemoryError: a [b] c"),
            ),
            (
                "(EngineCore_DP0 pid=7) huggingface_hub.errors.HFException: y",
                Some("huggingface_hub.errors.HFException: y"),
            ),
            ("    raise ValueError(", None),
            ("    except ValueError:", None),
            ("ERROR 12-31 09:13:30 [core.py:500] EngineCore failed to start.", None),
            ("Error: x", None),
            ("", None),
        ] {
            assert_eq!(exception_in(line), exception, "{line}");
        }
    }

    #[test]
    fn a_long_exception_is_cut_short() {
        let dir = tempfile::tempdir().unwrap();
        let logs = ModelLogs::before_start(dir.path());
        append(
            dir.path(),
            "lm.log",
            &format!("ValueError: {}\n", "é".repeat(900)),
        );
        let causes = logs.causes();
        assert_eq!(causes[0].chars().count(), "lm: ".len() + MOST_QUOTED + 1);
        assert!(causes[0].ends_with("é…"));
    }
}
