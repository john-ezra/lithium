//! What the `git` the daemon runs may reach, in a place of its own, and what the daemon may reach to start and end
//! it. Each program is judged by its rules here first, then by those of every program in `allowed.rs`.
//!
//! The daemon runs `git` to learn where a thread's folder stands and to make a thread's worktree, in the thread's
//! folder and in the daemon's state directory, which every program's rules allow. The check gives `git` settings of
//! its own in place of the user's and the system's, so that what it reaches does not depend on them; the user's own
//! `git`, with the user's own settings, reaches those besides. The `git` the check runs is whatever `git` is first on
//! its `PATH`, and its rules are those of the program found there.
//!
//! The check's repository has no remote, so `git` reaches none there. A `git` making a worktree the user asked for in a
//! repository with a remote may also start Git's own programs for the remote's transport, and through them reach the
//! remote, as the user's own `git worktree add` would; the check does not exercise that.

use crate::allowed::{Allowed, Covers, Program, Rule, Verdict, libraries_of, on_the_way_to};
use std::io;
use std::path::{Path, PathBuf};

/// Where the daemon's `git` runs.
pub struct Git {
    /// The daemon that starts `git`, as the kernel names its file.
    pub daemon: PathBuf,
    /// `git`, by the name the daemon starts it by, the first on its `PATH`.
    pub git: PathBuf,
    /// Where `git` keeps the programs it starts itself, `git` among them, which it starts again by its name there.
    pub programs: PathBuf,
    /// The directory of the settings `git` is given in place of the user's, and of the files they name.
    pub settings: PathBuf,
}

impl Allowed {
    /// These rules, and those of the daemon's `git`, run as `git` says.
    pub fn with_git(self, git: &Git) -> io::Result<Self> {
        let again = git.programs.join("git");
        let each =
            |files: Vec<PathBuf>, reason| Rule { covers: Covers::Each(files), verdict: Verdict::Allowed, reason };
        let daemon = Program {
            program: git.daemon.clone(),
            rules: vec![
                each(
                    vec!["/dev/null".into()],
                    "the system's empty device, which the daemon gives `git` as its input, having none to give it",
                ),
                each(
                    vec!["/proc".into()],
                    "the list of every process on the system, which the daemon reads as each `git` ends, to learn \
                     whether anything is left of its session",
                ),
                Rule {
                    covers: Covers::OfEachProcess("stat"),
                    verdict: Verdict::Allowed,
                    reason: "the `stat` line of each process but `git`'s own, of which the daemon reads the state and \
                             the process group as each `git` ends, process by process until it finds one still in \
                             `git`'s group, which its session's is: `git`, the group's leader, is left unreaped until \
                             then, so that no other group can be given its id",
                },
            ],
        };
        let rules = |program: &PathBuf| -> io::Result<Vec<Rule>> {
            Ok(vec![
                each(
                    libraries_of(program)?,
                    "the shared libraries `git` is linked against, as the dynamic loader finds them",
                ),
                Rule {
                    covers: Covers::Under(git.settings.clone()),
                    verdict: Verdict::Allowed,
                    reason: "the settings the check gives `git` in place of the user's and the system's, and the \
                             files they name of the names `git` ignores and the attributes it gives paths",
                },
                each(
                    vec!["/dev/null".into()],
                    "the system's empty device, which `git` opens as it starts, to be sure it has standard streams",
                ),
                each(
                    on_the_way_to(Path::new("/etc/localtime"))?,
                    "the system's time zone, which `git` reads to say, in the log it keeps of a branch, when the \
                     daemon made it",
                ),
            ])
        };
        let mut programs = vec![daemon];
        let mut seen = Vec::new();
        for name in [&git.git, &again] {
            let program = std::fs::canonicalize(name)?;
            if seen.contains(&program) {
                continue;
            }
            seen.push(program.clone());
            programs.push(Program { rules: rules(&program)?, program });
        }
        Ok(self.with(programs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allowed::Places;
    use crate::reach::{Named, Reach};

    /// `path` as the observer sees it named: followed from here, through every link on the way.
    fn named(path: &Path) -> Named {
        let leads_to = crate::observe::walk(std::process::id() as libc::pid_t, path).unwrap();
        Named { written: path.to_owned(), leads_to }
    }

    /// The rules of a `git` laid out in a directory of the test's own: a program of this system's standing in for
    /// it, linked first on the daemon's `PATH` and linked again in a directory of Git's own programs.
    struct Laid {
        base: PathBuf,
        git: PathBuf,
        daemon: PathBuf,
        allowed: Allowed,
    }

    impl Laid {
        fn new(test: &str) -> Self {
            let base = std::env::temp_dir().join(format!("nullcode-reach-git-{test}-{}", std::process::id()));
            for directory in ["bin", "git-core", "settings"] {
                std::fs::create_dir_all(base.join(directory)).unwrap();
            }
            let base = std::fs::canonicalize(&base).unwrap();
            let git = std::fs::canonicalize("/bin/sh").unwrap();
            std::os::unix::fs::symlink(&git, base.join("bin/git")).unwrap();
            std::os::unix::fs::symlink(&git, base.join("git-core/git")).unwrap();
            let daemon = PathBuf::from("/opt/nullcode/nullcoded");
            let places = Places {
                home: "/home/user".into(),
                state: "/var/state".into(),
                socket: "/run/test/nullcoded.sock".into(),
                folder: "/srv/project".into(),
                programs: Vec::new(),
            };
            let git_runs = Git {
                daemon: daemon.clone(),
                git: base.join("bin/git"),
                programs: base.join("git-core"),
                settings: base.join("settings"),
            };
            let allowed = Allowed::new(&places).unwrap().with_git(&git_runs).unwrap();
            Self { base, git, daemon, allowed }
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

    fn read(path: &Path) -> Reach {
        Reach::Open { path: named(path) }
    }

    /// `git` reads the settings the check gives it, and nothing of the user's: the check passes or fails the same,
    /// whatever the user's own settings for Git are.
    #[test]
    fn git_alone_reads_the_checks_settings_for_it_and_never_the_users() {
        let laid = Laid::new("settings");
        let settings = laid.base.join("settings/config");

        assert_eq!(laid.judged(&laid.git, &read(&settings)), None, "`git` was refused the check's settings");
        assert!(laid.judged(&laid.daemon, &read(&settings)).is_some(), "the daemon was allowed git's settings");
        for users in ["/home/user/.gitconfig", "/home/user/.config/git/config", "/etc/gitconfig"] {
            let reach = read(Path::new(users));
            assert!(laid.judged(&laid.git, &reach).is_some(), "`git` was allowed {users}");
        }
    }
}
