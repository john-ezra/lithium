//! What Lithium's programs may reach, in one place, so that they connect to nothing off the machine but what the
//! user set them up to reach, and open none of another tool's files. The check's conversation sets up nothing to
//! reach, its repository having no remote and its thread no pull request, so here that is nothing at all:
//!
//! - a socket they make is of the Unix or the Internet family;
//! - an address they connect or send to is the daemon's own socket, where it really is;
//! - a file they open in the user's home directory, where other tools keep theirs, is in Lithium's home, which holds
//!   its state, the worktrees it makes, and the folders of the threads without a project, or in the thread's folder,
//!   the socket's directory, a program the check runs, or the folder a program's own library is in, both as the path
//!   is written and where it leads; anything outside the home directory is theirs to open. The `git` the daemon runs
//!   is not judged by this rule, since Lithium puts no fence around Git;
//! - nothing the observer refuses for hiding an open or a connection from it, and nothing it cannot see.
//!
//! A call none of these judges is allowed.

use crate::reach::{Address, Reach, Reached};
use lithium_protocol::Home;
use std::fmt;
use std::path::{Path, PathBuf};

/// Where the check runs the programs.
#[derive(Clone)]
pub struct Places {
    /// The user's home directory.
    pub home: PathBuf,
    /// Lithium's home.
    pub lithium: Home,
    /// The daemon's socket.
    pub socket: PathBuf,
    /// The folder the thread works in.
    pub folder: PathBuf,
    /// The programs the check runs, each a file or a directory it runs from, with everything in it.
    pub programs: Vec<PathBuf>,
    /// The folders the programs' own libraries are in, where their builds have the loader find them, as the
    /// interface finds OpenTUI's, with everything in each.
    pub libraries: Vec<PathBuf>,
    /// The `git` the daemon runs, and Git's own directory of programs, each a file or a directory with everything in
    /// it: what a process running one of them opens is not judged.
    pub git: Vec<PathBuf>,
}

pub struct Allowed {
    places: Places,
}

/// A reach that is not allowed, the program that made it, and why.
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

impl Allowed {
    pub fn new(places: Places) -> Self {
        Self { places }
    }

    /// Why `reach`, made by the program `by`, is not allowed, if it is not.
    pub fn judge(&self, by: Option<&Path>, reach: &Reach) -> Option<String> {
        let places = &self.places;
        match reach {
            Reach::Open { .. } if by.is_some_and(|by| under_any(by, &places.git)) => None,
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
            Reach::Address { .. } => Some("the only address allowed is the daemon's own socket".to_owned()),
            Reach::Exec { .. } | Reach::Denied { .. } => None,
            Reach::Refused { why, .. } => Some((*why).to_owned()),
            Reach::Unseen { .. } => Some("what it reached cannot be seen, so it cannot be allowed".to_owned()),
        }
    }

    /// Everything in `reaches` that is not allowed, each once for each program that made it.
    pub fn breaches(&self, reaches: &[Reached]) -> Vec<Breach> {
        let mut breaches: Vec<Breach> = Vec::new();
        for Reached { by, reach } in reaches {
            if !breaches.iter().any(|breach| breach.by == *by && breach.reach == *reach)
                && let Some(why) = self.judge(by.as_deref(), reach)
            {
                breaches.push(Breach { by: by.clone(), reach: reach.clone(), why });
            }
        }
        breaches
    }

    /// Whether `path` is in the home directory and in none of the places there that are Lithium's.
    fn fenced(&self, path: &Path) -> bool {
        let places = &self.places;
        let own = [&places.folder].into_iter().chain(&places.programs).chain(&places.libraries);
        path.starts_with(&places.home)
            && !path.starts_with(places.lithium.path())
            && !under_any(path, own)
            && !places.socket.parent().is_some_and(|directory| path.starts_with(directory))
    }
}

fn under_any<'a>(path: &Path, places: impl IntoIterator<Item = &'a PathBuf>) -> bool {
    places.into_iter().any(|place| path.starts_with(place))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reach::Named;

    fn allowed() -> Allowed {
        Allowed::new(Places {
            home: "/home/user".into(),
            lithium: Home::at("/home/user/.lithium"),
            socket: "/run/user/1000/lithium/lithiumd.sock".into(),
            folder: "/home/user/Projects/app".into(),
            programs: vec!["/home/user/.local/bin/node".into()],
            libraries: vec!["/home/user/src/lithium/.native/opentui".into()],
            git: vec!["/usr/bin/git".into()],
        })
    }

    fn named(written: &str, leads_to: &str) -> Named {
        Named { written: written.into(), leads_to: leads_to.into() }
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
            "/home/user/.local/bin/node",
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
    fn the_only_address_allowed_is_the_daemons_socket_where_it_really_is() {
        let allowed = allowed();
        let judged = |address| allowed.judge(None, &Reach::Address { call: "connect", address });
        let socket = "/run/user/1000/lithium/lithiumd.sock";
        let resolver = "/run/systemd/resolve/io.systemd.Resolve";

        assert_eq!(judged(Address::Unix(named(socket, socket))), None);
        assert!(judged(Address::Unix(named(socket, "/run/other.sock"))).is_some());
        assert!(judged(Address::Unix(named(resolver, resolver))).is_some());
        assert!(judged(Address::Abstract(Vec::new())).is_some());
        assert!(judged(Address::Inet("127.0.0.1:9".parse().unwrap())).is_some());
    }
}
