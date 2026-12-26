//! The Linux environment lent jobs run in: Windows Subsystem for Linux and, in it, one
//! distribution of our own.  Rule: docs/runtime/lend-to-spinner.md, "What it goes through".

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::process::run;

/// Our distribution's name.  No other is ever named.
pub const DISTRIBUTION: &str = "Spinner-Lender";
/// What starts the lender program in it.
const START: &str = "/usr/local/sbin/spinner-lend";
/// Names a folder with stand-ins for Windows' programs, on any platform.
pub const TOOLS_VARIABLE: &str = "STUDIO_WORKER_WSL_TOOLS";
/// The service that comes with WSL's Windows component, after a restart.
const COMPUTE_SERVICE: &str = "vmcompute";
/// The disk of an imported distribution, in the folder it was imported to.
const DISK: &str = "ext4.vhdx";

/// How long each program may take.
pub(super) const QUESTION: Duration = Duration::from_secs(60);
const IMPORT: Duration = Duration::from_secs(20 * 60);
const REMOVAL: Duration = Duration::from_secs(10 * 60);
/// A person answers Windows' question first, then Windows downloads.
const INSTALL: Duration = Duration::from_secs(60 * 60);

/// `Start-Process … -Verb RunAs` is what makes Windows ask for an administrator.
const INSTALL_SCRIPT: &str = "try { \
     $p = Start-Process -FilePath $env:LENDING_WSL -ArgumentList '--install','--no-distribution' \
     -Verb RunAs -WindowStyle Hidden -Wait -PassThru -ErrorAction Stop; exit $p.ExitCode \
     } catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }";

/// The programs of Windows this needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tools {
    pub wsl: PathBuf,
    pub sc: PathBuf,
    pub powershell: PathBuf,
    pub wevtutil: PathBuf,
}

impl Tools {
    /// Windows' own, or the stand-ins in `folder`; `None` where there are neither.
    pub fn find(folder: Option<PathBuf>) -> Option<Self> {
        let named = |name: &str| match &folder {
            Some(folder) => folder.join(name),
            None => PathBuf::from(format!("{name}.exe")),
        };
        (folder.is_some() || cfg!(windows)).then(|| Self {
            wsl: named("wsl"),
            sc: named("sc"),
            powershell: named("powershell"),
            wevtutil: named("wevtutil"),
        })
    }

    /// [`Tools::find`] with what the environment names.
    pub fn of_this_computer() -> Option<Self> {
        Self::find(std::env::var_os(TOOLS_VARIABLE).map(PathBuf::from))
    }
}

/// Windows Subsystem for Linux on this computer, and our distribution in it.
#[derive(Debug, Clone)]
pub struct Wsl {
    tools: Tools,
    /// Where our distribution keeps its disk.  Ours alone.
    folder: PathBuf,
}

impl Wsl {
    pub fn new(tools: Tools, folder: PathBuf) -> Self {
        Self { tools, folder }
    }

    /// Whether WSL can run a distribution now.
    pub fn is_there(&self) -> bool {
        let answers = |command: Command| run(command, QUESTION).is_ok();
        let mut service = crate::process::command(&self.tools.sc);
        service.args(["query", COMPUTE_SERVICE]);
        answers(self.wsl(&["--version"])) && answers(service)
    }

    /// Install WSL as an administrator, which Windows asks for.  A restart may still be due.
    pub fn install(&self) -> Result<(), String> {
        let mut command = crate::process::command(&self.tools.powershell);
        command
            .args(["-NoProfile", "-NonInteractive", "-Command", INSTALL_SCRIPT])
            .env("LENDING_WSL", &self.tools.wsl);
        run(command, INSTALL).map(drop)
    }

    /// Whether our distribution is there.
    pub fn has_environment(&self) -> Result<bool, String> {
        let listed = run(self.wsl(&["--list", "--quiet"]), QUESTION)?;
        Ok(listed.lines().any(|name| name.trim() == DISTRIBUTION))
    }

    /// Make our distribution from `image`.  What an earlier one left behind goes first.
    pub fn import(&self, image: &Path) -> Result<(), String> {
        if self.folder.exists() {
            self.remove_folder()?;
        }
        std::fs::create_dir_all(&self.folder)
            .map_err(|e| format!("{}: {e}", self.folder.display()))?;
        let mut command = self.wsl(&["--import", DISTRIBUTION]);
        command
            .arg(&self.folder)
            .arg(image)
            .args(["--version", "2"]);
        run(command, IMPORT).map(drop)
    }

    /// Remove our distribution and all it holds.
    pub fn remove(&self) -> Result<(), String> {
        if self.has_environment()? {
            run(self.wsl(&["--unregister", DISTRIBUTION]), REMOVAL)?;
        }
        if self.folder.exists() {
            self.remove_folder()?;
        }
        Ok(())
    }

    /// Whether our distribution takes room here, without starting anything.
    pub fn takes_room(&self) -> bool {
        self.folder.join(DISK).exists()
    }

    /// Where the image waits to be imported: beside the distribution, on the same disk.
    pub fn image_file(&self) -> PathBuf {
        self.folder.with_extension("tar")
    }

    /// What runs the lender program, which goes on in our distribution as an ordinary user.
    pub fn lender_program(&self) -> Command {
        self.wsl(&["-d", DISTRIBUTION, "--cd", "/", "--exec", START])
    }

    fn remove_folder(&self) -> Result<(), String> {
        std::fs::remove_dir_all(&self.folder).map_err(|e| format!("{}: {e}", self.folder.display()))
    }

    fn wsl(&self, args: &[&str]) -> Command {
        let mut command = crate::process::command(&self.tools.wsl);
        command.args(args).env("WSL_UTF8", "1");
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_programs_are_found_there_and_their_stand_ins_anywhere() {
        let stand_ins = Tools::find(Some("/stand-ins".into())).unwrap();
        assert_eq!(stand_ins.wsl, Path::new("/stand-ins").join("wsl"));
        assert_eq!(stand_ins.sc, Path::new("/stand-ins").join("sc"));
        let own = Tools::find(None);
        assert_eq!(own.is_some(), cfg!(windows));
        if let Some(own) = own {
            assert_eq!(own.powershell, Path::new("powershell.exe"));
        }
    }

    #[cfg(unix)]
    mod with_stand_ins {
        use super::*;
        use crate::test_support::fake_wsl::FakeWsl;

        #[test]
        fn wsl_is_there_once_its_program_and_its_service_are() {
            let windows = FakeWsl::without_wsl();
            let wsl = windows.wsl();
            assert!(!wsl.is_there());
            wsl.install().unwrap();
            assert!(!wsl.is_there(), "not before the restart");
            windows.restart();
            assert!(wsl.is_there());
            assert!(windows
                .calls()
                .contains(&"powershell --install --no-distribution".into()));
        }

        #[test]
        fn a_person_who_says_no_to_windows_is_told_what_windows_said() {
            let windows = FakeWsl::without_wsl();
            windows.say_no_to_the_administrator();
            assert_eq!(
                windows.wsl().install(),
                Err("The operation was canceled by the user.".into())
            );
        }

        #[test]
        fn our_distribution_is_made_and_removed_and_no_other_is_touched() {
            let windows = FakeWsl::ready();
            let wsl = windows.wsl();
            assert_eq!(wsl.has_environment(), Ok(false));
            assert!(!wsl.takes_room());
            let image = windows.folder().join("image.tar");
            std::fs::write(&image, b"an image").unwrap();

            wsl.import(&image).unwrap();
            assert_eq!(wsl.has_environment(), Ok(true));
            assert!(wsl.takes_room());

            wsl.remove().unwrap();
            assert_eq!(wsl.has_environment(), Ok(false));
            assert!(!wsl.takes_room());
            wsl.remove().expect("nothing left to remove");
            assert_eq!(windows.distributions(), ["Ubuntu"]);
        }

        #[test]
        fn what_an_earlier_environment_left_behind_makes_room() {
            let windows = FakeWsl::ready();
            let wsl = windows.wsl();
            let image = windows.folder().join("image.tar");
            std::fs::write(&image, b"an image").unwrap();
            wsl.import(&image).unwrap();
            windows.forget_the_distribution();
            assert!(wsl.takes_room());
            wsl.import(&image).unwrap();
            assert_eq!(wsl.has_environment(), Ok(true));
        }

        #[test]
        fn an_import_that_fails_says_why() {
            let windows = FakeWsl::ready();
            windows.fail_the_import();
            let why = windows
                .wsl()
                .import(Path::new("/nowhere/image.tar"))
                .unwrap_err();
            assert!(why.contains("HCS_E_HYPERV_NOT_INSTALLED"), "{why}");
        }
    }
}
