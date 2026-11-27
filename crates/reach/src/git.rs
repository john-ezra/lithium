//! What the `git` the daemon runs may reach, in a place of its own, and what the daemon may reach to start and end
//! it. Each program is judged by its rules here first, then by those of every program in `allowed.rs`.
//!
//! The daemon runs `git` to learn where a thread's folder stands and to make a thread's worktree, in the thread's
//! folder and in the daemon's state directory, which every program's rules allow. The check gives `git` settings of
//! its own in place of the user's and the system's, so that what it reaches does not depend on them; the user's own
//! `git`, with the user's own settings, reaches those besides. The `git` the check runs is whatever `git` is first on
//! its `PATH`, and its rules are those of the program found there.
//!
//! The check's repository has no remote, so these rules let `git` start only itself again, and reach no remote. A
//! `git` making a worktree the user asked for in a repository with a remote may also start Git's own programs for
//! the remote's transport, and through them reach the remote, as the user's own `git worktree add` would; the check
//! does not exercise that.

use crate::allowed::{Allowed, Covers, Program, Rule, Start, Verdict, libraries_of, on_the_way_to};
use crate::calls::Held;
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
        self.with_git_that(git, Starting::Itself)
    }

    /// These rules, and those of a `git` the daemon runs that starts nothing at all, as a `git` of a diff cannot, and
    /// of what the daemon does to keep it from starting anything.
    pub fn with_git_starting_nothing(self, git: &Git) -> io::Result<Self> {
        self.with_git_that(git, Starting::Nothing)
    }

    /// These rules, and those of the daemon's `git`, which may start `starting`.
    fn with_git_that(self, git: &Git, starting: Starting) -> io::Result<Self> {
        let again = git.programs.join("git");
        let each =
            |files: Vec<PathBuf>, reason| Rule { covers: Covers::Each(files), verdict: Verdict::Allowed, reason };
        let mut daemon = Program {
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
            starts: vec![Start::by(&git.git)?],
            makes: vec![
                // `git`, in the moment between its start and its running, which gives itself its standard streams, the
                // daemon's pipes to it and the empty device, by their numbers.
                Held::Renumbers,
                // `git`, in that moment, which makes itself the leader of a session of its own, and so of a process
                // group of its own, with no terminal.
                Held::LeadsANewSession,
                // `git` run to read what changed, in that moment, which moves into the top of the repository as the
                // daemon holds it open, so that Git reads the very folder the daemon reads from.
                Held::MovesIntoAHeldFolder,
                // `git`, which the daemon's runtime holds a descriptor for, to learn when it ends.
                Held::WatchesChildren,
                // `git`, which the daemon asks whether it has ended, leaving it unreaped, and then reaps.
                Held::WaitsForChildren,
                // `git`'s session, which the daemon asks to end with SIGTERM and then ends with SIGKILL, as each `git`
                // ends, and `git`, which the daemon's runtime kills with SIGKILL if it lets go of it still running.
                Held::SignalsChildren,
            ],
        };
        if let Starting::Nothing = starting {
            daemon.makes.extend([
                // `git` run to read what changed, in the moment between its start and its running, which gives up
                // running a program with more rights than it has, so that it cannot start with rights that would
                // exempt it from the limit on processes that keeps it from starting anything.
                Held::GainsNoRights,
                // `git` run to read what changed, in that moment, which asks which user it runs as and what
                // capabilities it holds, so that Git runs only where the limit on processes binds.
                Held::Rights,
            ]);
        }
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
                Rule {
                    covers: Covers::Each(vec!["/usr/share/locale".into()]),
                    verdict: Verdict::Looks,
                    reason: "where the system keeps translations, which `git` looks for as it starts, to speak the \
                             user's language",
                },
                each(
                    on_the_way_to(Path::new("/etc/localtime"))?,
                    "the system's time zone, which `git` reads to say, in the log it keeps of a branch, when the \
                     daemon made it",
                ),
                Rule {
                    covers: Covers::Each(on_the_way_to(&again)?),
                    verdict: Verdict::Looks,
                    reason: "`git` in Git's own directory of programs, which `git` looks for before it starts it again \
                             for the part of a command it runs as a command of its own, as making a worktree checks \
                             it out",
                },
            ])
        };
        // The calls only some programs make that `git` makes: reading its working directory, as it finds its
        // repository; reading its own process's id, which it keeps with each lock file it takes, so that only the
        // process that took a lock removes it; and, as it starts `git` again, setting the descriptor by which its new
        // process would tell it the start failed to be closed once the program starts, and then waiting for it to end.
        let makes = vec![Held::WorkingDirectory, Held::ProcessIds, Held::ClosedOnStart, Held::WaitsForChildren];
        let mut programs = vec![daemon];
        let mut seen = Vec::new();
        for name in [&git.git, &again] {
            let program = std::fs::canonicalize(name)?;
            if seen.contains(&program) {
                continue;
            }
            seen.push(program.clone());
            programs.push(Program {
                rules: rules(&program)?,
                starts: match starting {
                    Starting::Itself => vec![Start::by(&again)?],
                    Starting::Nothing => Vec::new(),
                },
                makes: makes.clone(),
                program,
            });
        }
        Ok(self.with(programs))
    }
}

/// What the daemon's `git` may start.
#[derive(Clone, Copy)]
enum Starting {
    /// Itself again, by its name in Git's own directory of programs, for the part of a command it runs as a command of
    /// its own.
    Itself,
    Nothing,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allowed::Places;
    use crate::reach::{Named, Opened, Reach};

    /// `path` as the observer sees it named: followed from here, through every link on the way.
    fn named(path: &Path) -> Named {
        let (leads_to, links) = crate::observe::walk(std::process::id() as libc::pid_t, path).unwrap();
        Named { written: path.to_owned(), leads_to, links }
    }

    /// The rules of a `git` laid out in a directory of the test's own: a program of this system's standing in for
    /// it, linked first on the daemon's `PATH` and linked again in a directory of Git's own programs.
    struct Laid {
        base: PathBuf,
        git: PathBuf,
        daemon: PathBuf,
        allowed: Allowed,
        /// The same rules, for a `git` that starts nothing.
        reading: Allowed,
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
            let reading = Allowed::new(&places).unwrap().with_git_starting_nothing(&git_runs).unwrap();
            Self { base, git, daemon, allowed, reading }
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
        Reach::Open { opened: Opened::File(path.to_owned()), path: named(path) }
    }

    #[test]
    fn the_daemon_starts_git_and_git_starts_itself_again_each_only_by_the_name_its_rules_give() {
        let laid = Laid::new("starts");
        let start = |path: &Path| Reach::Exec { path: named(path) };
        let (first, again) = (start(&laid.base.join("bin/git")), start(&laid.base.join("git-core/git")));

        assert_eq!(laid.judged(&laid.daemon, &first), None, "the daemon was refused `git`");
        assert!(laid.judged(&laid.daemon, &again).is_some(), "the daemon was allowed `git` by Git's own name for it");
        assert_eq!(laid.judged(&laid.git, &again), None, "`git` was refused starting itself again");
        assert!(laid.judged(&laid.git, &start(&laid.git)).is_some(), "`git` was allowed itself by another name");
        assert!(laid.allowed.judge(None, &first).is_some(), "a program the observer could not name was allowed `git`");
    }

    /// A `git` that starts nothing is refused even itself again, and the daemon still starts it.
    #[test]
    fn a_git_that_starts_nothing_is_refused_itself_again() {
        let laid = Laid::new("starts-nothing");
        let start = |path: &Path| Reach::Exec { path: named(path) };
        let (first, again) = (start(&laid.base.join("bin/git")), start(&laid.base.join("git-core/git")));

        assert_eq!(laid.reading.judge(Some(&laid.daemon), &first), None, "the daemon was refused `git`");
        assert!(laid.reading.judge(Some(&laid.git), &again).is_some(), "`git` was allowed to start itself again");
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

    #[test]
    fn the_daemon_alone_leads_git_into_a_session_of_its_own_and_a_folder_it_holds_and_ends_it() {
        let laid = Laid::new("held");
        let held = |call, held| Reach::Held { call, held };
        let (session, signals) = (held("setsid", Held::LeadsANewSession), held("kill", Held::SignalsChildren));
        let working = held("getcwd", Held::WorkingDirectory);
        let moves = held("fchdir", Held::MovesIntoAHeldFolder);

        for reach in [&session, &signals, &moves] {
            assert_eq!(laid.judged(&laid.daemon, reach), None, "the daemon was refused {reach}");
            assert!(laid.judged(&laid.git, reach).is_some(), "`git` was allowed {reach}");
        }
        assert_eq!(laid.judged(&laid.git, &working), None, "`git` was refused reading its working directory");
        assert!(laid.judged(&laid.daemon, &working).is_some(), "the daemon was allowed reading its working directory");
    }

    /// Only the daemon whose `git` starts nothing, as a diff's, asks for it which user it runs as and what
    /// capabilities it holds, and has it give up gaining rights: neither the daemon whose `git` may start itself again
    /// nor `git` may, and the daemon may still not read the system's name.
    #[test]
    fn only_the_daemon_keeping_a_diffs_git_from_starting_anything_asks_its_rights_and_gives_up_gaining_more() {
        let laid = Laid::new("rights");
        let held = |call, held| Reach::Held { call, held };
        let (rights, gains) = (held("capget", Held::Rights), held("prctl", Held::GainsNoRights));

        for reach in [&rights, &gains] {
            assert_eq!(laid.reading.judge(Some(&laid.daemon), reach), None, "the daemon was refused {reach}");
            assert!(laid.judged(&laid.daemon, reach).is_some(), "the daemon was allowed {reach} for every `git`");
            assert!(laid.reading.judge(Some(&laid.git), reach).is_some(), "`git` was allowed {reach}");
        }
        let named = held("uname", Held::SystemName);
        assert!(laid.reading.judge(Some(&laid.daemon), &named).is_some(), "the daemon was allowed {named}");
    }
}
