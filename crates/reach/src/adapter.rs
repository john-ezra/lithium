//! What Claude's adapter may reach, in a place of its own: Node, which runs it, the Agent SDK it hosts, and the
//! `claude` the SDK starts, which in the check is `reach-claude`, its stand-in; and what the daemon may reach to
//! start and end it. Each program is judged by its rules here first, then by those of every program in `allowed.rs`.
//!
//! Node's rules are each a file, or a few, or a call, named for what reads or makes it: Node's own start, libuv, its
//! event loop, V8, its JavaScript engine, OpenSSL, glibc, or the SDK. What the real `claude` reaches is not judged
//! here: it is the provider's own program, run under the user's own sign-in, and the check never runs it.

use crate::allowed::{Allowed, Covers, Program, Rule, Verdict, control_group, libraries_of, on_the_way_to};
use std::io;
use std::path::{Component, Path, PathBuf};

/// Where Claude's adapter runs.
pub struct ClaudeAdapter {
    /// The daemon that starts the adapter, as the kernel names its file.
    pub daemon: PathBuf,
    /// Node, by the name the daemon starts it by, the first `node` on its `PATH`.
    pub node: PathBuf,
    /// The adapter's program, as the daemon names it to Node.
    pub program: PathBuf,
    /// `claude`, by the name the daemon finds it by, the first on its `PATH`, which it names to the SDK.
    pub claude: PathBuf,
}

/// The Agent SDK's package, in the adapter's directory.
pub const SDK: &str = "node_modules/@anthropic-ai/claude-agent-sdk";

impl Allowed {
    /// These rules, and those of Claude's adapter, run as `adapter` says.
    pub fn with_adapter(self, adapter: &ClaudeAdapter) -> io::Result<Self> {
        let node = std::fs::canonicalize(&adapter.node)?;
        let claude = std::fs::canonicalize(&adapter.claude)?;
        let program = by_name(&adapter.program);
        let directory = program.parent().ok_or_else(|| io::Error::other("the adapter's program is in no directory"))?;
        let directory = std::fs::canonicalize(directory)?;
        let sdk = std::fs::canonicalize(directory.join(SDK))?;
        let group = control_group()?;
        let in_group = |file: &str| group.iter().map(|group| group.join(file)).collect::<Vec<_>>();
        let each =
            |files: Vec<PathBuf>, reason| Rule { covers: Covers::Each(files), verdict: Verdict::Allowed, reason };
        let daemon = Program {
            program: adapter.daemon.clone(),
            rules: vec![
                each(
                    vec!["/proc".into()],
                    "the list of every process on the system, which the daemon reads as it ends an adapter, to learn \
                     whether anything is left of the adapter's process group",
                ),
                Rule {
                    covers: Covers::OfEachProcess("stat"),
                    verdict: Verdict::Allowed,
                    reason: "the `stat` line of each process but the adapter's own, of which the daemon reads the \
                             state and the group as it ends an adapter, process by process until it finds one still in \
                             the adapter's process group: the adapter, the group's leader, is left unreaped so that no \
                             other group can be given its id, so the kernel, asked whether anything is in the group, \
                             always says it is",
                },
            ],
        };
        let node = Program {
            program: node.clone(),
            rules: vec![
                each(
                    libraries_of(&node)?,
                    "the shared libraries Node is linked against, as the dynamic loader finds them",
                ),
                each(
                    on_the_way_to(&node)?,
                    "Node's own program, which V8 maps again beside the code it compiles, so that calls from that code \
                     into V8's own are short",
                ),
                each(
                    vec!["/etc/ssl/openssl.cnf".into()],
                    "OpenSSL's configuration, which the OpenSSL built into Node reads as Node starts",
                ),
                each(
                    vec!["/proc/version_signature".into()],
                    "where Ubuntu gives its kernel's version, which libuv reads, before asking the kernel itself, to \
                     learn whether the kernel's io_uring is one it uses",
                ),
                each(
                    in_group("memory.max").into_iter().chain(in_group("memory.high")).collect(),
                    "the memory limits of the control group the process is in, which libuv reads, once it has read the \
                     group from `/proc/self/cgroup`, so that Node sizes V8's heap within them",
                ),
                each(vec!["/proc/meminfo".into()], "the system's memory, which libuv reads for Node to size V8's heap"),
                each(
                    vec!["/sys/devices/system/cpu/cpu0/tsc_freq_khz".into()],
                    "the rate of the processor's cycle counter, which Abseil, built into V8, reads to tell time by it",
                ),
                each(
                    vec![directory.join("package.json")],
                    "the adapter's package.json, by which Node learns that the adapter is an ES module",
                ),
                each(on_the_way_to(&program)?, "the adapter's program, which Node runs"),
                each(
                    vec![sdk.join("package.json"), sdk.join("sdk.mjs")],
                    "the Agent SDK, at the version the adapter's lockfile pins: its package.json, by which Node finds \
                     the entry it exports, and that entry, which holds all of the SDK the adapter uses",
                ),
                each(
                    vec!["/etc/nsswitch.conf".into(), "/etc/passwd".into()],
                    "the system's list of where to look up accounts, and its file of them, which glibc reads when the \
                     SDK asks for the user's home directory, since the adapter runs with no HOME",
                ),
                each(
                    vec!["/proc/version".into()],
                    "the kernel's version, which the SDK reads to learn whether it runs in Windows' WSL",
                ),
                each(
                    vec!["/dev/null".into()],
                    "the system's empty device, which libuv opens as it starts a program with pipes for its standard \
                     streams",
                ),
            ],
        };
        let claude = Program {
            program: claude.clone(),
            rules: vec![each(
                libraries_of(&claude)?,
                "the shared libraries the stand-in for `claude` is linked against, as the dynamic loader finds them",
            )],
        };
        Ok(self.with(vec![daemon, node, claude]))
    }
}

/// `path` with each `..` taken by name, as Node takes the path of the program it is given.
fn by_name(path: &Path) -> PathBuf {
    let mut taken = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                taken.pop();
            }
            Component::CurDir => {}
            other => taken.push(other),
        }
    }
    taken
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

    /// The rules of an adapter laid out in a directory of the test's own, with two programs of this system's, each
    /// linked against its libraries, standing in for Node and `claude`.
    struct Laid {
        base: PathBuf,
        node: PathBuf,
        claude: PathBuf,
        daemon: PathBuf,
        allowed: Allowed,
    }

    impl Laid {
        fn new(test: &str) -> Self {
            let base = std::env::temp_dir().join(format!("nullcode-reach-adapter-{test}-{}", std::process::id()));
            std::fs::create_dir_all(base.join("adapter").join(SDK)).unwrap();
            std::fs::create_dir(base.join("bin")).unwrap();
            let base = std::fs::canonicalize(&base).unwrap();
            let (node, claude) = (std::env::current_exe().unwrap(), std::fs::canonicalize("/bin/sh").unwrap());
            std::os::unix::fs::symlink(&node, base.join("bin/node")).unwrap();
            std::os::unix::fs::symlink(&claude, base.join("bin/claude")).unwrap();
            let daemon = PathBuf::from("/opt/nullcode/nullcoded");
            let adapter = ClaudeAdapter {
                daemon: daemon.clone(),
                node: base.join("bin/node"),
                program: base.join("adapter/../adapter/main.js"),
                claude: base.join("bin/claude"),
            };
            let places = Places {
                home: "/home/user".into(),
                state: "/var/state".into(),
                socket: "/run/test/nullcoded.sock".into(),
                folder: "/srv/project".into(),
                programs: Vec::new(),
            };
            let allowed = Allowed::new(&places).unwrap().with_adapter(&adapter).unwrap();
            Self { base, node, claude, daemon, allowed }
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
    fn what_the_adapter_may_reach_only_it_may() {
        let laid = Laid::new("own");
        let entry = Reach::Open { path: named(&laid.base.join("adapter").join(SDK).join("sdk.mjs")) };

        assert_eq!(laid.judged(&laid.node, &entry), None, "Node was refused the SDK");
        assert!(laid.judged(&laid.daemon, &entry).is_some(), "the daemon was allowed the SDK");
    }

    /// A path, named as it is and leading there, of which nothing is a link.
    fn plain(path: &str) -> Named {
        Named { written: path.into(), leads_to: path.into() }
    }

    fn read(path: Named) -> Reach {
        Reach::Open { path }
    }

    #[test]
    fn the_daemon_alone_may_read_each_processs_stat_line_and_nothing_else_of_a_process() {
        let laid = Laid::new("stat");
        let (node, claude, daemon) = (&laid.node, &laid.claude, &laid.daemon);
        // A process that ended between the listing and the read: past its missing directory, the path is as written.
        let gone = plain("/proc/4242/stat");

        for allowed in [read(plain("/proc")), read(plain("/proc/1/stat")), read(plain("/proc/self/stat")), read(gone)] {
            assert_eq!(laid.judged(daemon, &allowed), None, "the daemon was refused {allowed}");
        }
        for other in ["cmdline", "environ", "status", "fd", "fd/3", "task/1/stat"] {
            let reach = read(plain(&format!("/proc/1/{other}")));
            assert!(laid.judged(daemon, &reach).is_some(), "the daemon was allowed {reach}");
        }
        for not_a_process in ["/proc/1x/stat", "/proc/+1/stat", "/proc/sys/stat", "/proc/stat", "/proc/1/stat/x"] {
            let reach = read(plain(not_a_process));
            assert!(laid.judged(daemon, &reach).is_some(), "the daemon was allowed {reach}");
        }
        let into_another = Named { written: "/proc/1/stat".into(), leads_to: "/etc/x".into() };
        assert!(
            laid.judged(daemon, &read(into_another)).is_some(),
            "the daemon was allowed a stat line leading elsewhere"
        );
        for program in [node, claude] {
            let reach = read(plain("/proc/1/stat"));
            assert!(laid.judged(program, &reach).is_some(), "{} was allowed {reach}", program.display());
        }
    }
}
