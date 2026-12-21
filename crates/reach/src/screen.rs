//! A desktop of the check's own for the desktop app to show on, in a runtime directory of its own, so that the app can
//! reach nothing of the desktop the check runs in: a Wayland compositor whose only screen is a virtual one, and a session
//! bus and a system bus that run no services, on which every message the app sends is heard. Keys are typed with `wtype`,
//! which any compositor that takes a virtual keyboard accepts.
//!
//! The compositor is `sway` without a screen where it is installed, as on the check's runner, and otherwise Hyprland,
//! nested inside the Wayland session the check runs in, with the window it would show there taken away once it has made
//! a virtual screen. Each program here is ended by the process the check started, when the screen is dropped.

use crate::conversation::first_on;
use lithium_protocol::temporary_path_for_sockets;
use lithium_reach::{Bus, BusMessage};
use std::ffi::OsString;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const STARTING: Duration = Duration::from_secs(20);

/// The name the nested compositor finds the session it runs in by.
const OUTER: &str = "outer";

/// The room Hyprland's sockets take in the runtime directory: `/hypr/`, its instance's name of a 40-digit commit, a
/// time and a number, each of at most 10 digits, and `/.socket2.sock`.
const HYPRLAND_SOCKETS: usize = 6 + 40 + 1 + 10 + 1 + 10 + 14;

pub struct Screen {
    /// Ended in reverse.
    programs: Vec<Child>,
    runtime: PathBuf,
    display: OsString,
    keyboard: PathBuf,
    scratch: PathBuf,
}

/// Why there is no screen: nothing here can make one, or what can failed.
pub enum NoScreen {
    Missing(String),
    Failed(String),
}

impl Screen {
    pub fn start(scratch: &Path) -> Result<Self, NoScreen> {
        let here = std::env::current_dir().map_err(|error| NoScreen::Failed(error.to_string()))?;
        let path = std::env::var_os("PATH").unwrap_or_default();
        let find = |name: &str| first_on(&path, name, &here);
        let needed = |name: &str, for_what: &str| {
            find(name).ok_or_else(|| NoScreen::Missing(format!("no `{name}` is on PATH {for_what}")))
        };
        let keyboard = needed("wtype", "to type into the app with")?;
        let (bus, monitor) = (needed("dbus-daemon", "to run the buses")?, needed("dbus-monitor", "to hear them")?);
        let compositor = match (find("sway"), find("Hyprland"), outer_session()) {
            (Some(sway), ..) => Compositor::Sway(sway),
            (None, Some(hyprland), Some(outer)) => {
                let control = needed("hyprctl", "to give the nested Hyprland a virtual screen")?;
                Compositor::Hyprland { program: hyprland, control, outer }
            }
            (None, Some(_), None) => {
                return Err(NoScreen::Missing(
                    "no `sway` is on PATH, and Hyprland runs only nested in a Wayland session, which this is not"
                        .to_owned(),
                ));
            }
            (None, None, _) => return Err(NoScreen::Missing("neither `sway` nor `Hyprland` is on PATH".to_owned())),
        };
        // Short, as Hyprland names its own sockets in it at length.
        let runtime = temporary_path_for_sockets(&format!("lithium-{}", std::process::id()), HYPRLAND_SOCKETS)
            .and_then(|runtime| std::fs::DirBuilder::new().mode(0o700).create(&runtime).map(|()| runtime))
            .map_err(|error| NoScreen::Failed(format!("cannot make its runtime directory: {error}")))?;
        let mut screen =
            Self { programs: Vec::new(), runtime, display: OsString::new(), keyboard, scratch: scratch.to_owned() };
        for kind in [Bus::Session, Bus::System] {
            screen.start_bus(kind, &bus, &monitor).map_err(NoScreen::Failed)?;
        }
        screen.start_compositor(compositor).map_err(NoScreen::Failed)?;
        Ok(screen)
    }

    /// The directory and the names an app finds its desktop by.
    pub fn environment(&self) -> [(&'static str, OsString); 4] {
        let address = |kind| OsString::from(format!("unix:path={}", self.bus(kind).display()));
        [
            ("XDG_RUNTIME_DIR", self.runtime.clone().into_os_string()),
            ("WAYLAND_DISPLAY", self.display.clone()),
            ("DBUS_SESSION_BUS_ADDRESS", address(Bus::Session)),
            ("DBUS_SYSTEM_BUS_ADDRESS", address(Bus::System)),
        ]
    }

    pub fn display(&self) -> PathBuf {
        self.runtime.join(&self.display)
    }

    /// Each where a session has its own.
    pub fn bus(&self, kind: Bus) -> PathBuf {
        self.runtime.join(match kind {
            Bus::Session => "bus",
            Bus::System => "system-bus",
        })
    }

    /// `keys` as `wtype` takes them.
    pub fn type_keys(&self, keys: &[&str]) -> Result<(), String> {
        let mut typing = Command::new(&self.keyboard);
        typing.env_clear().envs(self.environment()).args(keys).stdin(Stdio::null()).stdout(Stdio::null());
        let typed = typing.output().map_err(|error| format!("cannot run wtype: {error}"))?;
        match typed.status.success() {
            true => Ok(()),
            false => {
                Err(format!("wtype {keys:?} ended with {}: {}", typed.status, String::from_utf8_lossy(&typed.stderr)))
            }
        }
    }

    /// Every message sent on either bus but what the bus itself says, as `dbus-monitor` tells them, each once.
    pub fn heard(&self) -> Result<Vec<BusMessage>, String> {
        let mut messages = Vec::new();
        for kind in [Bus::Session, Bus::System] {
            let unread = |error: std::io::Error| format!("cannot read what the {kind} bus heard: {error}");
            let heard = File::open(self.heard_on(kind)).map_err(unread)?;
            for line in BufReader::new(heard).lines() {
                if let Some(message) = told(kind, &line.map_err(unread)?)
                    && !messages.contains(&message)
                {
                    messages.push(message);
                }
            }
        }
        Ok(messages)
    }

    fn heard_on(&self, kind: Bus) -> PathBuf {
        self.scratch.join(format!("{kind}-bus.heard"))
    }

    fn start_bus(&mut self, kind: Bus, bus: &Path, monitor: &Path) -> Result<(), String> {
        let settings = self.scratch.join(format!("{kind}-bus.conf"));
        let what = format!("the {kind} bus");
        // No service directory, so that a message to a service starts nothing; and every message may be heard.
        let written = format!(
            "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
             \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n\
             <busconfig>\n  <type>{kind}</type>\n  <listen>unix:path={}</listen>\n  <auth>EXTERNAL</auth>\n  \
             <policy context=\"default\">\n    <allow send_destination=\"*\" eavesdrop=\"true\"/>\n    \
             <allow eavesdrop=\"true\"/>\n    <allow own=\"*\"/>\n  </policy>\n</busconfig>\n",
            self.bus(kind).display()
        );
        std::fs::write(&settings, written).map_err(|error| format!("cannot write the settings of {what}: {error}"))?;
        let mut daemon = Command::new(bus);
        daemon.env_clear().arg("--nofork").arg("--nopidfile").arg(format!("--config-file={}", settings.display()));
        self.spawn(&what, daemon, &self.scratch.join(format!("{kind}-bus.log")))?;
        let socket = self.bus(kind);
        wait_for(&mut self.programs, &what, || is_socket(&socket))?;
        let mut listening = Command::new(monitor);
        listening.env_clear().arg("--address").arg(format!("unix:path={}", socket.display())).arg("--monitor");
        let heard = self.heard_on(kind);
        let kept = File::create(&heard).map_err(|error| format!("cannot keep what {what} hears: {error}"))?;
        listening.stdin(Stdio::null()).stdout(kept).stderr(Stdio::null());
        let listening = ended_with_the_check(&mut listening).spawn();
        self.programs.push(listening.map_err(|error| format!("cannot listen to {what}: {error}"))?);
        // The monitor says it is listening before it hears anything else.
        wait_for(&mut self.programs, "dbus-monitor", || std::fs::metadata(&heard).is_ok_and(|heard| heard.len() > 0))
    }

    fn start_compositor(&mut self, compositor: Compositor) -> Result<(), String> {
        // Hyprland reads a configuration named so as Lua, its form from 0.57 on.
        let settings = self.scratch.join(match compositor {
            Compositor::Sway(_) => "sway.conf",
            Compositor::Hyprland { .. } => "hyprland.lua",
        });
        std::fs::write(&settings, "").map_err(|error| format!("cannot write the compositor's settings: {error}"))?;
        let mut command = Command::new(compositor.program());
        // What the compositor starts would otherwise find the app's bus where a session's is, and speak on it.
        command.env_clear().env("XDG_RUNTIME_DIR", &self.runtime).env("DBUS_SESSION_BUS_ADDRESS", "disabled:");
        command.arg("--config").arg(&settings);
        command.envs(std::env::var_os("HOME").map(|home| ("HOME", home)));
        command.envs(std::env::var_os("PATH").map(|path| ("PATH", path)));
        match &compositor {
            Compositor::Sway(_) => {
                command
                    .env("WLR_BACKENDS", "headless")
                    .env("WLR_RENDERER", "pixman")
                    .env("WLR_LIBINPUT_NO_DEVICES", "1");
            }
            Compositor::Hyprland { outer, .. } => {
                std::os::unix::fs::symlink(outer, self.runtime.join(OUTER))
                    .map_err(|error| format!("cannot show Hyprland the session it runs in: {error}"))?;
                command.env("WAYLAND_DISPLAY", OUTER);
                for quiet in ["HYPRLAND_NO_SD_NOTIFY", "HYPRLAND_NO_SD_VARS", "HYPRLAND_NO_CRASHREPORTER"] {
                    command.env(quiet, "1");
                }
            }
        }
        self.spawn("the compositor", command, &self.scratch.join("compositor.log"))?;
        let runtime = self.runtime.clone();
        wait_for(&mut self.programs, "the compositor's socket", || display_in(&runtime).is_some())?;
        self.display = display_in(&runtime).expect("the compositor's socket was found");
        if let Compositor::Hyprland { control, .. } = &compositor {
            self.virtual_screen_only(control)?;
        }
        Ok(())
    }

    /// A virtual screen, and the window shown in the session it runs in taken away.
    fn virtual_screen_only(&mut self, control: &Path) -> Result<(), String> {
        let instances = self.runtime.join("hypr");
        wait_for(&mut self.programs, "Hyprland's control socket", || {
            std::fs::read_dir(&instances).is_ok_and(|mut listed| {
                listed.next().and_then(Result::ok).is_some_and(|entry| is_socket(&entry.path().join(".socket.sock")))
            })
        })?;
        let instance = std::fs::read_dir(&instances)
            .ok()
            .and_then(|mut listed| listed.next()?.ok())
            .map(|entry| entry.file_name())
            .ok_or("Hyprland made no instance")?;
        let ask = |args: &[&str]| {
            let mut asking = Command::new(control);
            asking.env_clear().env("XDG_RUNTIME_DIR", &self.runtime).env("HYPRLAND_INSTANCE_SIGNATURE", &instance);
            let said = asking.args(args).stdin(Stdio::null()).output();
            let said = said.map_err(|error| format!("cannot run hyprctl: {error}"))?;
            let text = String::from_utf8_lossy(&said.stdout).trim().to_owned();
            match said.status.success() && text == "ok" {
                true => Ok(()),
                false => Err(format!("hyprctl {} said {text:?}", args.join(" "))),
            }
        };
        ask(&["output", "create", "headless", "check"])?;
        ask(&["output", "remove", "WAYLAND-1"])
    }

    fn spawn(&mut self, what: &str, mut command: Command, log: &Path) -> Result<(), String> {
        let log = File::create(log).map_err(|error| format!("cannot keep the log of {what}: {error}"))?;
        let output = log.try_clone().map_err(|error| format!("cannot keep the log of {what}: {error}"))?;
        command.stdin(Stdio::null()).stdout(output).stderr(log);
        let child = ended_with_the_check(&mut command).spawn();
        self.programs.push(child.map_err(|error| format!("cannot start {what}: {error}"))?);
        Ok(())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        for program in self.programs.iter_mut().rev() {
            let _ = program.kill();
            let _ = program.wait();
        }
        let _ = std::fs::remove_dir_all(&self.runtime);
    }
}

/// Ended by the kernel should the check end without dropping the screen, as when it is interrupted, as the programs it
/// observes are; the screen is made on the check's main thread, whose end is the check's.
fn ended_with_the_check(command: &mut Command) -> &mut Command {
    // SAFETY: the closure runs in the forked child and makes one system call.
    unsafe {
        command.pre_exec(|| match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        })
    }
}

/// Fails as soon as any of `programs` has ended.
fn wait_for(programs: &mut [Child], what: &str, ready: impl Fn() -> bool) -> Result<(), String> {
    let deadline = Instant::now() + STARTING;
    while !ready() {
        if let Some(ended) = programs.iter_mut().find_map(|program| program.try_wait().ok().flatten()) {
            return Err(format!("waiting for {what}, a program of the screen ended with {ended}"));
        }
        if Instant::now() > deadline {
            return Err(format!("{what} was not ready within {STARTING:?}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// The compositor's socket, the only one it makes in the runtime directory.
fn display_in(runtime: &Path) -> Option<OsString> {
    let listed = std::fs::read_dir(runtime).ok()?;
    listed.filter_map(Result::ok).map(|entry| entry.file_name()).find(|name| {
        name.to_str().is_some_and(|name| name.starts_with("wayland-") && !name.ends_with(".lock"))
            && is_socket(&runtime.join(name))
    })
}

enum Compositor {
    Sway(PathBuf),
    Hyprland { program: PathBuf, control: PathBuf, outer: PathBuf },
}

impl Compositor {
    fn program(&self) -> &Path {
        match self {
            Self::Sway(program) | Self::Hyprland { program, .. } => program,
        }
    }
}

/// The socket of the Wayland session the check runs in, if it runs in one.
fn outer_session() -> Option<PathBuf> {
    let display = PathBuf::from(std::env::var_os("WAYLAND_DISPLAY")?);
    let socket = match display.is_absolute() {
        true => display,
        false => PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(display),
    };
    is_socket(&socket).then_some(socket)
}

fn is_socket(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|file| file.file_type().is_socket())
}

/// `None` for a line that begins no message a client sent: a reply, an error, what the bus itself says, or the rest of
/// a message begun on a line before.
fn told(bus: Bus, line: &str) -> Option<BusMessage> {
    let kind = ["method call", "signal"].into_iter().find(|kind| line.starts_with(kind))?;
    let field = |name: &str| {
        line.split([' ', ';'])
            .find_map(|part| part.strip_prefix(name)?.strip_prefix('='))
            .filter(|value| *value != "(null")
            .map(str::to_owned)
    };
    if field("sender").as_deref() == Some("org.freedesktop.DBus") {
        return None;
    }
    Some(BusMessage {
        bus,
        kind: kind.to_owned(),
        destination: field("destination"),
        path: field("path"),
        interface: field("interface"),
        member: field("member"),
    })
}
