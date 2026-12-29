//! Inspect this installation even when the daemon cannot start. Opening the store would
//! create files, migrate settings and recover interrupted work.

mod packages;

use crate::local_daemon::LocalDaemon;
use crate::{accounts, machines, projects, schedules, service, store};
use lithium_local::local_socket_path;
use lithium_protocol::machines::{Channel, MACHINES_VERSION, MachinesAnswer, MachinesRequest, ReleaseAction};
use lithium_protocol::{Home, PACKAGE_VERSION, PROTOCOL_VERSION, refuse_unread_settings};
use lithium_update::command_name;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;
use tokio::time::timeout;

pub const COMMAND: &str = "doctor";

fn help(lithium: &str) -> String {
    format!(
        "\
Usage: {lithium} doctor

Check the local packages, settings, login service and daemon connection.
Suggest repairs without changing files, starting the daemon or contacting
other machines. If the terminal app won't start, run lithiumd doctor.

Exit 1 if a problem is found. An on-demand daemon can be idle."
    )
}

const WITHIN: Duration = Duration::from_secs(5);

pub fn command(mut args: impl Iterator<Item = OsString>) -> ExitCode {
    let lithium = command_name();
    if let Some(first) = args.next() {
        if first == "-h" || first == "--help" {
            println!("{}", help(lithium));
            return ExitCode::SUCCESS;
        }
        eprintln!("{lithium} doctor: unexpected argument\n\nRun '{lithium} doctor --help' for usage.");
        return ExitCode::FAILURE;
    }
    if let Err(why) = refuse_unread_settings() {
        eprintln!("{lithium} doctor: {why}");
        return ExitCode::FAILURE;
    }
    match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime.block_on(check()),
        Err(error) => {
            eprintln!("{lithium} doctor: cannot start the checks ({error})");
            ExitCode::FAILURE
        }
    }
}

#[derive(Default)]
struct Report {
    problems: usize,
}

fn line(label: &str, message: &str) {
    let _ = writeln!(io::stdout(), "{label:>5}  {}", message.replace(char::is_control, " "));
}

impl Report {
    fn problem(&mut self, why: &str, remedy: &str) {
        self.problems += 1;
        line("Issue", why);
        line("", remedy);
    }
}

async fn check() -> ExitCode {
    let mut report = Report::default();
    line("Info", &format!("lithiumd {PACKAGE_VERSION}  (threads {PROTOCOL_VERSION}, machines {MACHINES_VERSION})"));
    packages::check(&mut report).await;
    let socket = local_socket_path();
    let home = Home::of_this_user();
    match &home {
        Ok(home) => settings(&mut report, home),
        Err(error) => report.problem(&error.to_string(), "Set LITHIUM_HOME to your Lithium data folder."),
    }
    let home = home.as_ref().ok();
    let service = login(&mut report, home, &socket).await;
    daemon(&mut report, home, &socket, service.as_ref()).await;
    match report.problems {
        0 => {
            line("", "No problems found.");
            ExitCode::SUCCESS
        }
        count => {
            let noun = if count == 1 { "problem" } else { "problems" };
            line("", &format!("{count} {noun} found. Run doctor again after making repairs."));
            ExitCode::FAILURE
        }
    }
}

fn settings(report: &mut Report, home: &Home) {
    let state = home.userdata();
    let before = report.problems;
    for directory in [&state, &home.worktrees()] {
        if let Err(error) = directory_access(directory) {
            report.problem(
                &format!("Cannot use {} ({error})", directory.display()),
                "Check LITHIUM_HOME and give your account access to this folder.",
            );
            return;
        }
    }
    line("OK", &format!("Home  {}", home.path().display()));
    if machines::listen_addresses().is_err() {
        report.problem(
            "Invalid LITHIUM_LISTEN in this shell.",
            "Use an address and port, lan or tailscale, or unset LITHIUM_LISTEN.",
        );
    }
    // A parser's error may quote a private setting. Report the file, never its contents.
    let checks = [
        (store::ACCOUNTS, accounts::File::read(&state.join(store::ACCOUNTS)).is_ok()),
        (store::PROJECTS, projects::ProjectsFile::read(&state.join(store::PROJECTS)).is_ok()),
        (store::SCHEDULES, schedules::SchedulesFile::read(&state.join(store::SCHEDULES)).is_ok()),
        ("interface.json", lithium_update::channel(&state, Channel::default()).is_ok()),
    ];
    for (name, readable) in checks {
        if !readable {
            report.problem(
                &format!("Cannot read {} with this version of Lithium.", state.join(name).display()),
                "Check permissions and the installed version. Back up the file before restoring a known good copy.",
            );
        }
    }
    if store::read_last_thread(&state.join(store::LAST_THREAD)).is_err() {
        report.problem(
            "Cannot read the last assigned thread ID in userdata/last-thread.",
            "Back up the data folder. Restore the highest thread ID ever assigned here or a higher one. Never reset it.",
        );
    }
    if report.problems == before {
        line("OK", "Startup settings");
    }
}

/// A fresh install may have no state yet. Check where it would be created without writing a probe file.
fn directory_access(directory: &Path) -> io::Result<()> {
    for path in directory.ancestors() {
        match path.metadata() {
            Err(error) if error.kind() == io::ErrorKind::NotFound && !path.is_symlink() => continue,
            Err(error) => return Err(error),
            Ok(metadata) if !metadata.is_dir() => return Err(io::ErrorKind::NotADirectory.into()),
            Ok(_) => {}
        }
        #[cfg(unix)]
        {
            use rustix::fs::{Access, access};
            access(path, Access::WRITE_OK | Access::EXEC_OK)?;
        }
        return Ok(());
    }
    Err(io::ErrorKind::NotFound.into())
}

async fn login(report: &mut Report, home: Option<&Home>, socket: &Path) -> Option<service::Service> {
    let service = match service::service() {
        Ok(service) => service,
        Err(_) => {
            report.problem("Cannot locate the login service.", "Check your home directory and LITHIUM_SERVICE.");
            return None;
        }
    };
    let enabled = timeout(WITHIN, service.check_startup())
        .await
        .unwrap_or_else(|_| Err("The login service manager did not answer.".into()));
    match enabled {
        Ok(false) => {
            line("OK", "Startup at login is off.");
            None
        }
        Err(why) => {
            report.problem(&why, &format!("Check {} and your login service manager.", service.file.display()));
            None
        }
        Ok(true) => {
            #[cfg(unix)]
            if let Some(home) = home
                && let Err((why, remedy)) = service.check_paths(home.path(), socket)
            {
                report.problem(&why, &remedy);
                return Some(service);
            }
            line("OK", &format!("Startup at login is on  {}", service.file.display()));
            Some(service)
        }
    }
}

enum Status {
    Idle,
    Incompatible { threads: u32, machines: u32 },
    Running(String),
}

async fn status(socket: &Path) -> Result<Status, String> {
    let Some((mut daemon, threads, machines)) = LocalDaemon::connect(socket).await? else { return Ok(Status::Idle) };
    if !threads.is_compatible() || !machines.is_compatible() {
        return Ok(Status::Incompatible { threads: threads.protocol, machines: machines.machines });
    }
    let request = MachinesRequest::Release { machine: None, action: ReleaseAction::Status };
    match daemon.ask(request).await? {
        MachinesAnswer::Release { status } if semver::Version::parse(&status.running).is_ok() => {
            Ok(Status::Running(status.running))
        }
        _ => Err("could not read the running version".into()),
    }
}

async fn daemon(report: &mut Report, home: Option<&Home>, socket: &Path, service: Option<&service::Service>) {
    let at = socket.display();
    let remedy = service.map_or_else(
        || format!("Check LITHIUM_SOCKET. Run '{} serve' in a terminal for startup errors.", command_name()),
        |service| {
            format!(
                "Check LITHIUM_SOCKET and the service log ({}). When idle, run '{} service restart'.",
                service.log(),
                command_name()
            )
        },
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if socket.metadata().is_ok_and(|meta| !meta.file_type().is_socket()) {
            report.problem(&format!("{at} is not a socket."), "Set LITHIUM_SOCKET to the daemon's socket path.");
            return;
        }
    }
    let status = timeout(WITHIN, status(socket))
        .await
        .unwrap_or_else(|_| Err(format!("no reply in {} seconds", WITHIN.as_secs())));
    let in_use = home.map(store::in_use).transpose();
    if let Err(error) = &in_use {
        report
            .problem(&format!("Cannot check the data folder's lock ({error})."), "Check permissions on userdata/lock.");
    }
    match status {
        Err(why) => report.problem(&format!("Cannot use the daemon at {at} ({why})."), &remedy),
        Ok(Status::Idle) if matches!(in_use, Ok(Some(true))) => report.problem(
            &format!("The data folder is busy, but no daemon answers at {at}."),
            "Check LITHIUM_SOCKET and LITHIUM_HOME against the running daemon. Leave the lock file in place.",
        ),
        Ok(Status::Idle) if service.is_some() => report.problem(&format!("No daemon listening at {at}."), &remedy),
        Ok(Status::Idle) => {
            #[cfg(unix)]
            if let Some(parent) = socket.parent().filter(|path| !path.as_os_str().is_empty())
                && let Err(error) = directory_access(parent)
            {
                report.problem(
                    &format!("Cannot create the socket at {at} ({error})."),
                    "Choose a writable directory for LITHIUM_SOCKET.",
                );
                return;
            }
            line("Idle", &format!("No daemon listening at {at}."));
            line("", &format!("Open Lithium or run '{} serve' to start it.", command_name()));
        }
        Ok(Status::Incompatible { threads, machines }) => {
            let older = if threads < PROTOCOL_VERSION || machines < MACHINES_VERSION {
                "the running daemon"
            } else {
                "this installation"
            };
            report.problem(
                &format!("Incompatible daemon at {at} (threads {threads}, machines {machines})."),
                &format!(
                    "Use the installer or open Updates in the settings for {older}. Finish active work before restarting."
                ),
            );
        }
        Ok(Status::Running(running)) if matches!(in_use, Ok(Some(false))) => {
            report.problem(
                &format!("The daemon {running} at {at} is not using this data folder."),
                "Match LITHIUM_HOME and LITHIUM_SOCKET to the same daemon.",
            );
        }
        Ok(Status::Running(running)) if running != PACKAGE_VERSION => {
            report.problem(
                &format!("The daemon at {at} runs {running}. This installation has {PACKAGE_VERSION}."),
                "Check LITHIUM_SOCKET and the version on PATH. Finish active work before restarting on the installed version.",
            );
        }
        Ok(Status::Running(running)) => line("OK", &format!("Running lithiumd {running} at {at}")),
    }
}
