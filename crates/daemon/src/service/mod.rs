//! Each of [`SETTINGS`] set where `install` runs is written into the service, and nothing else gives them to its
//! daemon, so that an interface started where `install` ran agrees with it. An installation that takes the service
//! over from another runs where none is set, so [`KEEP_SETTINGS`] has it keep those the service's file holds, and
//! whether the service starts at login. Whoever asks that has had a person agree to what a restart ends, but for the
//! Mac app, which asks as it opens once it has been moved: [`KEEP_WORK`] has the service stay as it is while its
//! daemon has work running. The service runs the program by the path it was reached by, links and all, so
//! that one reached through a link an upgrade moves, as mise's for a version is, runs the new version once the service
//! restarts. The daemon ends its terminals' processes as it stops, and its agents end their commands, either of which
//! may be a command here. So each command changes the disk first, and ends with the one request that stops the daemon,
//! which the manager carries out whether or not the command lives to hear the answer.

#[cfg_attr(windows, path = "login/windows.rs")]
mod login;
mod manager;

pub use login::take_login_environment;

use crate::machines::Own;
use lithium_protocol::machines::{AccessAsked, ReachableBy, SHARED_PORT, removed_word};
use lithium_protocol::{canonical, started_as};
use lithium_update::command_name;
use manager::Manager;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub const COMMAND: &str = "service";

pub const LOGIN: &str = "--login";

fn help(lithium: &str) -> String {
    format!(
        "\
Usage: {lithium} service <command>

  install [--access <access>]  Start the daemon now and at login
  install --keep-settings      Take over the installed service, settings kept
          [--keep-work]        Only when that ends no running work
  restart                      Restart the installed service
  uninstall                    Stop and remove the service

<access> is limited or full. Limited does the work it is handed and sees
nothing else of a group. Full has two work switches, --run-threads on|off
and --take-work on|off: whether the machine runs your threads, and whether
agents on other machines may work on it. One left out stays as it is.
Your Tailscale devices can discover a fresh service. Giving --access on a
new machine lets them request pairing. Approve requests with lithiumd pair.
After a reboot, you may need to sign in before connecting remotely.

install sets the service's LITHIUM_LISTEN, LITHIUM_HOME and LITHIUM_SOCKET
from where it runs, and drops any not set there. --keep-settings keeps the
ones the installed service has, for an installation that takes it over. A
service turned off at login stays off, and is not started.

Installing again restarts the service. A restart ends running turns,
processes in thread terminals and browser sessions."
    )
}

const KEEP_SETTINGS: &str = "--keep-settings";

const KEEP_WORK: &str = "--keep-work";

/// As long as a command waits for a daemon to say what its ending would end.
#[cfg(unix)]
const ANSWERED_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

const SETTINGS: [&str; 4] = ["LITHIUM_LISTEN", "LITHIUM_HOME", "LITHIUM_SOCKET", "LITHIUM_SERVICE"];

/// Given named from the root: the service runs in the user's home, not where `install` ran.
const PATHS: [&str; 2] = ["LITHIUM_HOME", "LITHIUM_SOCKET"];

pub fn command(args: impl Iterator<Item = OsString>) -> ExitCode {
    let lithium = command_name();
    let args: Vec<_> = args.collect();
    let words: Vec<_> = args.iter().map(|word| word.to_str().unwrap_or_default()).collect();
    if words.iter().any(|arg| matches!(*arg, "-h" | "--help")) {
        println!("{}", help(lithium));
        return ExitCode::SUCCESS;
    }
    let (words, switches) = AccessAsked::switches(&words);
    let done = match words[..] {
        ["install"] if switches.is_empty() => service().and_then(|service| service.install(None)),
        ["install", "--access", access] => {
            AccessAsked::read(access, &switches).and_then(|asked| service()?.install(Some(asked)))
        }
        ["install", KEEP_SETTINGS] if switches.is_empty() => service().and_then(|service| service.take_over(false)),
        ["install", KEEP_SETTINGS, KEEP_WORK] if switches.is_empty() => {
            service().and_then(|service| service.take_over(true))
        }
        ["restart"] if switches.is_empty() => service().and_then(|service| service.restart()),
        ["uninstall"] if switches.is_empty() => service().and_then(|service| service.uninstall()),
        _ => {
            let reason = match words[..] {
                [] => "choose install, restart or uninstall",
                ["install", "--kind", ..] => removed_word("--kind"),
                ["install", "--access"] | ["install"] => lithium_protocol::machines::ACCESS_WORDS,
                ["install", ..]
                    if words.contains(&KEEP_SETTINGS) && (words.contains(&"--access") || !switches.is_empty()) =>
                {
                    "--access and the work switches do not go with --keep-settings, which leaves the machine's \
                     access as it is"
                }
                ["install", ..] if words.contains(&KEEP_WORK) => {
                    "--keep-work goes after --keep-settings, and nothing else"
                }
                ["install" | "restart" | "uninstall", ..] => "unexpected service argument",
                _ => "unknown service command",
            };
            eprintln!("{lithium}: {reason}\n\nRun '{lithium} service --help' for usage.");
            return ExitCode::FAILURE;
        }
    };
    match done {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{lithium}: {error}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) struct Service {
    pub(crate) name: String,
    manager: Manager,
    home: PathBuf,
    pub(crate) file: PathBuf,
}

pub(crate) fn running_as_service() -> bool {
    std::env::args_os().nth(1).is_some_and(|arg| arg == LOGIN)
}

pub(crate) fn on_open() -> bool {
    std::env::args_os().nth(1).is_some_and(|arg| arg == lithium_protocol::ON_OPEN)
}

/// The daemon ends agents and releases its store before replacing itself.
pub(crate) static RESTART: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub async fn restart_requested() {
    RESTART.notified().await
}

static STOP: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Ready once the daemon is asked over its socket to end, as a signal asks it.
pub async fn stop_requested() {
    STOP.notified().await
}

/// Ends this daemon as whatever started it would have it end. A login service starts again a daemon that ends by
/// itself, so its manager is asked, and not waited on from a thread, since the stop it brings ends the wait.
pub(crate) async fn end() -> Result<(), String> {
    if !running_as_service() {
        STOP.notify_one();
        return Ok(());
    }
    let service = service()?;
    let mut stopping = tokio::process::Command::from(service.manager.stopping(&service.name));
    match stopping.stdin(std::process::Stdio::null()).status().await {
        Ok(stopped) if stopped.success() => Ok(()),
        Ok(stopped) => Err(format!("The service {} did not stop ({stopped}).", service.name)),
        Err(error) => Err(format!("Cannot stop the service {}: {error}", service.name)),
    }
}

/// Run once the Mac app that carries this daemon is removed, with the app as it last was: see
/// [`lithium_update::Installer::when_removed`]. The login service goes where it starts a program of that app, and
/// the daemon ends with its work, nobody asked, as the person has said so by removing the app. Removing a service
/// that runs this daemon is itself what ends it, and one that does not leaves it to end by itself.
pub fn end_with_app(app: &lithium_update::Installer) {
    // The service that started this daemon, where its program is gone, names the app as it was before a move.
    let own = |program: &Path| app.holds(program) || (running_as_service() && !program.exists());
    let removed = service().and_then(|service| match service.program() {
        Some(program) if own(&program) => service.uninstall().map(drop),
        _ => Ok(()),
    });
    if let Err(error) = removed {
        eprintln!("lithiumd: {error}");
    }
    STOP.notify_one();
}

/// Use an enabled service's saved settings without replacing a daemon that is already starting. Windows tasks
/// always stop a previous instance, so leave them to their login trigger. A service whose program is gone, as a
/// move between owners leaves it where it stopped part way, starts nothing, so this daemon serves in its place.
pub fn start_if_enabled() -> Result<bool, String> {
    if cfg!(windows) {
        return Ok(false);
    }
    let service = service()?;
    if !service.file.try_exists().map_err(|e| format!("Cannot check the login service: {e}"))?
        || !service.manager.enabled(&service.name)?
        || service.program().is_some_and(|program| !program.exists())
    {
        return Ok(false);
    }
    service.manager.run(&service.name, &service.file, false)?;
    Ok(true)
}

pub(crate) fn require_restartable() -> Result<(), String> {
    if on_open() {
        return Ok(());
    }
    if !running_as_service() {
        return Err("Finish active work, stop the foreground daemon and start it again after updating.".into());
    }
    service()?.installed()
}

pub(crate) fn launcher() -> Result<PathBuf, String> {
    let reached = started_as().map_err(|error| format!("cannot name this program to the service: {error}"))?;
    Ok(Manager::of_this_system().named(reached))
}

/// Run as the login service starts this daemon: has the service's file name this program as this version would,
/// where an older version named it otherwise. Its settings stay, and so does whether it starts at login. Its manager
/// goes on with the file it read, both names leading here, and takes the new one when it next reads the file, so
/// nothing is started or stopped.
pub fn name_this_program_anew() {
    let named = || -> Result<(), String> {
        let service = service()?;
        let Ok(had) = std::fs::read_to_string(&service.file) else { return Ok(()) };
        let Some(was) = service.manager.program(&had) else { return Ok(()) };
        let program = service.manager.named(was.clone());
        let here = std::env::current_exe().and_then(canonical);
        if program == was || !matches!((canonical(&was), here), (Ok(was), Ok(here)) if was == here) {
            return Ok(());
        }
        let settings = service.manager.settings(had.as_bytes()).map_err(|why| {
            format!(
                "the service {} still starts this program as {}, as its file {} cannot be written anew with its \
                 settings kept: {why}",
                service.name,
                was.display(),
                service.file.display()
            )
        })?;
        service.save(&service.manager.written(&service.home, &service.name, &program, &settings)?)?;
        service.manager.read_again()
    };
    if let Err(error) = named() {
        eprintln!("lithiumd: {error}");
    }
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
pub(crate) fn service() -> Result<Service, String> {
    let lithium_protocol::LoginService { name, home, file } = lithium_protocol::LoginService::of_this_user()?;
    let manager = Manager::of_this_system();
    Ok(Service { name, manager, home, file })
}

impl Service {
    pub(crate) fn log(&self) -> String {
        self.manager.log(&self.home, &self.name)
    }

    pub(crate) async fn check_startup(&self) -> Result<bool, String> {
        if !self.file.try_exists().map_err(|error| format!("Cannot check the login service ({error})"))? {
            return Ok(false);
        }
        let mut command = tokio::process::Command::from(self.manager.query(&self.name));
        let output = command
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|error| format!("Cannot check startup at login ({error})"))?;
        self.manager.startup_state(&self.name, output)
    }

    /// An enabled service starts with its saved paths, even when a shell points the apps elsewhere.
    #[cfg(unix)]
    pub(crate) fn check_paths(&self, home: &Path, socket: &Path) -> Result<(), (String, String)> {
        let lithium = command_name();
        let review = || {
            format!(
                "Review the service file. To replace it, run '{lithium} service install' with all desired settings \
                 when idle."
            )
        };
        let text = std::fs::read_to_string(&self.file)
            .map_err(|error| (format!("Cannot read the service file ({error})"), review()))?;
        let program =
            self.manager.program(&text).ok_or_else(|| ("Cannot identify the service's lithiumd.".into(), review()))?;
        let settings = self
            .manager
            .settings(text.as_bytes())
            .map_err(|_| ("Cannot read the login service settings.".into(), review()))?;
        let same = |a: &Path, b: &Path| a == b || matches!((canonical(a), canonical(b)), (Ok(a), Ok(b)) if a == b);
        if !std::env::current_exe().is_ok_and(|daemon| same(&program, &daemon)) {
            return Err((
                format!("The login service starts a different or missing daemon at {}", program.display()),
                format!(
                    "To use this installation, finish active work and run '{lithium} service install {KEEP_SETTINGS}' \
                     from your terminal."
                ),
            ));
        }
        let saved = |key| settings.iter().find(|(name, _)| *name == key).map(|(_, value)| PathBuf::from(value));
        let kept = saved("LITHIUM_HOME").unwrap_or_else(|| self.home.join(".lithium"));
        if !same(&kept, home) {
            return Err((
                format!("The service uses a different LITHIUM_HOME ({})", kept.display()),
                "Set LITHIUM_HOME in this shell to the service's data folder and check again.".into(),
            ));
        }
        let kept = saved("LITHIUM_SOCKET").unwrap_or_else(lithium_local::usual_socket_path);
        if !same(&kept, socket) {
            return Err((
                format!("The service uses a different LITHIUM_SOCKET ({})", kept.display()),
                "Use the service's socket in this shell and check again.".into(),
            ));
        }
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn log_file(&self) -> Option<PathBuf> {
        matches!(self.manager, Manager::Launchd).then(|| self.manager.log_file(&self.home, &self.name))
    }

    fn configure(&self, program: &Path, access: Option<AccessAsked>) -> Result<String, String> {
        // Read as the daemon reads it, so that no service is written whose daemon would refuse to start.
        crate::machines::listen_addresses()?;
        let mut settings = settings()?;
        // Set and empty, it says to listen nowhere.
        let on_tailnet = std::env::var_os("LITHIUM_LISTEN").is_none() && crate::tailscale::installed();
        if on_tailnet {
            settings.insert(0, ("LITHIUM_LISTEN", crate::machines::AFTER_ACCESS.to_owned()));
        }
        let written = self.manager.written(&self.home, &self.name, program, &settings)?;
        if let Some(access) = access {
            crate::machines::install_access(access)?;
        }
        self.save(&written)?;
        Ok(given(&settings, on_tailnet, crate::machines::stored_reachability()))
    }

    fn save(&self, written: &str) -> Result<(), String> {
        write(&self.file, &self.manager.encoded(written))
            .map_err(|error| format!("cannot write {}: {error}", self.file.display()))
    }

    fn install(&self, access: Option<AccessAsked>) -> Result<String, String> {
        let program = launcher()?;
        let settings = self.configure(&program, access)?;
        self.start(&program, &settings)
    }

    /// Installs the service for this program with the settings its file has, and none from where this runs: the
    /// machine's access and how it is reached are in the home those settings name, which may not be the one named here.
    /// Whether it starts at login is kept as well, so one turned off is neither turned on nor started. With
    /// `keep_work`, one that would be started is left wholly as it is while its daemon has work running, which
    /// starting it anew would end: whoever asked asks again later.
    fn take_over(&self, keep_work: bool) -> Result<String, String> {
        let program = launcher()?;
        let had = match std::fs::read(&self.file) {
            Ok(had) => had,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!(
                    "the service {} is not installed, so it has no settings to keep: {} service install installs it",
                    self.name,
                    command_name()
                ));
            }
            Err(error) => return Err(format!("cannot read {}: {error}", self.file.display())),
        };
        let settings = self.manager.settings(&had).map_err(|why| {
            format!(
                "cannot keep the settings of the service {}, written in {}: {why}. Nothing was changed. To write the \
                 service anew, run {} service install with every setting it should have.",
                self.name,
                self.file.display(),
                command_name()
            )
        })?;
        let at_login = self.manager.enabled(&self.name).map_err(|why| {
            format!("cannot tell whether the service {} starts at login, so nothing was changed: {why}", self.name)
        })?;
        if keep_work
            && at_login
            && let Some(work) = self.work(&settings)?
        {
            return Err(format!(
                "the service {} was left as it is, since starting it anew would end {work}. Run this again once that \
                 work is done.",
                self.name
            ));
        }
        self.save(&self.manager.written(&self.home, &self.name, &program, &settings)?)?;
        let kept = format!(
            "{}, as the service it replaces did: {KEEP_SETTINGS} takes these from that service's file, and none from \
             where it runs.",
            shown(&settings)
        );
        if at_login {
            return self.start(&program, &format!("It runs with {kept}"));
        }
        self.manager.read_again()?;
        Ok(format!(
            "The service {} is installed for {} and stays off at login, as it was. Nothing was started or stopped: \
             the daemon starts when an interface opens. Its log: {}\nOnce turned on, it runs with {kept}",
            self.name,
            program.display(),
            self.log()
        ))
    }

    /// What ending the daemon that serves with `settings` would end, in words, where that is any work. `Err` where a
    /// daemon is there and does not say, which is no leave to end it.
    #[cfg(unix)]
    fn work(&self, settings: &[(&str, String)]) -> Result<Option<String>, String> {
        let saved = settings.iter().find(|(name, _)| *name == "LITHIUM_SOCKET").map(|(_, socket)| socket.into());
        let socket: PathBuf = saved.unwrap_or_else(lithium_local::usual_socket_path);
        let unasked = |why: String| {
            format!(
                "the service {} was left as it is, since the daemon at {} did not say whether it has work running \
                 ({why})",
                self.name,
                socket.display()
            )
        };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
        let runtime = runtime.map_err(|error| unasked(error.to_string()))?;
        let asked = runtime.block_on(async {
            tokio::time::timeout(ANSWERED_WITHIN, crate::local_daemon::LocalDaemon::stop_offer(&socket)).await
        });
        let offer = match asked {
            Ok(Ok(Some((_, offer)))) => offer,
            Ok(Ok(None)) => return Ok(None),
            Ok(Err(why)) => return Err(unasked(why)),
            Err(_) => return Err(unasked(format!("no answer in {} seconds", ANSWERED_WITHIN.as_secs()))),
        };
        Ok(lithium_update::interrupted_work(offer.turns, offer.terminals, offer.browsers))
    }

    /// No service's settings are read back on Windows yet, so nothing there comes to ask.
    #[cfg(windows)]
    fn work(&self, _: &[(&str, String)]) -> Result<Option<String>, String> {
        Err(format!("the service {} was left as it is, since its daemon cannot be asked on Windows yet", self.name))
    }

    fn start(&self, program: &Path, settings: &str) -> Result<String, String> {
        self.manager.start(&self.name, &self.file)?;
        Ok(format!(
            "The service {} starts {} now and at login. Its log: {}\n{}",
            self.name,
            program.display(),
            self.log(),
            settings
        ))
    }

    fn restart(&self) -> Result<String, String> {
        self.installed()?;
        self.manager.restart(&self.name, &self.file)?;
        Ok(format!("The service {} runs again.", self.name))
    }

    pub(crate) fn uninstall(&self) -> Result<String, String> {
        if self.installed().is_err() {
            return Ok(format!("The service {} is not installed.", self.name));
        }
        self.manager.remove(&self.name, &self.file)?;
        Ok(format!("The service {} is stopped and removed.", self.name))
    }

    /// The program the installed service starts, as its file names it.
    pub(crate) fn program(&self) -> Option<PathBuf> {
        self.manager.program(&std::fs::read_to_string(&self.file).ok()?)
    }

    /// Stops the service's daemon and leaves its file, for another installation's `install` to write anew.
    pub(crate) fn stop(&self) -> Result<(), String> {
        self.manager.stop(&self.name)
    }

    fn installed(&self) -> Result<(), String> {
        match self.file.try_exists() {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!(
                "the service {} is not installed: {} service install installs it",
                self.name,
                command_name()
            )),
            Err(error) => Err(format!("cannot tell whether {} is there: {error}", self.file.display())),
        }
    }
}

fn settings() -> Result<Vec<(&'static str, String)>, String> {
    let mut settings = Vec::new();
    for variable in SETTINGS {
        // An explicit empty address list opts out of automatic Tailscale discovery.
        let Some(value) = std::env::var_os(variable).filter(|value| variable == "LITHIUM_LISTEN" || !value.is_empty())
        else {
            continue;
        };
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
    let named = settings.iter().any(|(variable, value)| *variable == "LITHIUM_LISTEN" && !value.is_empty());
    format!(
        "It runs with {}. Each install sets these anew, from its own environment only: to change one, run it \
         again with every one the service should have. {}",
        shown(settings),
        reached(named, on_tailnet, stored)
    )
}

fn shown(settings: &[(&str, String)]) -> String {
    if settings.is_empty() {
        return "none of LITHIUM_LISTEN, LITHIUM_HOME, and LITHIUM_SOCKET".to_owned();
    }
    let shown = settings.iter().map(|(variable, value)| format!("{variable}={}", shell_quoted(value)));
    shown.collect::<Vec<_>>().join(" ")
}

fn reached(named: bool, on_tailnet: bool, stored: Result<Option<Own>, String>) -> String {
    let tailnet = format!("this machine's Tailscale address, port {SHARED_PORT}");
    let defaulted = "Tailscale is installed here and LITHIUM_LISTEN is not set";
    let discovery = "Your Tailscale devices can discover this machine. Pairing is disabled.";
    let own = match stored {
        Err(why) => {
            return format!("It cannot read this machine's access, so it listens nowhere. {why}");
        }
        Ok(None) if on_tailnet || !named => {
            let state = if on_tailnet { discovery } else { "This machine is local only." };
            return format!("{state} Choose Form or join a group to share work.");
        }
        Ok(own) => own.unwrap_or(Own::FRESH),
    };
    if own.closed {
        return "Listening is disabled. Use lithium pair --reachable-by to enable it.".to_owned();
    }
    if own.lan == Some(true) && (on_tailnet || !named) {
        return format!(
            "It accepts connections on your local network at port {SHARED_PORT}. Use lithium pair --lan off to stop local network listening."
        );
    }
    let Some(by) = own.by else {
        return match (on_tailnet, named) {
            (true, _) if own.lan == Some(false) => discovery.to_owned(),
            (true, _) => format!(
                "{defaulted}: it listens for other machines at {tailnet}. To have it listen elsewhere, install it with \
                 LITHIUM_LISTEN set; lithium pair --reachable-by sets how a machine pairs with it, and holds over \
                 LITHIUM_LISTEN once set."
            ),
            (false, true) => "It listens for other machines where LITHIUM_LISTEN names; lithium pair --reachable-by \
                              sets how a machine pairs with it, and holds over LITHIUM_LISTEN once set."
                .to_owned(),
            (false, false) => {
                "This machine is local only. Use lithium pair --lan on to listen on a trusted local network.".to_owned()
            }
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
             at {tailnet}."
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
fn write(file: &Path, text: &[u8]) -> std::io::Result<()> {
    let folder = file.parent().ok_or_else(|| std::io::Error::other("it is in no folder"))?;
    std::fs::create_dir_all(folder)?;
    let mut beside = file.as_os_str().to_owned();
    beside.push(format!(".{}.new", std::process::id()));
    std::fs::write(&beside, text)?;
    std::fs::rename(&beside, file).inspect_err(|_| {
        let _ = std::fs::remove_file(&beside);
    })
}
