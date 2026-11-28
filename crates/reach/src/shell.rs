//! What a thread's terminal may reach, in a place of its own: the shell the daemon starts in it, which in the check is
//! `reach-shell`, its stand-in, and what the daemon may reach to keep the terminal, and to start and end the shell.
//! Each program is judged by its rules here first, then by those of every program in `allowed.rs`.
//!
//! What the user's own shell reaches is not judged here: it is the user's, run as any terminal of the user's runs it,
//! and it reaches whatever the user asks of it, so the check never runs it.

use crate::allowed::{Allowed, Covers, Program, Rule, Verdict, libraries_of};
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
        };
        let program = std::fs::canonicalize(&shell.shell)?;
        let stand_in = Program {
            rules: vec![each(
                libraries_of(&program)?,
                "the shared libraries the stand-in for the user's shell is linked against, as the dynamic loader \
                 finds them",
            )],
            program,
        };
        Ok(self.with(vec![daemon, stand_in]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allowed::Places;
    use crate::reach::{Named, Reach};
    use std::path::Path;

    fn named(path: &Path) -> Named {
        let leads_to = crate::observe::walk(std::process::id() as libc::pid_t, path).unwrap();
        Named { written: path.to_owned(), leads_to }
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
    fn the_daemon_alone_opens_a_pseudo_terminal() {
        let laid = Laid::new("ptmx");
        let ptmx = Reach::Open { path: named(Path::new("/dev/ptmx")) };

        assert_eq!(laid.judged(&laid.daemon, &ptmx), None, "the daemon was refused it");
        assert!(laid.judged(&laid.shell, &ptmx).is_some(), "the shell was allowed it");
    }
}
