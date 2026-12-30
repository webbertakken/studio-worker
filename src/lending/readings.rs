//! What this computer is made of, and how it does while a lent job runs.  A computer that hangs
//! under load says nothing of it afterwards, so its last reading has to be with the studio before.
//!
//! Rule: docs/runtime/lend-to-spinner.md, "Readings".

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

use super::keeper::TellStudio;
use super::wsl::QUESTION;
use super::TRACE_TARGET;
use crate::process::{one_line, run};

/// How many readings one PowerShell takes, 5 s apart: starting it costs more than a reading does,
/// and it outlives a daemon that breaks by a minute at most.  Safe range 6..=60.
const AT_A_TIME: u32 = 12;
/// How long PowerShell may say nothing.  Safe range 30 s..=5 min.
const SILENCE: Duration = Duration::from_secs(60);

/// No serial number and no name of a person or a computer is asked for.
const BUILD: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
$board = Get-CimInstance Win32_BaseBoard
$firmware = Get-CimInstance Win32_BIOS
"board $($board.Manufacturer) $($board.Product), firmware $($firmware.SMBIOSBIOSVersion) of $($firmware.ReleaseDate.ToString('yyyy-MM-dd'))"
Get-CimInstance Win32_Processor | ForEach-Object { "processor $($_.Name.Trim()), $($_.MaxClockSpeed) MHz before turbo" }
Get-CimInstance Win32_PhysicalMemory | ForEach-Object { "memory $($_.DeviceLocator): $([math]::Round($_.Capacity / 1GB)) GB $($_.PartNumber.Trim()), rated $($_.Speed), runs at $($_.ConfiguredClockSpeed) MT/s and $($_.ConfiguredVoltage) mV" }
Get-CimInstance Win32_VideoController | ForEach-Object { "graphics $($_.Name), driver $($_.DriverVersion)" }
$windows = Get-CimInstance Win32_OperatingSystem
"Windows $($windows.Version), up since $($windows.LastBootUpTime.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ'))"
"#;

/// The class of the performance counters, and not their names, which are in Windows' language.
const READINGS: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
$smi = Get-Command nvidia-smi
foreach ($turn in 1..$env:LENDING_READINGS) {
  $processor = Get-CimInstance Win32_PerfFormattedData_Counters_ProcessorInformation -Filter "Name='_Total'"
  $windows = Get-CimInstance Win32_OperatingSystem -Property FreePhysicalMemory
  $zones = Get-CimInstance Win32_PerfFormattedData_Counters_ThermalZoneInformation | Measure-Object HighPrecisionTemperature -Maximum
  $said = "processor $($processor.PercentProcessorTime)% at $([math]::Round($processor.ProcessorFrequency * $processor.PercentProcessorPerformance / 100)) MHz, limited to $($processor.PercentPerformanceLimit)% (flags $($processor.PerformanceLimitFlags)), $([math]::Round($windows.FreePhysicalMemory / 1024)) MB of memory free"
  if ($zones.Count) { $said += ", board $([math]::Round($zones.Maximum / 10 - 273.15)) C" }
  if ($smi) { $card = & $smi --query-gpu=temperature.gpu,power.draw,utilization.gpu,clocks.gr --format=csv,noheader }
  if ($card) { $said += ", graphics $card" }
  [Console]::WriteLine($said)
  [Console]::Out.Flush()
  if ($turn -lt $env:LENDING_READINGS) { Start-Sleep -Seconds 5 }
}
"#;

/// Tells the studio how this computer does.  Cheap to clone.
#[derive(Clone)]
pub struct Readings {
    powershell: PathBuf,
    tell: TellStudio,
    /// Readings are taken now, or never again: they failed.
    is_taken: Arc<AtomicBool>,
}

impl Readings {
    pub fn new(powershell: PathBuf, tell: TellStudio) -> Self {
        Self {
            powershell,
            tell,
            is_taken: Arc::default(),
        }
    }

    /// Tell what this computer is made of.
    pub fn tell_the_build(&self) {
        match run(asked(&self.powershell, BUILD), QUESTION) {
            Ok(said) => {
                for line in said.lines().filter(|line| !line.trim().is_empty()) {
                    (self.tell)("info", &one_line(line));
                }
            }
            Err(why) => (self.tell)(
                "warn",
                &format!("It is not known what this computer is: {why}"),
            ),
        }
    }

    /// A lent job runs: see to it that readings are taken.  Asked again and again, it takes one
    /// series at a time.  The first failure is told, and the last.
    pub fn go_on(&self) {
        if self.is_taken.swap(true, Ordering::SeqCst) {
            return;
        }
        let readings = self.clone();
        let taking = std::thread::Builder::new()
            .name("readings".into())
            .spawn(move || match readings.take(AT_A_TIME, SILENCE) {
                Ok(()) => readings.is_taken.store(false, Ordering::SeqCst),
                Err(why) => (readings.tell)("warn", &format!("No readings are taken: {why}")),
            });
        if let Err(e) = taking {
            tracing::warn!(target: TRACE_TARGET, op = "lending", step = "failed", error = %e, "no readings are taken");
        }
    }

    /// Take `count` readings, and tell each as it comes.
    fn take(&self, count: u32, silence: Duration) -> Result<(), String> {
        let mut child = asked(&self.powershell, READINGS)
            .env("LENDING_READINGS", count.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("PowerShell cannot be started: {e}"))?;
        let said = child.stdout.take().expect("stdout is piped");
        let (heard, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(said).lines().map_while(Result::ok) {
                if heard.send(line).is_err() {
                    break;
                }
            }
        });
        let mut taken = 0;
        let end = loop {
            match lines.recv_timeout(silence) {
                Ok(line) if line.trim().is_empty() => {}
                Ok(line) => {
                    taken += 1;
                    (self.tell)("info", &one_line(&line));
                }
                Err(RecvTimeoutError::Disconnected) if taken > 0 => break Ok(()),
                Err(RecvTimeoutError::Disconnected) => break Err("PowerShell said nothing".into()),
                Err(RecvTimeoutError::Timeout) => {
                    break Err(format!("PowerShell was silent for {} s", silence.as_secs()));
                }
            }
        };
        // One that has ended meanwhile cannot be killed, and needs no killing.
        let _ = child.kill();
        let _ = child.wait();
        end
    }
}

fn asked(powershell: &Path, script: &str) -> Command {
    let mut command = crate::process::command(powershell);
    command.args(["-NoProfile", "-NonInteractive", "-Command", script]);
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;

    type Told = Arc<Mutex<Vec<(String, String)>>>;

    fn readings_of(powershell: PathBuf) -> (Readings, Told) {
        let told = Told::default();
        let hears = Arc::clone(&told);
        let tell: TellStudio = Arc::new(move |level, line| {
            hears.lock().push((level.into(), line.into()));
        });
        (Readings::new(powershell, tell), told)
    }

    #[cfg(unix)]
    mod with_a_stand_in {
        use super::*;
        use crate::test_support::write_program;
        use std::time::Instant;

        /// Waits for the file `go` beside the stand-in, or for the end of a test that never made it.
        const UNTIL_GO: &str = r#"here=$(dirname "$0"); while [ -d "$here" ] && [ ! -e "$here/go" ]; do sleep 0.01; done"#;

        fn stand_in(script: &str) -> (tempfile::TempDir, Readings, Told) {
            let dir = tempfile::tempdir().unwrap();
            let program = dir.path().join("powershell");
            write_program(&program, &format!("#!/bin/sh\n{script}\n"));
            let (readings, told) = readings_of(program);
            (dir, readings, told)
        }

        fn told_within_10_s(told: &Told, count: usize) -> Vec<(String, String)> {
            let until = Instant::now() + Duration::from_secs(10);
            while told.lock().len() < count && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            told.lock().clone()
        }

        #[test]
        fn the_build_is_told_line_by_line() {
            let (_dir, readings, told) = stand_in("printf 'board A\\r\\n\\r\\nmemory B\\r\\n'");
            readings.tell_the_build();
            assert_eq!(
                *told.lock(),
                [
                    ("info".into(), "board A".into()),
                    ("info".into(), "memory B".into())
                ]
            );
        }

        #[test]
        fn a_build_that_cannot_be_asked_says_why() {
            let (_dir, readings, told) = stand_in("echo 'Access is denied.' >&2; exit 1");
            readings.tell_the_build();
            assert_eq!(
                *told.lock(),
                [(
                    "warn".into(),
                    "It is not known what this computer is: Access is denied.".into()
                )]
            );
        }

        #[test]
        fn a_reading_is_told_before_the_next_is_taken() {
            let (dir, readings, told) = stand_in(&format!("echo first; {UNTIL_GO}; echo second"));
            readings.go_on();
            assert_eq!(
                told_within_10_s(&told, 1),
                [("info".into(), "first".into())]
            );
            std::fs::write(dir.path().join("go"), "").unwrap();
            assert_eq!(told_within_10_s(&told, 2).len(), 2);
        }

        #[test]
        fn one_series_is_taken_at_a_time_and_another_after_it() {
            let (dir, readings, told) =
                stand_in(&format!("echo \"$LENDING_READINGS\"; {UNTIL_GO}"));
            readings.go_on();
            readings.go_on();
            assert_eq!(told_within_10_s(&told, 1), [("info".into(), "12".into())]);
            std::fs::write(dir.path().join("go"), "").unwrap();
            let until = Instant::now() + Duration::from_secs(10);
            while told.lock().len() < 2 && Instant::now() < until {
                readings.go_on();
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(told.lock().len(), 2);
        }

        #[test]
        fn a_failure_is_told_once() {
            let (_dir, readings, told) = stand_in("exit 1");
            readings.go_on();
            let failure = [(
                "warn".to_string(),
                "No readings are taken: PowerShell said nothing".to_string(),
            )];
            assert_eq!(told_within_10_s(&told, 1), failure);
            readings.go_on();
            assert_eq!(*told.lock(), failure);
        }

        #[test]
        fn a_powershell_that_hangs_is_ended() {
            let (_dir, readings, _told) = stand_in("exec sleep 30");
            let started = Instant::now();
            let why = readings.take(1, Duration::from_millis(50)).unwrap_err();
            assert_eq!(why, "PowerShell was silent for 0 s");
            assert!(started.elapsed() < Duration::from_secs(10));
        }

        #[test]
        fn a_computer_without_powershell_says_so() {
            let (readings, _told) = readings_of("no-such-powershell".into());
            let why = readings.take(1, SILENCE).unwrap_err();
            assert!(why.starts_with("PowerShell cannot be started"), "{why}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_says_what_it_is_and_how_it_does() {
        let powershell = super::super::wsl::Tools::find(None).unwrap().powershell;
        let (readings, told) = readings_of(powershell);
        readings.tell_the_build();
        let build = std::mem::take(&mut *told.lock());
        for (nth, start) in [(0, "board "), (1, "processor ")] {
            assert!(build[nth].1.starts_with(start), "{build:?}");
        }
        let windows = &build.last().unwrap().1;
        assert!(
            windows.starts_with("Windows 10.") && windows.contains("up since 20"),
            "{build:?}"
        );

        readings.take(2, SILENCE).unwrap();
        let taken = told.lock().clone();
        assert_eq!(taken.len(), 2, "{taken:?}");
        for (level, line) in taken {
            assert_eq!(level, "info");
            assert!(
                line.starts_with("processor ") && line.contains("MB of memory free"),
                "{line}"
            );
            assert!(
                !line.contains("processor %") && !line.contains(" at 0 MHz"),
                "{line}"
            );
        }
    }
}
