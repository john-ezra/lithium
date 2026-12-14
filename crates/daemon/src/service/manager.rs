//! Both managers are written here for every system, and the one this system has is chosen as it runs, so that a build
//! on either checks both.

use super::LOGIN;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug)]
pub(super) enum Manager {
    Systemd,
    Launchd,
}

const WRITTEN_BY: &str = "Written by `lithiumd service install`, with each of LITHIUM_LISTEN, LITHIUM_HOME, LITHIUM_SERVICE and \
                          LITHIUM_SOCKET that was set where it ran, and LITHIUM_LISTEN=tailscale-after-kind where that was not \
                          set and Tailscale is installed: to change them, run it again with every one the service \
                          should have. The daemon takes PATH from your login shell.";

impl Manager {
    pub(super) fn of_this_system() -> Self {
        if cfg!(target_os = "macos") { Self::Launchd } else { Self::Systemd }
    }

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

    pub(super) fn log(self, home: &Path, name: &str) -> String {
        match self {
            Self::Systemd => format!("journalctl --user -u {name}.service"),
            Self::Launchd => log_file(home, name).display().to_string(),
        }
    }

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

    /// systemd's user manager runs a service from boot on, and after the user's last session ends, only for a user who
    /// lingers. Turning lingering on asks for no password where the system's policy lets users do it for themselves, as
    /// it commonly does. launchd has no such thing.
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
                    _ => Err("Linux needs user lingering to keep services running after logout. Run `sudo loginctl \
                              enable-linger \"$(id -un)\"` on that machine, then retry."
                        .to_owned()),
                }
            }
            _ => Err("cannot tell whether systemd keeps the service running once you log out: run `loginctl \
                      show-user \"$(id -un)\" --property=Linger`, and check that systemd-logind runs"
                .to_owned()),
        }
    }

    pub(super) fn enabled(self, name: &str) -> Result<bool, String> {
        let mut command = match self {
            Self::Systemd => {
                let mut command = Command::new("systemctl");
                command.args(["--user", "is-enabled", &unit(name)]);
                command
            }
            Self::Launchd => {
                let mut command = Command::new("launchctl");
                command.args(["print-disabled", &domain()]);
                command
            }
        };
        let output =
            command.stdin(Stdio::null()).output().map_err(|e| format!("Cannot check startup at login: {e}"))?;
        let text = String::from_utf8_lossy(&output.stdout);
        match self {
            Self::Systemd => match text.trim() {
                "enabled" => return Ok(true),
                "disabled" | "masked" | "enabled-runtime" => return Ok(false),
                _ => {}
            },
            Self::Launchd if output.status.success() && text.contains("disabled services") => {
                // launchd only lists overrides. A plist in LaunchAgents starts by default.
                let label = format!("\"{name}\"");
                let state = text.lines().find_map(|line| {
                    let (key, value) = line.split_once("=>")?;
                    (key.trim() == label).then(|| value.trim())
                });
                match state {
                    None | Some("enabled" | "false") => return Ok(true),
                    Some("disabled" | "true") => return Ok(false),
                    _ => {}
                }
            }
            Self::Launchd => {}
        }
        Err("Cannot read startup at login from the service manager".into())
    }

    pub(super) fn set_enabled(self, name: &str, on: bool) -> Result<(), String> {
        let action = if on { "enable" } else { "disable" };
        let what = "change startup at login";
        match self {
            Self::Systemd => systemctl(what, &["--quiet", action, &unit(name)]),
            Self::Launchd => ran(what, Command::new("launchctl").args([action, &target(name)])),
        }
    }

    pub(super) fn start(self, name: &str, file: &Path) -> Result<(), String> {
        match self {
            Self::Systemd => {
                systemctl("read the units again", &["daemon-reload"])?;
                self.set_enabled(name, true)?;
                self.restart(name, file)
            }
            // launchd reads an agent's file only as it takes the agent, so the agent is let go and taken again, from a
            // session of their own: the daemon, as it stops, ends the sessions of its terminals, where this command may
            // run. An agent's command is not spared: `claude` ends every process the command started, whatever its
            // session, as it is stopped.
            Self::Launchd => {
                self.set_enabled(name, true)?;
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
                    // One request, which launchd carries out even if the command that made it is ended first. It starts
                    // the agent as launchd last read it, which is as written, since `install`, the one command that
                    // writes the file, has launchd take the agent again.
                    ran("start the service again", Command::new("launchctl").args(["kickstart", "-k", &target(name)]))
                } else {
                    let file = file.to_str().ok_or("the agent's path is not UTF-8")?;
                    ran("start the service", Command::new("launchctl").args(["bootstrap", &domain(), file]))
                }
            }
        }
    }

    /// Stopping the service is the last thing done.
    pub(super) fn remove(self, name: &str, file: &Path) -> Result<(), String> {
        let removed =
            || std::fs::remove_file(file).map_err(|error| format!("cannot remove {}: {error}", file.display()));
        match self {
            Self::Systemd => {
                // systemd reads which links to take away from the unit's file, so the unit is disabled while it is
                // there; once it has been read again without it, the running service is still known, to be stopped.
                self.set_enabled(name, false)?;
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

/// launchd keeps no journal, and this is where macOS keeps a user's logs, as Console shows them.
fn log_file(home: &Path, name: &str) -> PathBuf {
    home.join("Library").join("Logs").join(format!("{name}.log"))
}

fn unit(name: &str) -> String {
    format!("{name}.service")
}

/// The session the user logged in to.
fn domain() -> String {
    format!("gui/{}", user())
}

fn user() -> String {
    // SAFETY: getuid takes no arguments, touches no memory, and cannot fail.
    unsafe { libc::getuid() }.to_string()
}

fn target(name: &str) -> String {
    format!("{}/{name}", domain())
}

/// Doubles `%`, which begins a systemd specifier, and quotes the whole where a space would part it or a quote or a
/// backslash be read as one.
fn systemd_quoted(value: &str) -> String {
    let value = value.replace('%', "%%");
    if value.contains(|character: char| character.is_whitespace() || matches!(character, '"' | '\'' | '\\')) {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        value
    }
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn systemctl(what: &str, args: &[&str]) -> Result<(), String> {
    ran(what, Command::new("systemctl").arg("--user").args(args))
}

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

fn quietly(command: &mut Command) -> std::io::Result<std::process::ExitStatus> {
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()
}
