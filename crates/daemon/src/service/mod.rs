//! The daemon as a service of the user's login session, which `lithiumd service` installs, restarts, and removes:
//! a systemd user unit on Linux and a launchd agent on macOS, as T3 Code installs its own server. The service starts
//! the daemon at login, starts it again when it fails, and runs it as `lithiumd --login`, so that it takes the `PATH`
//! the user's login shell sets up, as [`take_login_environment`] says.
//!
//! The service holds Lithium's settings, as T3 Code's holds its home: each of [`SETTINGS`] set where `install` runs is
//! written into it, and nothing else gives them to the service's daemon. So the service has the one source for them,
//! and an interface started where `install` ran agrees with it. Where `LITHIUM_LISTEN` is not set and Tailscale is
//! installed, the service is given `LITHIUM_LISTEN=tailscale`, so that an installed daemon listens on the tailnet with
//! nothing set, while a daemon started by hand with nothing set listens nowhere.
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

use lithium_protocol::machines::{ReachableBy, SHARED_PORT};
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

install writes the service that runs this lithiumd from login on, with each of LITHIUM_LISTEN, LITHIUM_HOME, and
LITHIUM_SOCKET that is set where it runs, and LITHIUM_LISTEN=tailscale where that is not set and Tailscale is installed,
and starts it, or starts it again where it runs; restart starts it again, as after an upgrade; uninstall stops it and
removes it. The service is named lithiumd, or as LITHIUM_SERVICE says.";

/// The settings the service is given, as `install` finds them in its own environment.
const SETTINGS: [&str; 3] = ["LITHIUM_LISTEN", "LITHIUM_HOME", "LITHIUM_SOCKET"];

/// Those of [`SETTINGS`] that are paths, which the service is given named from the root: it runs in the user's home,
/// not where `install` ran.
const PATHS: [&str; 2] = ["LITHIUM_HOME", "LITHIUM_SOCKET"];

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
        // Read as the daemon reads it, so that no service is written whose daemon would refuse to start.
        crate::machines::listen_addresses()?;
        let mut settings = settings()?;
        // Set and empty, it says to listen nowhere.
        let on_tailnet = std::env::var_os("LITHIUM_LISTEN").is_none() && crate::tailscale::installed();
        if on_tailnet {
            settings.insert(0, ("LITHIUM_LISTEN", crate::machines::TAILSCALE.to_owned()));
        }
        let written = self.manager.written(&self.home, &self.name, &program, &settings)?;
        self.manager.linger()?;
        write(&self.file, &written).map_err(|error| format!("cannot write {}: {error}", self.file.display()))?;
        self.manager.start(&self.name, &self.file)?;
        Ok(format!(
            "The service {} runs {} from every login on, and runs now. Its log: {}\n{}",
            self.name,
            program.display(),
            self.manager.log(&self.home, &self.name),
            given(&settings, on_tailnet, crate::machines::stored_reachability())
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

/// Each of [`SETTINGS`] set in this program's environment, with its value, a relative path made absolute against the
/// folder this runs in, as T3 Code resolves its home, so that it names what it names here.
fn settings() -> Result<Vec<(&'static str, String)>, String> {
    let mut settings = Vec::new();
    for variable in SETTINGS {
        let Some(value) = std::env::var_os(variable).filter(|value| !value.is_empty()) else { continue };
        let value = if PATHS.contains(&variable) {
            std::path::absolute(&value)
                .map_err(|error| format!("cannot name {variable} from the root: {error}"))?
                .into_os_string()
        } else {
            value
        };
        let value = value.into_string().map_err(|_| format!("{variable} is not UTF-8, so no service can hold it"))?;
        if value.contains(char::is_control) {
            return Err(format!("{variable} holds a control character, which no service can hold"));
        }
        settings.push((variable, value));
    }
    Ok(settings)
}

/// What `install` says the service runs with, so that a setting dropped by leaving it out is seen, and, if it gave the
/// service `LITHIUM_LISTEN` itself, `on_tailnet`, that it did, and what other machines its daemon then lets in, as
/// `stored`, the setting the daemon will find, says.
fn given(settings: &[(&str, String)], on_tailnet: bool, stored: Result<Option<ReachableBy>, String>) -> String {
    let given = if settings.is_empty() {
        "none of LITHIUM_LISTEN, LITHIUM_HOME, and LITHIUM_SOCKET".to_owned()
    } else {
        let given = settings.iter().map(|(variable, value)| format!("{variable}={}", shell_quoted(value)));
        given.collect::<Vec<_>>().join(" ")
    };
    let named = settings.iter().any(|(variable, _)| *variable == "LITHIUM_LISTEN");
    format!(
        "It runs with {given}. Each install sets these anew, from its own environment only: to change one, run it \
         again with every one the service should have. {}",
        reached(named, on_tailnet, stored)
    )
}

/// What other machines the daemon of a service given a place to listen, if `named`, by `install` itself, if
/// `on_tailnet`, lets in, and where it listens, as the setting it will find, `stored`, says: the setting, where there
/// is one, as the daemon puts it in force, and else what `LITHIUM_LISTEN` says.
fn reached(named: bool, on_tailnet: bool, stored: Result<Option<ReachableBy>, String>) -> String {
    let tailnet = format!("this machine's Tailscale address, port {SHARED_PORT}");
    let defaulted =
        "LITHIUM_LISTEN=tailscale is given it since Tailscale is installed here and LITHIUM_LISTEN is not set";
    let by = match stored {
        Err(why) => {
            return format!("It cannot read how this machine is set to be reached, so it listens nowhere: {why}");
        }
        Ok(None) if on_tailnet => {
            return format!(
                "{defaulted}: it listens for other machines at {tailnet}. To have it listen elsewhere, install it with \
                 LITHIUM_LISTEN set; lithium pair --reachable-by sets which machines can reach it, and wins over \
                 LITHIUM_LISTEN once set."
            );
        }
        Ok(None) if named => {
            return "It listens for other machines where LITHIUM_LISTEN names; lithium pair --reachable-by sets which \
                    machines can reach it, and wins over LITHIUM_LISTEN once set."
                .to_owned();
        }
        Ok(None) => {
            return "Without LITHIUM_LISTEN, no other machine can reach it; lithium pair --reachable-by sets which \
                    machines can, and wins over LITHIUM_LISTEN once set."
                .to_owned();
        }
        Ok(Some(by)) => by,
    };
    let set = match by {
        ReachableBy::Nobody => "set to be reached by no other machine",
        ReachableBy::Code => "set to be reached by code only",
        ReachableBy::Tailscale => "set to be reached by your devices on Tailscale and by code",
    };
    match by {
        ReachableBy::Nobody if on_tailnet => format!(
            "{defaulted}, but this machine is {set}, which wins, so it listens nowhere: lithium pair --reachable-by \
             changes that."
        ),
        ReachableBy::Nobody if named => format!(
            "LITHIUM_LISTEN names where to listen, but this machine is {set}, which wins, so it listens nowhere: \
             lithium pair --reachable-by changes that."
        ),
        ReachableBy::Nobody => {
            format!("This machine is {set}, so it listens nowhere: lithium pair --reachable-by changes that.")
        }
        _ if on_tailnet => format!(
            "{defaulted}: this machine is {set}, so it listens for other machines at {tailnet}. lithium pair \
             --reachable-by changes which machines can reach it."
        ),
        _ if named => format!(
            "This machine is {set}, so it listens for other machines where LITHIUM_LISTEN names. lithium pair \
             --reachable-by changes which machines can reach it."
        ),
        _ if crate::tailscale::installed() => format!(
            "LITHIUM_LISTEN names no place, but this machine is {set}, which wins, so it listens for other machines \
             at {tailnet}: lithium pair --reachable-by nobody has it listen nowhere."
        ),
        _ => format!(
            "This machine is {set}, but LITHIUM_LISTEN names no place and Tailscale is not installed here, so it has \
             nowhere to listen, and no other machine can reach it."
        ),
    }
}

/// `value` as a shell reads it back, quoted where it must be.
fn shell_quoted(value: &str) -> String {
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"/._-:,@%+=".contains(&byte)) {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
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
