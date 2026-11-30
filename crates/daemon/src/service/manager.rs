//! The two service managers a service of the user's login session is installed with: systemd's user manager on
//! Linux, and launchd on macOS. Both are written here for every system, and the one this system has is chosen as it
//! runs, so that a build on either checks both.

use super::LOGIN;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug)]
pub(super) enum Manager {
    Systemd,
    Launchd,
}

/// The first line of what is written, for whoever reads it.
const WRITTEN_BY: &str = "Written by `lithiumd service install`. The daemon takes PATH, LITHIUM_LISTEN, LITHIUM_HOME, \
                          and LITHIUM_SOCKET from your login shell: change them there, then run `lithiumd service \
                          restart`.";

impl Manager {
    pub(super) fn of_this_system() -> Self {
        if cfg!(target_os = "macos") { Self::Launchd } else { Self::Systemd }
    }

    /// Where the service `name` of the user whose home is `home` is installed: in the user's own folder of systemd
    /// units, or of launchd agents.
    pub(super) fn file(self, home: &Path, name: &str) -> PathBuf {
        match self {
            Self::Systemd => {
                let config =
                    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|config| config.is_absolute());
                let config = config.unwrap_or_else(|| home.join(".config"));
                config.join("systemd").join("user").join(format!("{name}.service"))
            }
            Self::Launchd => home.join("Library").join("LaunchAgents").join(format!("{name}.plist")),
        }
    }

    /// Where the service's log is read.
    pub(super) fn log(self, home: &Path, name: &str) -> String {
        match self {
            Self::Systemd => format!("journalctl --user -u {name}.service"),
            Self::Launchd => log_file(home, name).display().to_string(),
        }
    }

    /// What the service `name`, which runs `program` as `lithiumd --login`, is written as.
    pub(super) fn written(self, home: &Path, name: &str, program: &Path) -> Result<String, String> {
        let utf8 = |path: &Path| {
            path.to_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("a service cannot name {}, which is not UTF-8", path.display()))
        };
        let program = utf8(program)?;
        match self {
            Self::Systemd => {
                // systemd takes no executable with one of these in its path, quoted or not.
                if program.chars().any(|character| character.is_control() || matches!(character, '"' | '\'' | '\\')) {
                    return Err(format!(
                        "systemd cannot run {program:?}, whose path holds a quote, a backslash, or a control character"
                    ));
                }
                // systemd expands its specifiers, which begin with %, in the executable's path too.
                let program = program.replace('%', "%%");
                let program = if program.contains(char::is_whitespace) { format!("\"{program}\"") } else { program };
                Ok(format!(
                    "# {WRITTEN_BY}\n\
                     [Unit]\n\
                     Description=Lithium daemon\n\
                     StartLimitIntervalSec=300\n\
                     StartLimitBurst=5\n\
                     \n\
                     [Service]\n\
                     Type=simple\n\
                     WorkingDirectory=%h\n\
                     ExecStart={program} {LOGIN}\n\
                     KillMode=mixed\n\
                     OOMPolicy=continue\n\
                     Restart=always\n\
                     RestartSec=5\n\
                     \n\
                     [Install]\n\
                     WantedBy=default.target\n"
                ))
            }
            Self::Launchd => {
                let (log, home) = (utf8(&log_file(home, name))?, utf8(home)?);
                let (name, program, home, log) = (escaped(name), escaped(&program), escaped(&home), escaped(&log));
                Ok(format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                     <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
                     \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                     <!-- {WRITTEN_BY} -->\n\
                     <plist version=\"1.0\">\n\
                     <dict>\n\
                     \x20 <key>Label</key>\n\
                     \x20 <string>{name}</string>\n\
                     \x20 <key>ProgramArguments</key>\n\
                     \x20 <array>\n\
                     \x20   <string>{program}</string>\n\
                     \x20   <string>{LOGIN}</string>\n\
                     \x20 </array>\n\
                     \x20 <key>WorkingDirectory</key>\n\
                     \x20 <string>{home}</string>\n\
                     \x20 <key>RunAtLoad</key>\n\
                     \x20 <true/>\n\
                     \x20 <key>KeepAlive</key>\n\
                     \x20 <true/>\n\
                     \x20 <key>ThrottleInterval</key>\n\
                     \x20 <integer>5</integer>\n\
                     \x20 <key>ProcessType</key>\n\
                     \x20 <string>Interactive</string>\n\
                     \x20 <key>StandardOutPath</key>\n\
                     \x20 <string>{log}</string>\n\
                     \x20 <key>StandardErrorPath</key>\n\
                     \x20 <string>{log}</string>\n\
                     </dict>\n\
                     </plist>\n"
                ))
            }
        }
    }

    /// Has the service manager take the service `name` as written at `file`, start it at every login, and start it
    /// now, or again where it runs.
    pub(super) fn start(self, name: &str, file: &Path) -> Result<(), String> {
        match self {
            Self::Systemd => {
                systemctl("read the units again", &["daemon-reload"])?;
                systemctl("have the service start at login", &["--quiet", "enable", &unit(name)])?;
            }
            // A `launchctl disable` the user made would have launchd refuse the agent.
            Self::Launchd => _ = quietly(Command::new("launchctl").args(["enable", &target(name)])),
        }
        self.restart(name, file)
    }

    /// Has the service manager start the service `name`, written at `file`, again, or start it where it does not
    /// run.
    pub(super) fn restart(self, name: &str, file: &Path) -> Result<(), String> {
        match self {
            Self::Systemd => {
                // A service that failed too often to be started again is started only once that is forgotten.
                _ = quietly(Command::new("systemctl").args(["--user", "reset-failed", &unit(name)]));
                systemctl("start the service", &["restart", &unit(name)])
            }
            // launchd reads an agent's file only as it takes the agent, so the agent is let go and taken again, two
            // requests, made from a session of their own: the daemon, as it stops, ends the sessions of its
            // terminals, where this command may run, and this one it does not reach.
            Self::Launchd => {
                let file = file.to_str().ok_or("the agent's path is not UTF-8")?;
                let mut command = Command::new("/bin/sh");
                command.args([
                    "-c",
                    "launchctl bootout --wait \"$1\" 2> /dev/null; exec launchctl bootstrap \"$2\" \"$3\"",
                    "sh",
                    &target(name),
                    &domain(),
                    file,
                ]);
                // SAFETY: the closure runs in the forked child, and setsid is safe to call there.
                unsafe {
                    command
                        .pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
                }
                ran("start the service", &mut command)
            }
        }
    }

    /// Has the service manager stop the service `name` and forget it, and removes its `file`. Stopping it is the
    /// last thing done.
    pub(super) fn remove(self, name: &str, file: &Path) -> Result<(), String> {
        let removed =
            || std::fs::remove_file(file).map_err(|error| format!("cannot remove {}: {error}", file.display()));
        match self {
            Self::Systemd => {
                // systemd reads which links to take away from the unit's file, so the unit is disabled while it is
                // there; once it has been read again without it, the running service is still known, to be stopped.
                systemctl("have the service no longer start at login", &["--quiet", "disable", &unit(name)])?;
                removed()?;
                systemctl("read the units again", &["daemon-reload"])?;
                systemctl("stop the service", &["stop", &unit(name)])
            }
            Self::Launchd => {
                removed()?;
                // An agent launchd has not taken has nothing to stop.
                _ = quietly(Command::new("launchctl").args(["bootout", &target(name)]));
                Ok(())
            }
        }
    }
}

/// Where a launchd agent's standard output and error go, in `home`: launchd keeps no journal, and this is where macOS
/// keeps a user's logs, as Console shows them.
fn log_file(home: &Path, name: &str) -> PathBuf {
    home.join("Library").join("Logs").join(format!("{name}.log"))
}

/// The systemd unit of the service `name`.
fn unit(name: &str) -> String {
    format!("{name}.service")
}

/// The user's launchd domain: the session the user logged in to.
fn domain() -> String {
    // SAFETY: getuid takes no arguments, touches no memory, and cannot fail.
    format!("gui/{}", unsafe { libc::getuid() })
}

/// The launchd agent `name`, in the user's domain.
fn target(name: &str) -> String {
    format!("{}/{name}", domain())
}

/// `text`, as a plist's string holds it.
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Runs `systemctl --user` with `args`, to do `what`.
fn systemctl(what: &str, args: &[&str]) -> Result<(), String> {
    ran(what, Command::new("systemctl").arg("--user").args(args))
}

/// Runs `command`, to do `what`, what it says the user's to read, and fails, saying so, if it fails.
fn ran(what: &str, command: &mut Command) -> Result<(), String> {
    let shown = std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|word| word.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    match command.stdin(Stdio::null()).status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("could not {what}: `{shown}` ended with {status}")),
        Err(error) => Err(format!("could not {what}: `{shown}` would not start: {error}")),
    }
}

/// Runs `command` with nothing to read, for what is done as well as it can be.
fn quietly(command: &mut Command) -> std::io::Result<std::process::ExitStatus> {
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()
}
