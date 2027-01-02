//! Stand-ins for Windows' `wsl`, `sc`, `powershell` and `wevtutil`: one shell script in a folder of its own,
//! whose files are what "Windows" knows.  Shown by hand too, see docs/runtime/lend-to-spinner.md.

use std::path::Path;

use super::write_program;
use crate::lending::wsl::{Tools, Wsl, DISTRIBUTION};

/// `$own` is the folder; `calls` lists every call but the token never reaches it.
const STAND_IN: &str = r#"#!/bin/sh
own=$(dirname "$0")
name=$(basename "$0")
case "$name $*" in
  *Win32_BaseBoard*) set -- build ;;
  *ProcessorInformation*) set -- readings ;;
  powershell*) set -- --install --no-distribution ;;
esac
echo "$name $*" >> "$own/calls"
case "$name $1" in
  'powershell build') echo 'board Of Shell Scripts' ;;
  'powershell readings') echo 'processor 97% at 4700 MHz' ;;
  'powershell '*)
    [ -e "$own/no-administrator" ] && { echo 'The operation was canceled by the user.' >&2; exit 1; }
    touch "$own/installed" ;;
  'sc '*)
    [ -e "$own/component" ] || { echo 'The specified service does not exist.'; exit 36; } ;;
  'wsl --version')
    [ -e "$own/installed" ] || { echo 'WSL is not installed.'; exit 1; }
    echo 'WSL version: 2.6.1.0' ;;
  'wsl --list')
    cat "$own/distributions" ;;
  'wsl --import')
    if [ -e "$own/import-fails" ]; then
      echo 'Virtualisation is off.'
      echo 'Error code: Wsl/Service/RegisterDistro/CreateVm/HCS/HCS_E_HYPERV_NOT_INSTALLED'
      exit 255
    fi
    [ -e "$4" ] || { echo 'The system cannot find the file specified.'; exit 255; }
    cp "$4" "$3/ext4.vhdx"
    echo "$2" >> "$own/distributions" ;;
  'wsl --unregister')
    grep -v "^$2\$" "$own/distributions" > "$own/kept"
    mv "$own/kept" "$own/distributions" ;;
  'wevtutil qe')
    [ -e "$own/log-fails" ] && { echo 'Access is denied.' >&2; exit 5; }
    echo '<Events>'
    case "$*" in
      *' Application '*)
        since=$(echo "$*" | sed "s/.*SystemTime>='\([^']*\)'.*/\1/")
        awk -F "SystemTime='" -v since="$since" 'substr($2, 1, 19) >= substr(since, 1, 19)' \
          "$own/application-log" 2>/dev/null ;;
      *'EventID=566'*) cat "$own/screens" 2>/dev/null ;;
      *"'Microsoft-Windows-Kernel-Power'"*) cat "$own/system-log" ;;
      *"'Microsoft-Windows-Kernel-Processor-Power'"*) cat "$own/processor" 2>/dev/null ;;
      *"'Microsoft-Windows-Kernel-General'"*) cat "$own/last-start" ;;
      *'/q:*[System[TimeCreated['*) cat "$own/last-words" ;;
    esac
    echo '</Events>' ;;
  'wsl -d')
    exec "$own/lender-program" "$own" ;;
  *) exit 64 ;;
esac
"#;

/// A lender program that joins, waits for jobs and ends when it is told to.
pub const GOOD_PROGRAM: &str = r#"#!/bin/sh
echo '{"state":"connecting","jobs":0}'
echo 'the program says hello' >&2
while read -r line; do
  printf '%s\n' "$line" >> "$1/heard"
  case "$line" in
    *'"main"'*) echo '{"state":"ready","jobs":0}' ;;
    *'"stop"'*) exit 0 ;;
  esac
done
"#;

/// A Windows of shell scripts.  Its folder goes with it.
pub struct FakeWsl {
    dir: tempfile::TempDir,
}

impl FakeWsl {
    /// One on which WSL runs, with somebody's own distribution in it.
    pub fn ready() -> Self {
        let windows = Self::without_wsl();
        windows.touch("installed");
        windows.restart();
        windows
    }

    /// One that never had WSL.
    pub fn without_wsl() -> Self {
        let windows = Self {
            dir: tempfile::tempdir().expect("tempdir"),
        };
        for name in ["wsl", "sc", "powershell", "wevtutil"] {
            write_program(&windows.folder().join(name), STAND_IN);
        }
        write_program(&windows.folder().join("lender-program"), GOOD_PROGRAM);
        std::fs::write(windows.folder().join("distributions"), "Ubuntu\n").expect("distributions");
        for name in ["system-log", "last-start", "last-words"] {
            windows.touch(name);
        }
        windows
    }

    /// Where its programs are, and what it knows.
    pub fn folder(&self) -> &Path {
        self.dir.path()
    }

    pub fn tools(&self) -> Tools {
        Tools::find(Some(self.folder().into())).expect("stand-ins")
    }

    pub fn wsl(&self) -> Wsl {
        Wsl::new(self.tools(), self.folder().join("environment"))
    }

    /// Windows starts again: what was installed is there now.
    pub fn restart(&self) {
        self.touch("component");
    }

    pub fn say_no_to_the_administrator(&self) {
        self.touch("no-administrator");
    }

    pub fn fail_the_import(&self) {
        self.touch("import-fails");
    }

    /// Windows fell asleep and did not shut down before it started at `at`, and says so in its log.
    pub fn hung_before(&self, at: &str) {
        let event = |writer: &str, number: u32| {
            format!(
                "<Event><System><Provider Name='Microsoft-Windows-{writer}'/><EventID>{number}</EventID>\
                 <TimeCreated SystemTime='{at}'/></System><EventData><Data Name='BugcheckCode'>0\
                 </Data></EventData></Event>\n"
            )
        };
        let log = self.lines("system-log").join("\n") + &event("Kernel-Power", 41);
        let start = event("Kernel-General", 12);
        let words = event("Kernel-Power", 42);
        for (name, text) in [
            ("system-log", log),
            ("last-start", start),
            ("last-words", words),
        ] {
            std::fs::write(self.folder().join(name), text).expect(name);
        }
    }

    /// A driver was started again at `at`, and the screens went off at that moment.
    pub fn a_driver_hung(&self, at: &str) {
        let event = |writer: &str, number: u32, field: &str, code: &str| {
            format!(
                "<Event><System><Provider Name='{writer}'/><EventID>{number}</EventID>\
                 <TimeCreated SystemTime='{at}'/></System><EventData><Data Name='{field}'>{code}\
                 </Data></EventData></Event>\n"
            )
        };
        let report = event("Windows Error Reporting", 1001, "P1", "141");
        let screens = event("Microsoft-Windows-Kernel-Power", 566, "Reason", "12");
        for (name, text) in [("application-log", report), ("screens", screens)] {
            std::fs::write(self.folder().join(name), text).expect(name);
        }
    }

    /// Windows reports at `at` the fatal hardware error that it dumped at `dumped`.
    pub fn a_hardware_error_is_reported(&self, at: &str, dumped: &str) {
        let report = format!(
            "<Event><System><Provider Name='Windows Error Reporting'/><EventID>1001</EventID>\
             <TimeCreated SystemTime='{at}'/></System><EventData><Data Name='P1'>124</Data>\
             <Data Name='AttachedFiles'>C:/WHEA/WHEA-{dumped}.dmp</Data></EventData></Event>\n"
        );
        let log = self.lines("application-log").join("\n") + "\n" + &report;
        std::fs::write(self.folder().join("application-log"), log.trim_start())
            .expect("application-log");
    }

    /// Windows started at `at` and found so many ways for the processor to rest.
    pub fn processor_may_rest(&self, at: &str, idle_states: u32) {
        let processor = format!(
            "<Event><System><Provider Name='Microsoft-Windows-Kernel-Processor-Power'/>\
             <EventID>55</EventID><TimeCreated SystemTime='{at}'/></System><EventData>\
             <Data Name='IdleStateCount'>{idle_states}</Data></EventData></Event>\n"
        );
        std::fs::write(self.folder().join("processor"), processor).expect("processor");
    }

    /// Nobody may read Windows' log.
    pub fn refuse_the_log(&self) {
        self.touch("log-fails");
    }

    /// Our distribution is gone, its disk is not.
    pub fn forget_the_distribution(&self) {
        std::fs::write(self.folder().join("distributions"), "Ubuntu\n").expect("distributions");
    }

    /// What runs as the lender program from now on: a shell script, given this folder.
    pub fn lender_program(&self, script: &str) {
        write_program(&self.folder().join("lender-program"), script);
    }

    pub fn distributions(&self) -> Vec<String> {
        self.lines("distributions")
    }

    pub fn has_ours(&self) -> bool {
        self.distributions().iter().any(|name| name == DISTRIBUTION)
    }

    /// Every program that was started, with its arguments.
    pub fn calls(&self) -> Vec<String> {
        self.lines("calls")
    }

    /// What the lender program was told, line by line.
    pub fn heard(&self) -> Vec<serde_json::Value> {
        self.lines("heard")
            .iter()
            .map(|line| serde_json::from_str(line).expect("a line of JSON"))
            .collect()
    }

    fn lines(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(self.folder().join(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    pub fn touch(&self, name: &str) {
        std::fs::write(self.folder().join(name), "").expect("touch");
    }
}
