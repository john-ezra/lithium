//! What Claude's adapter may reach, in a place of its own: Node, which runs it, the Agent SDK it hosts, and the
//! `claude` the SDK starts, which in the check is `reach-claude`, its stand-in; and what the daemon may reach to
//! start it. Each program is judged by its rules here first, then by those of every program in `allowed.rs`.
//!
//! Node's rules are each a file, or a few, named for what reads it: Node's own start, libuv, its event loop, V8, its
//! JavaScript engine, OpenSSL, glibc, or the SDK. What the real `claude` reaches is not judged here: it is the
//! provider's own program, run under the user's own sign-in, and the check never runs it.

use crate::allowed::{Allowed, Covers, Program, Rule, Start, Verdict, control_group, libraries_of, on_the_way_to};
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
            rules: vec![Rule {
                covers: Covers::Each(on_the_way_to(&adapter.claude)),
                verdict: Verdict::Looks,
                reason: "the `claude` on the daemon's `PATH`, which it looks for to name it to the SDK",
            }],
            starts: vec![Start::by(&adapter.node)],
        };
        let node = Program {
            program: node.clone(),
            rules: vec![
                each(
                    libraries_of(&node)?,
                    "the shared libraries Node is linked against, as the dynamic loader finds them",
                ),
                each(
                    on_the_way_to(&node),
                    "Node's own program, which V8 maps again beside the code it compiles, so that calls from that code \
                     into V8's own are short",
                ),
                Rule {
                    covers: Covers::Each(vec!["/proc/self/exe".into()]),
                    verdict: Verdict::Looks,
                    reason: "the link to the program the process runs, which libuv reads for Node to learn where its \
                             program is",
                },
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
                    vec!["/proc/self/maps".into()],
                    "the process's own memory map, which glibc reads to find the main thread's stack when V8 asks \
                     where it is, to guard against its overflow",
                ),
                each(
                    vec!["/proc/self/cgroup".into()],
                    "the process's own control group, which libuv reads to find the group's memory limits",
                ),
                each(
                    in_group("memory.max").into_iter().chain(in_group("memory.high")).collect(),
                    "the memory limits of that control group, which libuv reads so that Node sizes V8's heap within \
                     them",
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
                each(on_the_way_to(&program), "the adapter's program, which Node runs"),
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
            starts: vec![Start::by(&adapter.claude)],
        };
        let claude = Program {
            program: claude.clone(),
            rules: vec![each(
                libraries_of(&claude)?,
                "the shared libraries the stand-in for `claude` is linked against, as the dynamic loader finds them",
            )],
            starts: Vec::new(),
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
    use crate::reach::{Named, Opened, Reach};

    /// `path` as the observer sees it named: followed from here, through every link on the way.
    fn named(path: &Path) -> Named {
        let (leads_to, links) = crate::observe::walk(std::process::id() as libc::pid_t, path);
        Named { written: path.to_owned(), leads_to, links }
    }

    #[test]
    fn what_the_adapter_may_reach_only_it_may_and_it_starts_only_what_it_may_by_the_name_it_may() {
        let base = std::env::temp_dir().join(format!("nullcode-reach-adapter-{}", std::process::id()));
        let sdk = base.join("adapter").join(SDK);
        std::fs::create_dir_all(&sdk).unwrap();
        std::fs::create_dir(base.join("bin")).unwrap();
        let base = std::fs::canonicalize(&base).unwrap();
        // Two programs of this system's, each linked against its libraries, standing in for Node and `claude`.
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
        let entry = Reach::Open { path: named(&sdk.join("sdk.mjs")), opened: Opened::Nothing };
        let start = |path: &Path| Reach::Exec { path: named(path) };
        let judged = |by: &Path, reach: &Reach| allowed.judge(Some(by), reach);
        let (node_named, claude_named) = (start(&base.join("bin/node")), start(&base.join("bin/claude")));
        std::fs::remove_dir_all(&base).unwrap();

        assert_eq!(judged(&node, &entry), None, "Node was refused the SDK");
        assert!(judged(&daemon, &entry).is_some(), "the daemon was allowed the SDK");
        assert!(allowed.judge(None, &entry).is_some(), "a program the observer could not name was allowed the SDK");
        assert_eq!(judged(&daemon, &node_named), None, "the daemon was refused Node");
        assert!(judged(&daemon, &claude_named).is_some(), "the daemon was allowed to start `claude`");
        assert_eq!(judged(&node, &claude_named), None, "Node was refused `claude`");
        assert!(judged(&node, &start(&claude)).is_some(), "Node was allowed `claude` by another name");
    }
}
