//! The daemon as a service of the user's login session, which `lithiumd service` installs, restarts, and removes:
//! a systemd user unit on Linux and a launchd agent on macOS, as T3 Code installs its own server. The service starts
//! the daemon at login, starts it again when it fails, and runs it as `lithiumd --login`, so that it takes what the
//! user's login shell sets up, as [`take_login_environment`] says.
//!
//! The service runs the program by the path it was reached by, links and all, so that one reached through a link
//! that an upgrade moves, as mise's own for a version, runs the new version once the service restarts.
//!
//! The daemon ends every process in its threads' terminals as it stops, and one of them may be the command that
//! stops it. So each command does whatever it changes on disk first, and ends with the one request to the service
//! manager that stops the daemon, which the manager carries out whether or not the command that asked lives to hear
//! the answer; or, where that takes two requests, as launchd's taking an agent again does, makes them from a session
//! of their own, which the daemon's stopping does not reach.

mod login;
mod manager;

pub use login::take_login_environment;

use manager::Manager;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The argument that has the daemon's program manage its service.
pub const COMMAND: &str = "service";

/// The argument that has the daemon take what the user's login shell sets up before it starts, as the service runs
/// it.
pub const LOGIN: &str = "--login";

const USAGE: &str = "\
usage: lithiumd service install
       lithiumd service restart
       lithiumd service uninstall

install writes the service that runs this lithiumd from login on, and starts it, or starts it again where it runs;
restart starts it again, as after an upgrade; uninstall stops it and removes it. The service is named lithiumd, or as
LITHIUM_SERVICE says.";

/// Carries out `lithiumd service` as the arguments after it say.
pub fn command(mut args: impl Iterator<Item = OsString>) -> ExitCode {
    let (word, more) = (args.next(), args.next());
    let done = match (word.as_ref().and_then(|word| word.to_str()), more) {
        (Some("install"), None) => service().and_then(|service| service.install()),
        (Some("restart"), None) => service().and_then(|service| service.restart()),
        (Some("uninstall"), None) => service().and_then(|service| service.uninstall()),
        _ => Err(USAGE.to_owned()),
    };
    match done {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("lithiumd: {error}");
            ExitCode::FAILURE
        }
    }
}

/// This user's service, on this system's service manager.
struct Service {
    name: String,
    manager: Manager,
    /// The user's home directory.
    home: PathBuf,
    /// Where the service manager reads it from.
    file: PathBuf,
}

/// The service named `lithiumd`, or as `LITHIUM_SERVICE` says, so that one installed to be tried leaves the user's
/// own alone.
fn service() -> Result<Service, String> {
    let name = match std::env::var("LITHIUM_SERVICE") {
        Ok(name) if !name.is_empty() => name,
        Err(std::env::VarError::NotUnicode(_)) => return Err("LITHIUM_SERVICE is not UTF-8".to_owned()),
        _ => "lithiumd".to_owned(),
    };
    if !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)) {
        return Err(format!(
            "LITHIUM_SERVICE holds {name:?}, where a name of letters, digits, '.', '-', and '_' is due"
        ));
    }
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty()).map(PathBuf::from);
    let home = home.ok_or("HOME is not set, so the user's own folders are not known")?;
    let manager = Manager::of_this_system();
    let file = manager.file(&home, &name);
    Ok(Service { name, manager, home, file })
}

impl Service {
    fn install(&self) -> Result<String, String> {
        let program = started_as().map_err(|error| format!("cannot name this program to the service: {error}"))?;
        let written = self.manager.written(&self.home, &self.name, &program)?;
        write(&self.file, &written).map_err(|error| format!("cannot write {}: {error}", self.file.display()))?;
        self.manager.start(&self.name, &self.file)?;
        Ok(format!(
            "The service {} runs {} from every login on, and runs now. It takes PATH, LITHIUM_LISTEN, LITHIUM_HOME, \
             and LITHIUM_SOCKET from your login shell. Its log: {}",
            self.name,
            program.display(),
            self.manager.log(&self.home, &self.name)
        ))
    }

    fn restart(&self) -> Result<String, String> {
        self.installed()?;
        self.manager.restart(&self.name, &self.file)?;
        Ok(format!("The service {} runs again.", self.name))
    }

    fn uninstall(&self) -> Result<String, String> {
        if self.installed().is_err() {
            return Ok(format!("The service {} is not installed.", self.name));
        }
        self.manager.remove(&self.name, &self.file)?;
        Ok(format!("The service {} is stopped and removed.", self.name))
    }

    /// Fails, saying so, if the service is not installed.
    fn installed(&self) -> Result<(), String> {
        match self.file.try_exists() {
            Ok(true) => Ok(()),
            Ok(false) => {
                Err(format!("the service {} is not installed: lithiumd service install installs it", self.name))
            }
            Err(error) => Err(format!("cannot tell whether {} is there: {error}", self.file.display())),
        }
    }
}

/// The path this program was started by, as the shell that started it found it, links and all, where that leads to
/// this program, and else this program's own path. A path with a slash in it was given as it is; a bare name was
/// found on `PATH`.
fn started_as() -> std::io::Result<PathBuf> {
    let this = std::env::current_exe()?.canonicalize()?;
    let given = std::env::args_os().next().map(PathBuf::from).and_then(|given| {
        if given.as_os_str().as_bytes().contains(&b'/') {
            std::path::absolute(given).ok()
        } else {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|folder| folder.join(&given))
                .find(|path| executable(path))
        }
    });
    Ok(given.filter(|given| given.canonicalize().is_ok_and(|given| given == this)).unwrap_or(this))
}

fn executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
}

/// Writes `text` to `file`, making the folders to it, beside it first and then renamed into place, so that the
/// service manager never reads half of it.
fn write(file: &Path, text: &str) -> std::io::Result<()> {
    let folder = file.parent().ok_or_else(|| std::io::Error::other("it is in no folder"))?;
    std::fs::create_dir_all(folder)?;
    let mut beside = file.as_os_str().to_owned();
    beside.push(format!(".{}.new", std::process::id()));
    std::fs::write(&beside, text)?;
    std::fs::rename(&beside, file).inspect_err(|_| {
        let _ = std::fs::remove_file(&beside);
    })
}
