//! Every manager is written here for every system, and the one this system has is chosen as it runs, so that a build
//! on any checks them all.

use super::LOGIN;
use lithium_protocol::canonical;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug)]
pub(super) enum Manager {
    Systemd,
    Launchd,
    TaskScheduler,
}

const LAUNCHD_ENVIRONMENT: &str = "<key>EnvironmentVariables</key>";

const WRITTEN_BY: &str = "Written by Lithium's `service install`, with each of LITHIUM_LISTEN, LITHIUM_HOME, LITHIUM_SERVICE and \
                          LITHIUM_SOCKET that was set where it ran, and LITHIUM_LISTEN=tailscale-after-kind where that was not \
                          set and Tailscale is installed, or with --keep-settings those of the service it replaced: to \
                          change them, run it again with every one the service should have. The daemon takes PATH from \
                          your login shell.";

impl Manager {
    pub(super) fn of_this_system() -> Self {
        match () {
            () if cfg!(windows) => Self::TaskScheduler,
            () if cfg!(target_os = "macos") => Self::Launchd,
            () => Self::Systemd,
        }
    }

    /// The name a service starts `reached` by. macOS reads a program's signature by the name its agent's file gives,
    /// and by a link from outside an app finds no team. It then lists the agent in Login Items under whoever holds the
    /// signing certificate, whatever app the file names, and announces it again after every upgrade. So an app's
    /// program is named inside its app: by `reached` with the program's own links followed and every folder's kept,
    /// since the link an upgrade moves is a folder's.
    pub(super) fn named(self, reached: PathBuf) -> PathBuf {
        if !matches!(self, Self::Launchd) {
            return reached;
        }
        let followed = std::iter::successors(Some(reached.clone()), |named| {
            let link = std::fs::read_link(named).ok()?;
            Some(without_steps_back(&named.parent()?.join(link)))
        });
        // Each step back was taken from the name, which is the folder a link lies in only where no link led there, so
        // what was followed counts only if it still leads to the program. macOS follows no more links than these.
        let leads = |named: &PathBuf| canonical(named).ok() == canonical(&reached).ok();
        match followed.take(32).last() {
            Some(named) if app_identifier(&named).is_some() && leads(&named) => named,
            _ => reached,
        }
    }

    pub(super) fn log(self, home: &Path, name: &str) -> String {
        match self {
            Self::Systemd => format!("journalctl --user -u {name}.service"),
            Self::Launchd | Self::TaskScheduler => self.log_file(home, name).display().to_string(),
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
                let (program, environment) = (systemd_quoted(&program), self.environment(settings));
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
                let (log, home) = (utf8(&self.log_file(home, name))?, utf8(home)?);
                // With its program named inside an app of the same team, this has Login Items list the agent as the
                // app, which macOS finds by itself.
                let app = app_identifier(Path::new(&program)).map_or_else(String::new, |app| {
                    format!("  <key>AssociatedBundleIdentifiers</key>\n  <string>{}</string>\n", escaped(&app))
                });
                let (name, program, home, log) = (escaped(name), escaped(&program), escaped(&home), escaped(&log));
                let environment = self.environment(settings);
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
                     {app}\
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
            Self::TaskScheduler => {
                let launcher = escaped(&Path::new(&program).with_file_name("lithiumdw.exe").display().to_string());
                let given = settings.iter().map(|(variable, value)| format!("{variable}={value}"));
                let words: Vec<String> =
                    [program, utf8(&self.log_file(home, name))?].into_iter().chain(given).collect();
                if let Some(held) = words.iter().find(|word| word.contains('"')) {
                    return Err(format!("a task cannot pass on {held:?}, which holds a quote"));
                }
                // Backslashes are doubled only where a quote follows them.
                let words: Vec<String> = words
                    .iter()
                    .map(|word| format!("\"{word}{}\"", &word[word.trim_end_matches('\\').len()..]))
                    .collect();
                let (arguments, user, home) = (escaped(&words.join(" ")), escaped(&user()), escaped(&utf8(home)?));
                Ok(format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n\
                     <!-- {WRITTEN_BY} -->\n\
                     <Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n\
                     \x20 <Triggers>\n\
                     \x20   <LogonTrigger>\n\
                     \x20     <UserId>{user}</UserId>\n\
                     \x20   </LogonTrigger>\n\
                     \x20 </Triggers>\n\
                     \x20 <Principals>\n\
                     \x20   <Principal id=\"Author\">\n\
                     \x20     <UserId>{user}</UserId>\n\
                     \x20     <LogonType>InteractiveToken</LogonType>\n\
                     \x20     <RunLevel>LeastPrivilege</RunLevel>\n\
                     \x20   </Principal>\n\
                     \x20 </Principals>\n\
                     \x20 <Settings>\n\
                     \x20   <MultipleInstancesPolicy>StopExisting</MultipleInstancesPolicy>\n\
                     \x20   <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\n\
                     \x20   <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\n\
                     \x20   <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\n\
                     \x20   <RestartOnFailure>\n\
                     \x20     <Interval>PT1M</Interval>\n\
                     \x20     <Count>999</Count>\n\
                     \x20   </RestartOnFailure>\n\
                     \x20 </Settings>\n\
                     \x20 <Actions Context=\"Author\">\n\
                     \x20   <Exec>\n\
                     \x20     <Command>\"{launcher}\"</Command>\n\
                     \x20     <Arguments>{arguments}</Arguments>\n\
                     \x20     <WorkingDirectory>{home}</WorkingDirectory>\n\
                     \x20   </Exec>\n\
                     \x20 </Actions>\n\
                     </Task>\n"
                ))
            }
        }
    }

    /// The lines of a service's file that give its daemon its settings. A task is given them as arguments instead.
    fn environment(self, settings: &[(&str, String)]) -> String {
        match self {
            Self::Systemd => settings
                .iter()
                .map(|(variable, value)| format!("Environment={variable}={}\n", systemd_quoted(value)))
                .collect(),
            Self::Launchd if !settings.is_empty() => {
                let variables: String = settings
                    .iter()
                    .map(|(variable, value)| {
                        format!("    <key>{variable}</key>\n    <string>{}</string>\n", escaped(value))
                    })
                    .collect();
                format!("  {LAUNCHD_ENVIRONMENT}\n  <dict>\n{variables}  </dict>\n")
            }
            Self::Launchd | Self::TaskScheduler => String::new(),
        }
    }

    /// The settings a service's file gives its daemon, in its order, read back as [`Self::written`] writes them.
    /// `Err` says why they are not known for certain: what was read, written again, must be the very lines the file
    /// has, so that a file in another form, as one edited by hand may be, is never taken to hold less than it does.
    pub(super) fn settings(self, file: &[u8]) -> Result<Vec<(&str, String)>, String> {
        let text = || std::str::from_utf8(file).map_err(|_| "that file is not UTF-8".to_owned());
        let (had, settings): (Vec<&str>, Vec<(&str, String)>) = match self {
            Self::Systemd => {
                // Every line that bears on the daemon's environment, whichever of systemd's settings it is.
                let bears = |line: &&str| {
                    !line.trim_start().starts_with(['#', ';'])
                        && line.split_once('=').is_some_and(|(setting, _)| setting.contains("Environment"))
                };
                let had: Vec<&str> = text()?.lines().filter(bears).collect();
                let settings = had.iter().filter_map(|line| {
                    let (variable, value) = line.strip_prefix("Environment=")?.split_once('=')?;
                    Some((variable, systemd_unquoted(value)))
                });
                let settings = settings.collect();
                (had, settings)
            }
            Self::Launchd => {
                let text = text()?;
                // From the line of the key to the line that closes what it holds, and nothing where no setting was
                // written.
                let had = text.find(LAUNCHD_ENVIRONMENT).map_or("", |key| {
                    let held = &text[text[..key].rfind('\n').map_or(0, |line| line + 1)..];
                    held.find("</dict>\n").map_or(held, |end| &held[..end + "</dict>\n".len()])
                });
                let mut variables = had.split("<key>").skip(2);
                let settings = std::iter::from_fn(|| {
                    let (variable, value) = variables.next()?.split_once("</key>")?;
                    let value = value.split_once("<string>")?.1.split_once("</string>")?.0;
                    Some((variable, unescaped(value)))
                });
                (had.lines().collect(), settings.collect())
            }
            Self::TaskScheduler => return Err("a task's settings cannot be read back on Windows yet".to_owned()),
        };
        let written = self.environment(&settings);
        let mut written = written.lines();
        match had.iter().find(|line| Some(**line) != written.next()) {
            Some(line) => Err(format!("{line:?} is not as Lithium's service install writes a setting")),
            None => Ok(settings),
        }
    }

    /// The Task Scheduler takes a task's file only in UTF-16.
    pub(super) fn encoded(self, written: &str) -> Vec<u8> {
        match self {
            Self::TaskScheduler => {
                "\u{feff}".encode_utf16().chain(written.encode_utf16()).flat_map(u16::to_le_bytes).collect()
            }
            Self::Systemd | Self::Launchd => written.into(),
        }
    }

    pub(super) fn enabled(self, name: &str) -> Result<bool, String> {
        let output = self.query(name).output().map_err(|e| format!("Cannot check startup at login: {e}"))?;
        self.startup_state(name, output)
    }

    pub(super) fn query(self, name: &str) -> Command {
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
            Self::TaskScheduler => {
                let mut command = Command::new("schtasks");
                command.args(["/Query", "/TN", name, "/XML"]);
                command
            }
        };
        command.stdin(Stdio::null());
        command
    }

    pub(super) fn startup_state(self, name: &str, output: std::process::Output) -> Result<bool, String> {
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
            // Read as the task, whose words are not translated, as its state is.
            Self::TaskScheduler if output.status.success() => {
                return Ok(!text.replace('\0', "").contains("<Enabled>false</Enabled>"));
            }
            Self::TaskScheduler => {}
        }
        Err("Cannot read startup at login from the service manager".into())
    }

    pub(super) fn set_enabled(self, name: &str, on: bool) -> Result<(), String> {
        let action = if on { "enable" } else { "disable" };
        let what = "change startup at login";
        match self {
            Self::Systemd => systemctl(what, &["--quiet", action, &unit(name)]),
            Self::Launchd => ran(what, Command::new("launchctl").args([action, &target(name)])),
            // Only the logon trigger, so the task still runs when asked to, as it is to restart the daemon. The task itself
            // is enabled again, as an older Lithium disabled it.
            Self::TaskScheduler => {
                let script = format!(
                    "$ErrorActionPreference = 'Stop'; $task = Get-ScheduledTask -TaskName '{}'; \
                     $task.Settings.Enabled = $true; $task.Triggers[0].Enabled = ${on}; Set-ScheduledTask -InputObject $task | Out-Null",
                    name.replace('\'', "''")
                );
                ran(what, Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]))
            }
        }
    }

    /// Has the manager know a service's file as it is now written, where the service is left off at login and nothing
    /// is started or stopped.
    pub(super) fn read_again(self) -> Result<(), String> {
        match self {
            Self::Systemd => systemctl("read the units again", &["daemon-reload"]),
            // launchd reads an agent's file only as it takes the agent, and the Task Scheduler a task's only as it is
            // handed it, which starting the service does. An agent launchd still holds from this login runs on as it
            // was read, until it is let go.
            Self::Launchd | Self::TaskScheduler => Ok(()),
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
                #[cfg(unix)]
                unsafe {
                    command
                        .pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
                }
                ran("start the service", &mut command)
            }
            Self::TaskScheduler => {
                let file = file.to_str().ok_or("the task's path is not UTF-8")?;
                ran(
                    "hand the task to the Task Scheduler",
                    Command::new("schtasks").args(["/Create", "/TN", name, "/XML", file, "/F"]),
                )?;
                self.restart(name, file.as_ref())
            }
        }
    }

    pub(super) fn restart(self, name: &str, file: &Path) -> Result<(), String> {
        self.run(name, file, true)
    }

    pub(super) fn run(self, name: &str, file: &Path, restart: bool) -> Result<(), String> {
        match self {
            Self::Systemd if !restart => systemctl("start the service", &["start", &unit(name)]),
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
                    // writes the file, has launchd take the agent again, but for one taken over while it is off at
                    // login.
                    let mut kick = Command::new("launchctl");
                    kick.arg("kickstart");
                    if restart {
                        kick.arg("-k");
                    }
                    ran("start the service", kick.arg(target(name)))
                } else {
                    let file = file.to_str().ok_or("the agent's path is not UTF-8")?;
                    ran("start the service", Command::new("launchctl").args(["bootstrap", &domain(), file]))
                }
            }
            // One request, which stops the task's daemon and starts it again, as the task says to.
            Self::TaskScheduler => ran("start the service", Command::new("schtasks").args(["/Run", "/TN", name])),
        }
    }

    /// The program a service's file starts, read back as [`Self::written`] writes it.
    pub(super) fn program(self, written: &str) -> Option<PathBuf> {
        let program = match self {
            Self::Systemd => {
                let started = written.lines().find_map(|line| line.strip_prefix("ExecStart="))?;
                let program = match started.strip_prefix('"') {
                    Some(quoted) => quoted.split_once('"')?.0,
                    None => started.split_whitespace().next()?,
                };
                program.replace("%%", "%")
            }
            Self::Launchd => {
                let arguments = written.split_once("<key>ProgramArguments</key>")?.1;
                let program = arguments.split_once("<string>")?.1.split_once("</string>")?.0;
                unescaped(program)
            }
            // Nothing asks on Windows yet.
            Self::TaskScheduler => return None,
        };
        Some(program.into())
    }

    /// The one request that stops the service's daemon and leaves its file.
    pub(super) fn stopping(self, name: &str) -> Command {
        let (program, args) = match self {
            Self::Systemd => ("systemctl", vec!["--user".to_owned(), "stop".to_owned(), unit(name)]),
            Self::Launchd => ("launchctl", vec!["bootout".to_owned(), target(name)]),
            Self::TaskScheduler => ("schtasks", vec!["/End".to_owned(), "/TN".to_owned(), name.to_owned()]),
        };
        let mut command = Command::new(program);
        command.args(args);
        command
    }

    /// Stops the service's daemon where one runs.
    pub(super) fn stop(self, name: &str) -> Result<(), String> {
        let stopped = quietly(&mut self.stopping(name)).map_err(|error| format!("could not stop the service: {error}"));
        match (self, stopped?) {
            // systemctl ends with 5 for a unit it does not hold, as one that is not running is once its file has gone.
            (Self::Systemd, stopped) if !stopped.success() && stopped.code() != Some(5) => {
                Err(format!("could not stop the service: `systemctl --user stop {}` ended with {stopped}", unit(name)))
            }
            // An agent launchd has not taken, or a task that is not running, has nothing to stop.
            _ => Ok(()),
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
                self.stop(name)
            }
            Self::Launchd => {
                removed()?;
                self.stop(name)
            }
            // Deleting a task leaves its daemon running, and ending it first may end this command. So the task is run
            // without its file, which has it end the daemon and delete itself.
            Self::TaskScheduler => {
                removed()?;
                self.restart(name, file)
            }
        }
    }

    /// launchd keeps no journal, and this is where macOS keeps a user's logs, as Console shows them. The Task Scheduler
    /// keeps none either, so the daemon's goes beside its task.
    pub(super) fn log_file(self, home: &Path, name: &str) -> PathBuf {
        match self {
            Self::TaskScheduler => home.join(r"AppData\Local\Lithium").join(format!("{name}.log")),
            Self::Systemd | Self::Launchd => home.join("Library").join("Logs").join(format!("{name}.log")),
        }
    }
}

/// The identifier of the app `program` is named inside, as `<app>/Contents/MacOS/<program>`, which the app's own
/// description gives.
fn app_identifier(program: &Path) -> Option<String> {
    let contents = program.parent().filter(|folder| folder.ends_with("Contents/MacOS"))?.parent()?;
    let described = std::fs::read_to_string(contents.join("Info.plist")).ok()?;
    let identifier = described.split_once("<key>CFBundleIdentifier</key>")?.1;
    Some(unescaped(identifier.split_once("<string>")?.1.split_once("</string>")?.0))
}

/// The path with each `..` taken with the name before it, and no link read.
fn without_steps_back(path: &Path) -> PathBuf {
    let mut named = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                named.pop();
            }
            Component::CurDir => {}
            part => named.push(part),
        }
    }
    named
}

fn unit(name: &str) -> String {
    format!("{name}.service")
}

/// The session the user logged in to.
fn domain() -> String {
    format!("gui/{}", user())
}

/// The user's id, or on Windows the user's SID.
fn user() -> String {
    lithium_local::LocalUser::current().0.to_string()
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

/// What [`systemd_quoted`] wrote, read back.
fn systemd_unquoted(written: &str) -> String {
    let Some(quoted) = written.strip_prefix('"').and_then(|quoted| quoted.strip_suffix('"')) else {
        return written.replace("%%", "%");
    };
    let mut value = String::new();
    let mut characters = quoted.chars();
    while let Some(character) = characters.next() {
        value.push(if character == '\\' { characters.next().unwrap_or(character) } else { character });
    }
    value.replace("%%", "%")
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn unescaped(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_a_service_starts_is_read_back_from_its_file() {
        let program = Path::new("/home/some one/100%/R&D <new>/bin/lithiumd");
        let settings = [("LITHIUM_HOME", "/home/some one/.lithium".to_owned())];
        for manager in [Manager::Systemd, Manager::Launchd] {
            let written = manager.written(Path::new("/home/some one"), "lithiumd", program, &settings).unwrap();
            assert_eq!(manager.program(&written).as_deref(), Some(program), "{manager:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_names_an_apps_program_inside_the_app_and_names_the_app() {
        use std::os::unix::fs::symlink;
        let folder = lithium_testing::TestFolder::new("lithiumd-service-test", 32);
        let (root, version) = (folder.path(), folder.path().join("versions/one"));
        let contents = version.join("lib/Lithium.app/Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        std::fs::create_dir_all(version.join("bin")).unwrap();
        let described = "<dict>\n    <key>CFBundleIdentifier</key>\n    <string>null.lithium</string>\n</dict>\n";
        std::fs::write(contents.join("Info.plist"), described).unwrap();
        std::fs::write(contents.join("MacOS/lithiumd"), "").unwrap();
        std::fs::write(version.join("bin/bare"), "").unwrap();
        symlink("../lib/Lithium.app/Contents/MacOS/lithiumd", version.join("bin/lithiumd")).unwrap();
        // As an installer links them: the version in use, and each command into it.
        symlink("one", root.join("versions/current")).unwrap();
        for command in ["lithiumd", "bare"] {
            symlink(root.join("versions/current/bin").join(command), root.join(command)).unwrap();
        }
        let key = "<key>AssociatedBundleIdentifiers</key>";

        let named = Manager::Launchd.named(root.join("lithiumd"));
        assert_eq!(named, root.join("versions/current/lib/Lithium.app/Contents/MacOS/lithiumd"));
        let written = Manager::Launchd.written(root, "lithiumd", &named, &[]).unwrap();
        assert!(written.contains(&format!("  {key}\n  <string>null.lithium</string>\n")), "{written}");
        assert_eq!(Manager::Launchd.program(&written), Some(named));

        let bare = Manager::Launchd.named(root.join("bare"));
        assert_eq!(bare, root.join("bare"));
        assert!(!Manager::Launchd.written(root, "lithiumd", &bare, &[]).unwrap().contains(key));
    }

    #[test]
    fn the_settings_of_a_service_are_read_back_from_its_file_or_refused() {
        let settings = [
            ("LITHIUM_LISTEN", "127.0.0.1:7300,[::1]:7300".to_owned()),
            ("LITHIUM_HOME", r#"/home/some one/100%/R&D <new>/"it's"\here"#.to_owned()),
        ];
        let edits = [
            (Manager::Systemd, "Environment=LITHIUM_LISTEN=", "Environment=MORE=1 LITHIUM_LISTEN="),
            (Manager::Launchd, "<key>LITHIUM_LISTEN</key>\n    <string>", "<key>LITHIUM_LISTEN</key><string>"),
        ];
        for (manager, written, edited) in edits {
            let file = |settings| {
                manager.written(Path::new("/home/some one"), "lithiumd", Path::new("/bin/lithiumd"), settings).unwrap()
            };
            for settings in [&settings[..], &[]] {
                assert_eq!(manager.settings(file(settings).as_bytes()).as_deref(), Ok(settings), "{manager:?}");
            }
            let edited = file(&settings).replace(written, edited);
            assert!(manager.settings(edited.as_bytes()).is_err(), "{manager:?} took {edited}");
        }
    }
}
