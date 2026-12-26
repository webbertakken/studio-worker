//! How busy this computer is: its processor, its memory, its graphics card and its disk.
//!
//! Every program counts, not only the worker's own.  What cannot be read is absent and never
//! zero.  Rule: docs/runtime/daemon-and-tray.md, "Meters".

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sysinfo::System;

use super::watch::Look;
use crate::process::run;

const TRACE_TARGET: &str = "studio_worker::ui::meters";
/// How long `nvidia-smi` may take.  Safe range 1..=5 s: the other readings wait for it.
const SMI_PATIENCE: Duration = Duration::from_secs(3);

/// One look at this computer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Readings {
    /// The busy share of the processor, 0..=1.
    pub cpu: Option<f32>,
    /// How many threads the processor runs at once.
    pub threads: usize,
    pub memory: Option<Fill>,
    pub gpu: Option<Gpu>,
    /// The disk that holds the home folder.
    pub disk: Option<Fill>,
}

/// The first NVIDIA graphics card.
#[derive(Debug, Clone, PartialEq)]
pub struct Gpu {
    pub name: String,
    /// The busy share, 0..=1.
    pub busy: f32,
    pub memory: Fill,
}

/// Something that fills up, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fill {
    pub used: u64,
    /// What a program may still take.
    pub free: u64,
}

impl Fill {
    pub fn total(self) -> u64 {
        self.used.saturating_add(self.free)
    }

    /// The used share, 0..=1.
    pub fn fraction(self) -> f32 {
        match self.total() {
            0 => 0.0,
            total => (self.used as f64 / total as f64) as f32,
        }
    }
}

/// Reads this computer.
pub struct Machine {
    /// Absent until it could be opened.
    system: Option<System>,
    smi: PathBuf,
    home: Option<PathBuf>,
    /// Why each part could not be read last, so that it is logged once.
    troubles: BTreeMap<&'static str, String>,
}

impl Machine {
    pub fn of_this_computer() -> Self {
        let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
        Self::with("nvidia-smi".into(), home)
    }

    fn with(smi: PathBuf, home: Option<PathBuf>) -> Self {
        Self {
            system: None,
            smi,
            home,
            troubles: BTreeMap::new(),
        }
    }
}

impl Machine {
    fn ask_the_card(&self) -> Result<Gpu, String> {
        let mut command = crate::process::command(&self.smi);
        command.args([
            "--query-gpu=utilization.gpu,memory.used,memory.total,name",
            "--format=csv,noheader,nounits",
        ]);
        first_card(&run(command, SMI_PATIENCE)?)
    }

    /// What was read of `part`.  A trouble is logged when it is another than the last one.
    fn note<T>(&mut self, part: &'static str, read: Result<T, String>) -> Option<T> {
        match read {
            Ok(value) => {
                if self.troubles.remove(part).is_some() {
                    tracing::info!(target: TRACE_TARGET, op = "meters", part, "readable again");
                }
                Some(value)
            }
            Err(why) => {
                if self.troubles.get(part) != Some(&why) {
                    tracing::info!(target: TRACE_TARGET, op = "meters", part, error = %why, "could not be read; its meter shows a dash");
                    self.troubles.insert(part, why);
                }
                None
            }
        }
    }
}

impl Look for Machine {
    fn begin(&mut self) {
        if self.system.is_none() {
            let opened = System::new().map_err(|e| e.to_string());
            self.system = self.note("system", opened);
        }
        if let Some(system) = &mut self.system {
            system.refresh_cpu_usage();
        }
    }

    fn read(&mut self) -> Readings {
        let of_the_system = self.system.as_mut().map(processor_and_memory);
        let card = self.ask_the_card();
        let disk = match &self.home {
            Some(home) => disk_of(home).map_err(|e| format!("{}: {e}", home.display())),
            None => Err("no home folder is known".into()),
        };
        Readings {
            gpu: self.note("gpu", card),
            disk: self.note("disk", disk),
            ..of_the_system.unwrap_or_default()
        }
    }
}

fn processor_and_memory(system: &mut System) -> Readings {
    system.refresh_cpu_usage();
    system.refresh_memory();
    let threads = system.cpus().len();
    let total = system.total_memory();
    let free = system.available_memory().min(total);
    Readings {
        cpu: (threads > 0).then(|| (system.global_cpu_usage() / 100.0).clamp(0.0, 1.0)),
        threads,
        memory: (total > 0).then(|| Fill {
            used: total - free,
            free,
        }),
        ..Readings::default()
    }
}

/// The first card in what `nvidia-smi` answered: its busy percent, its used and its whole memory
/// in MiB, and its name.
fn first_card(answer: &str) -> Result<Gpu, String> {
    const MIB: u64 = 1024 * 1024;
    let line = answer.lines().next().unwrap_or_default();
    let parts: Vec<_> = line.splitn(4, ',').map(str::trim).collect();
    let card = || {
        let [busy, used, total, name] = parts[..] else {
            return None;
        };
        let (busy, used, total) = (
            busy.parse::<u8>().ok()?,
            used.parse::<u64>().ok()?,
            total.parse::<u64>().ok()?,
        );
        Some(Gpu {
            name: name.into(),
            busy: (f32::from(busy) / 100.0).min(1.0),
            memory: Fill {
                used: used * MIB,
                free: total.saturating_sub(used) * MIB,
            },
        })
    };
    card().ok_or_else(|| format!("nvidia-smi answered {line:?}"))
}

/// The disk that holds `folder`.
fn disk_of(folder: &Path) -> std::io::Result<Fill> {
    let disk = fs4::statvfs(folder)?;
    Ok(Fill {
        used: disk.total_space().saturating_sub(disk.free_space()),
        free: disk.available_space(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::capture;

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn the_first_card_is_read_whatever_its_name_holds() {
        let answer = "38, 6349, 11264, NVIDIA GeForce RTX 2080 Ti, rev. A\n5, 1, 2, Another\n";
        let card = Gpu {
            name: "NVIDIA GeForce RTX 2080 Ti, rev. A".into(),
            busy: 0.38,
            memory: Fill {
                used: 6349 * MIB,
                free: 4915 * MIB,
            },
        };
        assert_eq!(first_card(answer), Ok(card));
    }

    #[test]
    fn a_card_that_answers_no_numbers_is_no_reading() {
        for answer in [
            "",
            "\n",
            "[N/A], 1, 2, Card",
            "1, 2, 3",
            "No devices were found",
        ] {
            let why = first_card(answer).unwrap_err();
            assert!(why.contains("nvidia-smi"), "{answer}: {why}");
        }
    }

    #[test]
    fn a_fill_is_a_share_of_what_is_used_and_free() {
        assert_eq!(Fill { used: 3, free: 1 }.fraction(), 0.75);
        assert_eq!(Fill { used: 0, free: 0 }.fraction(), 0.0);
    }

    /// Runs on every platform the worker is built for: each has these three.
    #[test]
    fn this_computer_is_read() {
        let mut machine = Machine::with("no-such-smi".into(), Some(std::env::temp_dir()));
        machine.begin();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        let readings = machine.read();
        let busy = readings.cpu.expect("a processor");
        assert!((0.0..=1.0).contains(&busy), "{busy}");
        assert!(readings.threads > 0);
        for (what, fill) in [("memory", readings.memory), ("disk", readings.disk)] {
            let fill = fill.expect(what);
            assert!(fill.total() > 100 * MIB, "{what}: {fill:?}");
        }
        assert_eq!(readings.gpu, None);
    }

    /// Windows answers for the drive, whether the folder is there or not.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_is_not_there_has_no_disk() {
        assert!(disk_of(Path::new("/no/such/folder")).is_err());
    }

    #[test]
    fn a_part_that_cannot_be_read_is_logged_once() {
        let logs = capture(|| {
            let mut machine = Machine::with("no-such-smi".into(), None);
            machine.begin();
            for _ in 0..3 {
                let readings = machine.read();
                assert_eq!((readings.gpu, readings.disk), (None, None));
            }
        });
        for part in ["part=\"gpu\"", "part=\"disk\""] {
            assert_eq!(logs.matches(part).count(), 1, "{part} in {logs}");
        }
    }
}
