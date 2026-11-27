//! What a thread's terminal may reach, in a place of its own: the shell the daemon starts in it, which in the check is
//! `reach-shell`, its stand-in, and what the daemon may reach to keep the terminal, and to start and end the shell.
//! Each program is judged by its rules here first, then by those of every program in `allowed.rs`.
//!
//! What the user's own shell reaches is not judged here: it is the user's, run as any terminal of the user's runs it,
//! and it reaches whatever the user asks of it, so the check never runs it.

use crate::allowed::{Allowed, Covers, Program, Rule, Start, Verdict, libraries_of};
use crate::calls::Held;
use std::io;
use std::path::PathBuf;

/// Where a thread's terminal runs.
pub struct Shell {
    /// The daemon that keeps the terminal and starts its shell, as the kernel names its file.
    pub daemon: PathBuf,
    /// The shell, by the name the daemon is given it by, in `SHELL`.
    pub shell: PathBuf,
}

impl Allowed {
    /// These rules, and those of a thread's terminal, run as `shell` says.
    pub fn with_shell(self, shell: &Shell) -> io::Result<Self> {
        let each =
            |files: Vec<PathBuf>, reason| Rule { covers: Covers::Each(files), verdict: Verdict::Allowed, reason };
        let daemon = Program {
            program: shell.daemon.clone(),
            rules: vec![
                each(
                    vec!["/dev/ptmx".into()],
                    "the system's maker of pseudo-terminals, which the daemon opens to make the one a thread's \
                     terminal runs on, and keeps by the controller side it gives",
                ),
                each(
                    vec!["/proc".into()],
                    "the list of every process on the system, which the daemon reads as it ends a terminal's shell, \
                     to learn whether anything is left of the shell's session",
                ),
                Rule {
                    covers: Covers::OfEachProcess("stat"),
                    verdict: Verdict::Allowed,
                    reason: "the `stat` line of each process but the shell's own, of which the daemon reads the state, \
                             the process group, and the session as it ends a terminal's shell, to signal each group \
                             left in the shell's session and to learn when none is",
                },
            ],
            starts: vec![Start::by(&shell.shell)?],
            makes: vec![
                // The pseudo-terminal, by its controller side: unlocked, opened on its terminal side, and sized, as
                // the daemon makes it and as its driver's size changes.
                Held::KeepsATerminal,
                // The shell, in the moment between its start and its running, which gives itself the terminal as its
                // standard streams, by their numbers.
                Held::Renumbers,
                // The shell, in that moment, which makes itself the leader of a session of its own, as a terminal's
                // shell is, and takes the terminal as that session's controlling terminal.
                Held::LeadsANewSession,
                Held::TakesATerminal,
                // The shell, which the daemon's runtime holds a descriptor for, to learn when it ends.
                Held::WatchesChildren,
                // The shell, which the daemon asks whether it has ended, leaving it unreaped, and then reaps.
                Held::WaitsForChildren,
                // The shell's session, which the daemon hangs up with SIGHUP, as a terminal that closes does, and
                // lets go on with SIGCONT, should anything in it be stopped, then ends with SIGKILL; and the shell,
                // which the daemon's runtime kills with SIGKILL if it lets go of it still running.
                Held::HangsUpChildren,
                Held::SignalsChildren,
            ],
        };
        let program = std::fs::canonicalize(&shell.shell)?;
        let stand_in = Program {
            rules: vec![each(
                libraries_of(&program)?,
                "the shared libraries the stand-in for the user's shell is linked against, as the dynamic loader \
                 finds them",
            )],
            program,
            starts: Vec::new(),
            // Its job, which it starts in a process group of its own, as a shell starts each.
            makes: vec![Held::LeadsANewGroup],
        };
        Ok(self.with(vec![daemon, stand_in]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allowed::Places;
    use crate::reach::{Named, Opened, Reach};
    use std::path::Path;

    fn named(path: &Path) -> Named {
        let (leads_to, links) = crate::observe::walk(std::process::id() as libc::pid_t, path).unwrap();
        Named { written: path.to_owned(), leads_to, links }
    }

    /// The rules of a terminal whose shell is a program of this system's, named through a link of the test's own.
    struct Laid {
        base: PathBuf,
        shell: PathBuf,
        daemon: PathBuf,
        allowed: Allowed,
    }

    impl Laid {
        fn new(test: &str) -> Self {
            let base = std::env::temp_dir().join(format!("nullcode-reach-shell-{test}-{}", std::process::id()));
            std::fs::create_dir_all(&base).unwrap();
            let base = std::fs::canonicalize(&base).unwrap();
            let program = std::fs::canonicalize("/bin/sh").unwrap();
            std::os::unix::fs::symlink(&program, base.join("shell")).unwrap();
            let daemon = PathBuf::from("/opt/nullcode/nullcoded");
            let places = Places {
                home: "/home/user".into(),
                state: "/var/state".into(),
                socket: "/run/test/nullcoded.sock".into(),
                folder: "/srv/project".into(),
                programs: Vec::new(),
            };
            let terminal = Shell { daemon: daemon.clone(), shell: base.join("shell") };
            let allowed = Allowed::new(&places).unwrap().with_shell(&terminal).unwrap();
            Self { base, shell: program, daemon, allowed }
        }

        fn judged(&self, by: &Path, reach: &Reach) -> Option<String> {
            self.allowed.judge(Some(by), reach)
        }
    }

    impl Drop for Laid {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn the_daemon_starts_the_shell_only_by_the_name_it_is_given_and_the_shell_starts_nothing() {
        let laid = Laid::new("starts");
        let start = |path: &Path| Reach::Exec { path: named(path) };

        assert_eq!(laid.judged(&laid.daemon, &start(&laid.base.join("shell"))), None, "the daemon was refused it");
        assert!(laid.judged(&laid.daemon, &start(&laid.shell)).is_some(), "the daemon was allowed it by another name");
        assert!(laid.judged(&laid.shell, &start(&laid.base.join("shell"))).is_some(), "the shell was allowed a start");
    }

    #[test]
    fn the_daemon_alone_keeps_a_terminal_leads_its_shell_into_a_session_and_hangs_the_session_up() {
        let laid = Laid::new("held");
        let held = |call, held| Reach::Held { call, held };
        let ptmx = Reach::Open { path: named(Path::new("/dev/ptmx")), opened: Opened::File("/dev/ptmx".into()) };
        let reaches = [
            ptmx,
            held("ioctl", Held::KeepsATerminal),
            held("ioctl", Held::TakesATerminal),
            held("setsid", Held::LeadsANewSession),
            held("kill", Held::HangsUpChildren),
        ];

        for reach in &reaches {
            assert_eq!(laid.judged(&laid.daemon, reach), None, "the daemon was refused {reach}");
            assert!(laid.judged(&laid.shell, reach).is_some(), "the shell was allowed {reach}");
        }
    }
}
