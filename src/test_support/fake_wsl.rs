//! Stand-ins for Windows' `wsl`, `sc` and `powershell`: one shell script in a folder of its own,
//! whose files are what "Windows" knows.  Shown by hand too, see docs/runtime/lend-to-spinner.md.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use crate::lending::wsl::{Tools, Wsl, DISTRIBUTION};

/// `$own` is the folder; `calls` lists every call but the token never reaches it.
const STAND_IN: &str = r#"#!/bin/sh
own=$(dirname "$0")
name=$(basename "$0")
[ "$name" = powershell ] && set -- --install --no-distribution
echo "$name $*" >> "$own/calls"
case "$name $1" in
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
        for name in ["wsl", "sc", "powershell"] {
            windows.program(name, STAND_IN);
        }
        windows.program("lender-program", GOOD_PROGRAM);
        std::fs::write(windows.folder().join("distributions"), "Ubuntu\n").expect("distributions");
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

    /// Our distribution is gone, its disk is not.
    pub fn forget_the_distribution(&self) {
        std::fs::write(self.folder().join("distributions"), "Ubuntu\n").expect("distributions");
    }

    /// What runs as the lender program from now on: a shell script, given this folder.
    pub fn lender_program(&self, script: &str) {
        self.program("lender-program", script);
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

    /// Written beside its name first: a program that runs cannot be written to.
    fn program(&self, name: &str, script: &str) {
        let part: PathBuf = self.folder().join(format!("{name}.part"));
        std::fs::write(&part, script).expect("script");
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755)).expect("mode");
        std::fs::rename(&part, self.folder().join(name)).expect("rename");
    }
}
