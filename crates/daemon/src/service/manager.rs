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
const WRITTEN_BY: &str = "Written by `lithiumd service install`, with each of LITHIUM_LISTEN, LITHIUM_HOME, and \
                          LITHIUM_SOCKET that was set where it ran, and LITHIUM_LISTEN=tailscale where that was not \
                          set and Tailscale is installed: to change them, run it again with every one the service \
                          should have. The daemon takes PATH from your login shell.";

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

    /// What the service `name`, which runs `program` as `lithiumd --login` with the environment variables
    /// `settings`, is written as.
    pub(super) fn written(
        self,
        home: &Path,
        name: &str,
        program: &Path,
        settings: &[(&str, String)],
    ) -> Result<String, String> {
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
                let program = systemd_quoted(&program);
                let environment: String = settings
                    .iter()
                    .map(|(variable, value)| format!("Environment={variable}={}\n", systemd_quoted(value)))
                    .collect();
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
                     {environment}\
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
                let environment = if settings.is_empty() {
                    String::new()
                } else {
                    let variables: String = settings
                        .iter()
                        .map(|(variable, value)| {
                            format!("    <key>{variable}</key>\n    <string>{}</string>\n", escaped(value))
                        })
                        .collect();
                    format!("  <key>EnvironmentVariables</key>\n  <dict>\n{variables}  </dict>\n")
                };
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
                     {environment}\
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

    /// Has the service run from boot on, and on after the user's last session ends, which systemd's user manager does
    /// only for a user who lingers: turns lingering on where it is off, as T3 Code does as it installs, without asking
    /// for a password, which the system's policy commonly lets users do for themselves, and fails where it cannot.
    /// launchd has no such thing.
    pub(super) fn linger(self) -> Result<(), String> {
        let Self::Systemd = self else { return Ok(()) };
        let user = user();
        let shown = Command::new("loginctl")
            .args(["show-user", &user, "--property=Linger", "--value"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let lingers = shown.ok().filter(|shown| shown.status.success()).map(|shown| shown.stdout);
        match lingers.as_deref().map(|lingers| String::from_utf8_lossy(lingers).trim().to_owned()).as_deref() {
            Some("yes") => Ok(()),
            Some("no") => {
                let enabled = Command::new("loginctl")
                    .args(["enable-linger", "--no-ask-password", &user])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .status();
                match enabled {
                    Ok(status) if status.success() => Ok(()),
                    _ => Err("lingering is off, so systemd would stop the service when your last session ends, and \
                              start it only when you log in again, and it could not be turned on: run `sudo loginctl \
                              enable-linger \"$(id -un)\"`, then `lithiumd service install` again"
                        .to_owned()),
                }
            }
            _ => Err("cannot tell whether systemd keeps the service running once you log out: run `loginctl \
                      show-user \"$(id -un)\" --property=Linger`, and check that systemd-logind runs"
                .to_owned()),
        }
    }

    /// Has the service manager take the service `name` as written at `file`, start it at every login, and start it
    /// now, or again where it runs.
    pub(super) fn start(self, name: &str, file: &Path) -> Result<(), String> {
        match self {
            Self::Systemd => {
                systemctl("read the units again", &["daemon-reload"])?;
                systemctl("have the service start at login", &["--quiet", "enable", &unit(name)])?;
                self.restart(name, file)
            }
            // launchd reads an agent's file only as it takes the agent, so the agent is let go and taken again, two
            // requests, made from a session of their own: the daemon, as it stops, ends the sessions of its
            // terminals, where this command may run, and this one it does not reach. An agent's command is not so
            // spared: `claude` ends every process the command started, whatever its session, as it is stopped.
            Self::Launchd => {
                // A `launchctl disable` the user made would have launchd refuse the agent.
                _ = quietly(Command::new("launchctl").args(["enable", &target(name)]));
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

    /// Has the service manager start the service `name` again, as it is written at `file`, or start it where it does
    /// not run.
    pub(super) fn restart(self, name: &str, file: &Path) -> Result<(), String> {
        match self {
            Self::Systemd => {
                // A service that failed too often to be started again is started only once that is forgotten.
                _ = quietly(Command::new("systemctl").args(["--user", "reset-failed", &unit(name)]));
                systemctl("start the service", &["restart", &unit(name)])
            }
            Self::Launchd => {
                let held = quietly(Command::new("launchctl").args(["print", &target(name)]))
                    .map_err(|error| format!("could not ask launchd for the service: {error}"))?
                    .success();
                if held {
                    // One request, which launchd carries out whether or not the command that made it is ended
                    // first. It starts the agent as launchd last read it, which is as written, since `install`, the
                    // one command that writes the file, has launchd take the agent again as it does.
                    ran("start the service again", Command::new("launchctl").args(["kickstart", "-k", &target(name)]))
                } else {
                    let file = file.to_str().ok_or("the agent's path is not UTF-8")?;
                    ran("start the service", Command::new("launchctl").args(["bootstrap", &domain(), file]))
                }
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
    format!("gui/{}", user())
}

/// The user this runs as, by the user id.
fn user() -> String {
    // SAFETY: getuid takes no arguments, touches no memory, and cannot fail.
    unsafe { libc::getuid() }.to_string()
}

/// The launchd agent `name`, in the user's domain.
fn target(name: &str) -> String {
    format!("{}/{name}", domain())
}

/// `value` as systemd reads it back from a unit's file, in an assignment or as a program: its specifiers, which begin
/// with %, written as text, and the whole quoted, as T3 Code quotes it, where a space would part it or a quote or a
/// backslash be read as one.
fn systemd_quoted(value: &str) -> String {
    let value = value.replace('%', "%%");
    if value.contains(|character: char| character.is_whitespace() || matches!(character, '"' | '\'' | '\\')) {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        value
    }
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
