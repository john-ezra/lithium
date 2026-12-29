//! An app starts the local daemon only when nothing is listening. Other commands, including an update checking
//! whether a daemon is running, use Link directly.

use crate::client::StartFailed;
use crate::link::{Disconnected, Link, Outage, Route};
use crate::local::{Home, home, local_socket_path, started_as};
use lithium_protocol::{ON_OPEN, lock_userdata};
use lithium_update::command_name;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

/// Allow for a slow login shell, which the daemon gives up to twenty seconds to answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);

pub(crate) fn absent(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
}

/// Both apps wait for their first link away from the drawing thread. The socket is local even when opening a
/// linked machine: it is this machine's daemon that makes the link to the other one.
/// A phone starts none, since the daemon it is paired with is not on it.
pub fn connect(runtime: &Runtime, route: &Route, on: Option<&str>) -> Result<Link, StartFailed> {
    let reach = || runtime.block_on(Link::reach_told(route, on));
    let refused = |(Disconnected { reason, outage }, _)| StartFailed { reason, outage };
    let failed = |reason: String| StartFailed { reason, outage: Outage::Refused };
    match reach() {
        Err((_, true)) if route.socket() == Some(&local_socket_path()) => {}
        result => return result.map_err(refused),
    }
    // Serialize opens until one daemon answers. Its own lock on the store still protects against a manual start.
    let state = Home::of_this_user().map_err(|error| failed(error.to_string()))?.userdata();
    let _guard = lock_userdata(&state).map_err(|error| failed(error.to_string()))?;
    match reach() {
        Err((_, true)) => {}
        result => return result.map_err(refused),
    }
    let mut daemon = launch().map_err(|error| failed(error.to_string()))?;
    let until = Instant::now() + ANSWER_WITHIN;
    let result = loop {
        match reach() {
            Err((_, true)) if Instant::now() < until => {
                if let Ok(Some(status)) = daemon.try_wait()
                    && !status.success()
                {
                    let why =
                        format!("Could not start Lithium. Run '{} serve' in a terminal for details", command_name());
                    break Err(failed(why));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err((_, true)) => {
                break Err(failed(format!(
                    "The daemon did not answer. Check the service log or run '{} serve' in a terminal",
                    command_name()
                )));
            }
            result => break result.map_err(refused),
        }
    };
    // A service launcher exits immediately, a standalone daemon may outlive this app.
    std::thread::spawn(move || daemon.wait());
    result
}

/// The daemon this app starts and restarts, by a path that goes on leading to the one in use after an update.
pub fn daemon() -> io::Result<PathBuf> {
    Ok(lithium_update::daemon_for(&started_as()?))
}

fn launch() -> io::Result<Child> {
    let daemon = daemon()?;
    let mut command = Command::new(&daemon);
    command.arg(ON_OPEN).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // Launch in the user's home as the service does. Keep relative overrides pointing at the same files.
    if let Some(home) = home() {
        for name in ["LITHIUM_HOME", "LITHIUM_SOCKET"] {
            if let Some(path) = std::env::var_os(name).filter(|p| !p.is_empty() && Path::new(p).is_relative()) {
                command.env(name, std::path::absolute(path)?);
            }
        }
        command.current_dir(home);
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000); // CREATE_NO_WINDOW
    command.spawn().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Cannot start {}: {error}. Install Lithium or run lithiumd separately", daemon.display()),
        )
    })
}
