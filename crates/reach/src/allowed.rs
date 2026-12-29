//! The check's conversation sets up nothing to reach, its repository having no remote and its thread no pull request,
//! so nothing but the daemon's own socket, and the C library's cache of who the user is, may be connected to. Any file
//! outside the home directory may be opened; inside it, where other tools keep theirs, only Lithium's places and what the
//! interface needs to draw. Lithium puts no fence around Git, so what the daemon's `git` opens is not judged.

use crate::reach::{Address, Bus, BusMessage, NamedPath, ProgramReach, Reach};
use lithium_protocol::Home;
use std::fmt;
use std::path::{Path, PathBuf};

/// Where the C library of Debian, Ubuntu, and Fedora asks first who a user is, before it reads `/etc/passwd`, for any
/// program that looks its user up. A system that runs nscd answers host lookups here too, which the check then does
/// not see.
const NAME_SERVICE_CACHE: &str = "/run/nscd/socket";

#[derive(Clone)]
pub struct Places {
    pub home: PathBuf,
    pub lithium: Home,
    pub socket: PathBuf,
    pub folder: PathBuf,
    /// A conversation runs the daemon and interface, in that order, followed by their helpers.
    pub programs: Vec<PathBuf>,
    /// Where their builds have the loader find them, as the interface finds OpenTUI's.
    pub libraries: Vec<PathBuf>,
    /// What a process running one of them opens is not judged.
    pub git: Vec<PathBuf>,
    /// For a desktop app, the desktop the check gives it.
    pub desktop: Option<Desktop>,
}

/// A desktop of the check's own, which no other program shows on or speaks on.
#[derive(Clone)]
pub struct Desktop {
    /// The compositor's socket, `WAYLAND_DISPLAY` in `XDG_RUNTIME_DIR`.
    pub display: PathBuf,
    /// The session bus's socket and the system bus's.
    pub buses: [PathBuf; 2],
}

/// What a program that shows a window on a Linux desktop reads in the home directory, where the libraries that draw the
/// window look by default, each with everything in it; and nothing else there.
const DESKTOP_IN_HOME: &[&str] = &[
    // fontconfig, which finds the fonts the window's text is set in: the user's own fonts and font settings, and the
    // caches it keeps of them, as its own /etc/fonts/fonts.conf and conf.d/50-user.conf name them.
    ".local/share/fonts",
    ".fonts",
    ".config/fontconfig",
    ".fonts.conf",
    ".fonts.conf.d",
    ".cache/fontconfig",
    ".fontconfig",
    // The Vulkan loader, which finds the graphics driver the window is drawn with: drivers and layers the user put in.
    ".config/vulkan/icd.d",
    ".config/vulkan/implicit_layer.d",
    ".config/vulkan/explicit_layer.d",
    ".local/share/vulkan/icd.d",
    ".local/share/vulkan/implicit_layer.d",
    ".local/share/vulkan/explicit_layer.d",
    // Mesa, the graphics driver: the user's settings for it, and the shaders it compiled to draw the window, which it
    // keeps so that the next window opens sooner.
    ".drirc",
    ".cache/mesa_shader_cache",
    ".cache/mesa_shader_cache_db",
    ".cache/radv_builtin_shaders",
    // xkbcommon, which turns keys into text: the user's compose sequences, for characters typed with a compose key.
    ".XCompose",
    ".config/XCompose",
];

pub struct ReachPolicy {
    places: Places,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Breach {
    pub by: Option<PathBuf>,
    pub reach: Reach,
    pub why: String,
}

impl fmt::Display for Breach {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.reach, self.why)
    }
}

impl ReachPolicy {
    pub fn new(places: Places) -> Self {
        Self { places }
    }

    pub fn judge(&self, by: Option<&Path>, reach: &Reach) -> Option<String> {
        let places = &self.places;
        match reach {
            Reach::Open { .. } if by.is_some_and(|by| under_any(by, &places.git)) => None,
            // In System the terminal uses Omarchy's published mode. The desktop gets it from the portal.
            Reach::Open { path }
                if places.desktop.is_none()
                    && matches!(places.programs.as_slice(), [_, interface, ..] if by == Some(interface.as_path()))
                    && path.written == path.leads_to
                    && path.written == places.home.join(".local/state/omarchy/current/theme/colors.toml") =>
            {
                None
            }
            Reach::Open { path } => {
                [&path.written, &path.leads_to].into_iter().find(|path| self.fenced(path)).map(|path| {
                    format!(
                        "{} is in the home directory, where other tools keep their files, and in no place of Lithium's",
                        path.display()
                    )
                })
            }
            Reach::Socket { family: libc::AF_UNIX | libc::AF_INET | libc::AF_INET6 } => None,
            Reach::Socket { .. } => Some("only sockets of the Unix and Internet families are allowed".to_owned()),
            Reach::Address { address: Address::Unix(path), .. }
                if path.written == places.socket && path.leads_to == places.socket =>
            {
                None
            }
            Reach::Address { address: Address::Unix(path), .. } if path.leads_to == Path::new(NAME_SERVICE_CACHE) => {
                None
            }
            Reach::Address { address: Address::Unix(path), .. }
                if places.desktop.as_ref().is_some_and(|desktop| desktop.reaches(path)) =>
            {
                None
            }
            Reach::Address { .. } if places.desktop.is_some() => Some(
                "the only addresses allowed are the daemon's own socket, the C library's cache, and the check's \
                 compositor and buses"
                    .to_owned(),
            ),
            Reach::Address { .. } => {
                Some("the only addresses allowed are the daemon's own socket and the C library's cache".to_owned())
            }
            Reach::Said { message } => said(message),
            Reach::Exec { .. } | Reach::Denied { .. } => None,
            Reach::Refused { why, .. } => Some((*why).to_owned()),
            Reach::Unseen { .. } => Some("what it reached cannot be seen, so it cannot be allowed".to_owned()),
        }
    }

    pub fn breaches(&self, reaches: &[ProgramReach]) -> Vec<Breach> {
        let mut breaches: Vec<Breach> = Vec::new();
        for ProgramReach { by, reach } in reaches {
            if !breaches.iter().any(|breach| breach.by == *by && breach.reach == *reach)
                && let Some(why) = self.judge(by.as_deref(), reach)
            {
                breaches.push(Breach { by: by.clone(), reach: reach.clone(), why });
            }
        }
        breaches
    }

    fn fenced(&self, path: &Path) -> bool {
        let places = &self.places;
        let own = [&places.folder].into_iter().chain(&places.programs).chain(&places.libraries);
        let desktop = places.desktop.iter().flat_map(|_| DESKTOP_IN_HOME).map(|place| places.home.join(place));
        path.starts_with(&places.home)
            && !path.starts_with(places.lithium.path())
            && !under_any(path, own)
            && !under_any(path, &desktop.collect::<Vec<_>>())
            && !places.socket.parent().is_some_and(|directory| path.starts_with(directory))
    }
}

impl Desktop {
    /// The compositor, which shows the app's window and gives it the keyboard and the pointer, and the two buses, where
    /// what may be said on them is judged message by message; each where it really is.
    fn reaches(&self, path: &NamedPath) -> bool {
        let sockets = std::iter::once(&self.display).chain(&self.buses);
        sockets.into_iter().any(|socket| path.written == *socket && path.leads_to == *socket)
    }
}

/// What a desktop app may ask on the buses, which is only how the desktop and the machine stand: of either bus, the bus
/// itself, which names the app and passes it the signals it listens for; on the session bus, the desktop portal's
/// settings, which say whether the desktop is light or dark, and the accessibility bus's, which say whether a screen
/// reader is listening; on the system bus, the power profile, by which the app draws less to save power.
fn said(message: &BusMessage) -> Option<String> {
    const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
    let BusMessage { bus, kind, destination, path, interface, member } = message;
    let reads = |at: &str, of: &str, members: &[&str]| {
        path.as_deref() == Some(at)
            && (interface.as_deref() == Some(of) || interface.as_deref() == Some(PROPERTIES))
            && member.as_deref().is_some_and(|member| members.contains(&member) || ["Get", "GetAll"].contains(&member))
    };
    let allowed = kind == "method call"
        && match (bus, destination.as_deref()) {
            (_, Some("org.freedesktop.DBus")) => true,
            (Bus::Session, Some("org.freedesktop.portal.Desktop")) => reads(
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings",
                &["Read", "ReadAll", "ReadOne"],
            ),
            (Bus::Session, Some("org.a11y.Bus")) => reads("/org/a11y/bus", "org.a11y.Bus", &["GetAddress"]),
            (Bus::System, Some(profiles @ ("org.freedesktop.UPower.PowerProfiles" | "net.hadess.PowerProfiles"))) => {
                reads(&format!("/{}", profiles.replace('.', "/")), profiles, &[])
            }
            _ => false,
        };
    (!allowed).then(|| format!("no rule lets an app say this on the {bus} bus"))
}

fn under_any<'a>(path: &Path, places: impl IntoIterator<Item = &'a PathBuf>) -> bool {
    places.into_iter().any(|place| path.starts_with(place))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed() -> ReachPolicy {
        ReachPolicy::new(Places {
            home: "/home/user".into(),
            lithium: Home::at("/home/user/.lithium"),
            socket: "/run/user/1000/lithium/lithiumd.sock".into(),
            folder: "/home/user/Projects/app".into(),
            programs: vec![
                "/usr/bin/lithiumd".into(),
                "/usr/bin/lithium".into(),
                "/home/user/.local/bin/claude".into(),
            ],
            libraries: vec!["/home/user/src/lithium/.native/opentui".into()],
            git: vec!["/usr/bin/git".into()],
            desktop: None,
        })
    }

    fn named(written: &str, leads_to: &str) -> NamedPath {
        NamedPath { written: written.into(), leads_to: leads_to.into() }
    }

    #[test]
    fn in_the_home_directory_only_lithiums_places_may_be_opened_as_written_and_where_they_lead() {
        let allowed = allowed();
        let judged = |by: Option<&str>, written: &str, leads_to: &str| {
            allowed.judge(by.map(Path::new), &Reach::Open { path: named(written, leads_to) })
        };
        let plain = |path: &str| judged(None, path, path);

        for own in [
            "/home/user/.lithium/userdata/threads/1.jsonl",
            "/home/user/.lithium/worktrees/app/lithium-1/src/main.rs",
            "/home/user/Projects/app/src/main.rs",
            "/home/user/.local/bin/claude",
            "/home/user/src/lithium/.native/opentui/libopentui.so",
            "/etc/hostname",
        ] {
            assert_eq!(plain(own), None, "{own}");
        }
        for other in ["/home/user/.lithium-other/x", "/home/user/.config/tool/credentials"] {
            assert!(plain(other).is_some(), "{other} was allowed");
        }
        let into_home = judged(None, "/home/user/Projects/app/link", "/home/user/.ssh/id_ed25519");
        assert!(into_home.is_some(), "a link out of the folder was allowed");
        let by_git = judged(Some("/usr/bin/git"), "/home/user/.gitconfig", "/home/user/.gitconfig");
        assert_eq!(by_git, None, "the daemon's git was fenced");
    }

    #[test]
    fn only_the_terminal_interface_can_open_omarchys_published_colors_in_system_mode() {
        let allowed = allowed();
        let colors = "/home/user/.local/state/omarchy/current/theme/colors.toml";
        let other = "/home/user/.local/state/omarchy/current/theme/shell.toml";
        let opened = |by: &str, written: &str, target: &str| {
            allowed.judge(Some(Path::new(by)), &Reach::Open { path: named(written, target) })
        };
        let terminal = "/usr/bin/lithium";
        assert_eq!(opened(terminal, colors, colors), None);
        assert!(opened("/usr/bin/lithiumd", colors, colors).is_some());
        assert!(opened(terminal, other, other).is_some());
        assert!(opened(terminal, colors, other).is_some());
    }

    #[test]
    fn the_only_addresses_allowed_are_the_daemons_socket_and_the_c_librarys_cache_where_they_really_are() {
        let allowed = allowed();
        let judged = |address| allowed.judge(None, &Reach::Address { call: "connect", address });
        let socket = "/run/user/1000/lithium/lithiumd.sock";
        let resolver = "/run/systemd/resolve/io.systemd.Resolve";

        assert_eq!(judged(Address::Unix(named(socket, socket))), None);
        assert!(judged(Address::Unix(named(socket, "/run/other.sock"))).is_some());
        assert!(judged(Address::Unix(named(resolver, resolver))).is_some());
        assert_eq!(judged(Address::Unix(named("/var/run/nscd/socket", NAME_SERVICE_CACHE))), None);
        assert!(judged(Address::Unix(named(NAME_SERVICE_CACHE, resolver))).is_some());
        assert!(judged(Address::Abstract(Vec::new())).is_some());
        assert!(judged(Address::Inet("127.0.0.1:9".parse().unwrap())).is_some());
    }

    #[test]
    fn a_desktop_app_may_reach_only_the_desktops_own_places_and_ask_only_how_the_desktop_stands() {
        let display = PathBuf::from("/tmp/lithium-1/wayland-1");
        let buses = ["/tmp/lithium-1/bus", "/tmp/lithium-1/system-bus"].map(PathBuf::from);
        let allowed = ReachPolicy::new(Places {
            desktop: Some(Desktop { display: display.clone(), buses: buses.clone() }),
            ..allowed().places
        });
        let opened = |path: &str| allowed.judge(None, &Reach::Open { path: named(path, path) });
        let connected = |path: &Path| {
            let address = Address::Unix(named(path.to_str().unwrap(), path.to_str().unwrap()));
            allowed.judge(None, &Reach::Address { call: "connect", address })
        };
        let asked = |bus, destination: &str, path: &str, interface: &str, member: &str| {
            let message = BusMessage {
                bus,
                kind: "method call".to_owned(),
                destination: Some(destination.to_owned()),
                path: Some(path.to_owned()),
                interface: Some(interface.to_owned()),
                member: Some(member.to_owned()),
            };
            allowed.judge(None, &Reach::Said { message: Box::new(message) })
        };

        assert_eq!(opened("/home/user/.cache/mesa_shader_cache/ab/cd"), None);
        assert_eq!(opened("/home/user/.local/share/fonts/Face.ttf"), None);
        for other in ["/home/user/.cache/other-tool/x", "/home/user/.ssh/id_ed25519", "/home/user/.config/vulkan"] {
            assert!(opened(other).is_some(), "{other} was allowed");
        }
        for socket in std::iter::once(&display).chain(&buses) {
            assert_eq!(connected(socket), None, "{}", socket.display());
        }
        assert!(connected(Path::new("/run/user/1000/bus")).is_some(), "the user's own session bus was allowed");
        let portal = ("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop");
        assert_eq!(asked(Bus::Session, portal.0, portal.1, "org.freedesktop.portal.Settings", "Read"), None);
        let open_uri = asked(Bus::Session, portal.0, portal.1, "org.freedesktop.portal.OpenURI", "OpenURI");
        assert!(open_uri.is_some(), "a portal other than the settings was allowed");
        let login = ("org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager");
        assert!(asked(Bus::System, login.0, login.1, login.2, "ListSessions").is_some(), "logind was allowed");
    }
}
