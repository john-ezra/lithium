//! Each of [`SETTINGS`] set where `install` runs is written into the service, and nothing else gives them to its
//! daemon, so that an interface started where `install` ran agrees with it. The service runs the program by the path it
//! was reached by, links and all, so that one reached through a link an upgrade moves, as mise's for a version is, runs
//! the new version once the service restarts. The daemon ends its terminals' processes as it stops, and its agents end
//! their commands, either of which may be a command here. So each command changes the disk first, and ends with the one
//! request that stops the daemon, which the manager carries out whether or not the command lives to hear the answer.

mod login;
mod manager;

pub use login::take_login_environment;

use crate::machines::Own;
use lithium_protocol::machines::{MachineKind, ReachableBy, SHARED_PORT};
use lithium_protocol::started_as;
use manager::Manager;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub const COMMAND: &str = "service";

pub const LOGIN: &str = "--login";

const HELP: &str = "\
Usage: lithiumd service <command>

  install [--kind <kind>]  Start the daemon now and at login
  restart                  Restart the installed service
  uninstall                Stop and remove the service

Kinds: controller (send), worker (receive), both
By default, worker and both let your Tailscale devices pair without a code.

Installing again restarts the service. A restart ends running turns and
processes in thread terminals.";

const SETTINGS: [&str; 4] = ["LITHIUM_LISTEN", "LITHIUM_HOME", "LITHIUM_SOCKET", "LITHIUM_SERVICE"];

/// Given named from the root: the service runs in the user's home, not where `install` ran.
const PATHS: [&str; 2] = ["LITHIUM_HOME", "LITHIUM_SOCKET"];

pub fn command(args: impl Iterator<Item = OsString>) -> ExitCode {
    let args: Vec<_> = args.collect();
    let words: Vec<_> = args.iter().map(|word| word.to_str().unwrap_or_default()).collect();
    if words.iter().any(|arg| matches!(*arg, "-h" | "--help")) {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let done = match words[..] {
        ["install"] => service().and_then(|service| service.install(None)),
        ["install", "--kind", kind] => {
            kind.parse::<MachineKind>().map_err(str::to_owned).and_then(|kind| service()?.install(Some(kind)))
        }
        ["restart"] => service().and_then(|service| service.restart()),
        ["uninstall"] => service().and_then(|service| service.uninstall()),
        _ => {
            let reason = match words[..] {
                [] => "choose install, restart or uninstall",
                ["install", "--kind"] => "--kind requires controller, worker or both",
                ["install" | "restart" | "uninstall", ..] => "unexpected service argument",
                _ => "unknown service command",
            };
            eprintln!("lithiumd: {reason}\n\nRun 'lithiumd service --help' for usage.");
            return ExitCode::FAILURE;
        }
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

struct Service {
    name: String,
    manager: Manager,
    home: PathBuf,
    file: PathBuf,
}

pub(crate) fn running_as_service() -> bool {
    std::env::args_os().nth(1).is_some_and(|arg| arg == LOGIN)
}

pub(crate) fn require_login_service() -> Result<(), String> {
    if !running_as_service() {
        return Err("Foreground daemon. Use lithium update on this machine.".into());
    }
    service()?.installed()
}

pub(crate) fn launcher() -> Result<PathBuf, String> {
    started_as().map_err(|error| format!("cannot name this program to the service: {error}"))
}

/// A settings change applies at the next login. Installing again would replace the saved
/// environment and end the very session that asked for the change.
pub(crate) fn startup(program: Result<PathBuf, String>, enabled: Option<bool>) -> Result<bool, String> {
    static CHANGING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = CHANGING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let service = service()?;
    let installed = service.file.try_exists().map_err(|e| format!("Cannot check the login service: {e}"))?;
    if !installed && enabled != Some(true) {
        return Ok(false);
    }
    if let Some(on) = enabled {
        if !installed {
            service.configure(&program?, None)?;
        } else if on {
            service.manager.linger()?;
        }
        service.manager.set_enabled(&service.name, on)?;
    }
    let actual = service.manager.enabled(&service.name)?;
    if enabled.is_some_and(|asked| asked != actual) {
        return Err("The service manager did not apply the change. Refresh to check again.".into());
    }
    Ok(actual)
}

/// `LITHIUM_SERVICE` names another, so that one installed to be tried leaves the user's own alone.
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
    fn configure(&self, program: &Path, kind: Option<MachineKind>) -> Result<String, String> {
        // Read as the daemon reads it, so that no service is written whose daemon would refuse to start.
        crate::machines::listen_addresses()?;
        let mut settings = settings()?;
        // Set and empty, it says to listen nowhere.
        let on_tailnet = std::env::var_os("LITHIUM_LISTEN").is_none() && crate::tailscale::installed();
        if on_tailnet {
            settings.insert(0, ("LITHIUM_LISTEN", crate::machines::AFTER_KIND.to_owned()));
        }
        let written = self.manager.written(&self.home, &self.name, program, &settings)?;
        self.manager.linger()?;
        if let Some(kind) = kind {
            crate::machines::install_kind(kind)?;
        }
        write(&self.file, &written).map_err(|error| format!("cannot write {}: {error}", self.file.display()))?;
        Ok(given(&settings, on_tailnet, crate::machines::stored_reachability()))
    }

    fn install(&self, kind: Option<MachineKind>) -> Result<String, String> {
        let program = launcher()?;
        let settings = self.configure(&program, kind)?;
        self.manager.start(&self.name, &self.file)?;
        Ok(format!(
            "The service {} runs {} from every login on, and runs now. Its log: {}\n{}",
            self.name,
            program.display(),
            self.manager.log(&self.home, &self.name),
            settings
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

/// Tells the user what the service runs with, so that a setting dropped by leaving it out is seen.
fn given(settings: &[(&str, String)], on_tailnet: bool, stored: Result<Option<Own>, String>) -> String {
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

fn reached(named: bool, on_tailnet: bool, stored: Result<Option<Own>, String>) -> String {
    let tailnet = format!("this machine's Tailscale address, port {SHARED_PORT}");
    let defaulted = "Tailscale is installed here and LITHIUM_LISTEN is not set";
    let own = match stored {
        Err(why) => {
            return format!("It cannot read this machine's kind, so it listens nowhere, as a controller does: {why}");
        }
        Ok(None) if on_tailnet || !named => return "This machine is local only. Choose its kind when pairing or with lithium pair --kind controller, worker or both.".to_owned(),
        Ok(own) => own.unwrap_or_default(),
    };
    if own.kind == MachineKind::Controller {
        let controller = "machine is a controller, which wins, so it listens nowhere: lithium pair --kind both changes \
                          that.";
        return match (on_tailnet, named) {
            (true, _) => format!("{defaulted}, but this {controller}"),
            (false, true) => format!("LITHIUM_LISTEN names where to listen, but this {controller}"),
            (false, false) => "This machine is a controller, so it listens nowhere: lithium pair --kind both changes \
                               that."
                .to_owned(),
        };
    }
    let Some(by) = own.by else {
        return match (on_tailnet, named) {
            (true, _) => format!(
                "{defaulted}: it listens for other machines at {tailnet}. To have it listen elsewhere, install it with \
                 LITHIUM_LISTEN set; lithium pair --reachable-by sets how a machine pairs with it, and holds over \
                 LITHIUM_LISTEN once set."
            ),
            (false, true) => "It listens for other machines where LITHIUM_LISTEN names; lithium pair --reachable-by \
                              sets how a machine pairs with it, and holds over LITHIUM_LISTEN once set."
                .to_owned(),
            (false, false) => "Without LITHIUM_LISTEN, it listens nowhere, so no other machine can reach it; lithium \
                               pair --reachable-by has it listen, and holds over LITHIUM_LISTEN once set."
                .to_owned(),
        };
    };
    let set = match by {
        ReachableBy::Code => "set to be reached by code only",
        ReachableBy::Tailscale => "set to be reached by your devices on Tailscale and by code",
    };
    match (on_tailnet, named) {
        (true, _) => format!(
            "{defaulted}: this machine is {set}, so it listens for other machines at {tailnet}. lithium pair \
             --reachable-by changes how a machine pairs with it."
        ),
        (false, true) => format!(
            "This machine is {set}, so it listens for other machines where LITHIUM_LISTEN names. lithium pair \
             --reachable-by changes how a machine pairs with it."
        ),
        (false, false) if crate::tailscale::installed() => format!(
            "LITHIUM_LISTEN names no place, but this machine is {set}, which wins, so it listens for other machines \
             at {tailnet}: lithium pair --kind controller has it listen nowhere."
        ),
        (false, false) => format!(
            "This machine is {set}, but LITHIUM_LISTEN names no place and Tailscale is not installed here, so it has \
             nowhere to listen, and no other machine can reach it."
        ),
    }
}

fn shell_quoted(value: &str) -> String {
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"/._-:,@%+=".contains(&byte)) {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

/// Written beside it first and then renamed into place, so that the service manager never reads half of it.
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
