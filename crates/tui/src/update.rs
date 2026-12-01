//! `lithium update`: upgrades Lithium through the mise that installed it, as `mise upgrade` does, and then restarts
//! the daemon's service, as `lithiumd service restart` does, where the upgrade installed a newer version and none of
//! the daemon's threads is at work, since a restart ends every running turn. Neither the interface nor the daemon says
//! which version the daemon runs, so a daemon left running an older version, as where a thread was at work, is
//! restarted by `lithiumd service restart` and not by a later update.

use crate::fit::printable_line;
use crate::link::Link;
use crate::list::runs;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const SYNOPSIS: &str = "       lithium update";

pub const ABOUT: &str = "\
lithium update upgrades Lithium through mise, which installed it, looking afresh for a newer release, and says which
version it is now. Where that installed a newer version, it restarts the daemon's service, as lithiumd service restart
does, so that the daemon runs it, unless a thread of the daemon's is at work, whose turn a restart would end: it then
names them, and lithiumd service restart, once they are done, runs the new version.";

/// What `lithium update` runs, and the program it updates.
pub struct Update {
    /// The `mise` it asks and runs.
    pub mise: PathBuf,
    /// This program, with every link in its path resolved, which a version of the tool to upgrade holds.
    pub program: PathBuf,
    /// The `lithiumd` beside this program as it was started, links and all, which once the upgrade is done is the
    /// new version's where it was started through mise's link for the newest version.
    pub daemon: PathBuf,
}

/// One version of a tool that mise lists as installed.
#[derive(Deserialize)]
struct Installed {
    version: String,
    install_path: PathBuf,
}

/// Reads the arguments after `update`, which are none.
pub fn command(mut args: impl Iterator<Item = OsString>) -> Result<(), String> {
    match args.next() {
        None => Ok(()),
        Some(arg) => Err(format!("lithium update takes no arguments, and was given {}", arg.to_string_lossy())),
    }
}

impl Update {
    /// This program's, with the `mise` on `PATH`.
    pub fn of_this_program() -> io::Result<Self> {
        let program = std::env::current_exe()?.canonicalize()?;
        let daemon = lithium_protocol::started_as()?.with_file_name("lithiumd");
        Ok(Self { mise: PathBuf::from("mise"), program, daemon })
    }

    /// Upgrades the tool that holds this program, and restarts the daemon listening at `socket` where that installed a
    /// newer version and none of its threads is at work. Returns what it says of that, or why it changed nothing, or,
    /// where mise failed, why the upgrade did not happen.
    pub async fn run(&self, socket: &Path) -> Result<String, String> {
        let (tool, before) = self.tool().map_err(|why| {
            format!(
                "this Lithium, {}, was not installed through mise ({why}), so it is updated however it was installed",
                self.program.display()
            )
        })?;
        let upgraded = Command::new(&self.mise)
            .args(["upgrade", &tool])
            .env("MISE_FETCH_REMOTE_VERSIONS_CACHE", "0s")
            .status()
            .map_err(|error| format!("cannot run mise: {error}"))?;
        if !upgraded.success() {
            return Err(format!("mise did not upgrade {tool} ({upgraded}), so nothing was restarted"));
        }
        let after = self.installed()?.remove(&tool).and_then(|versions| newest(&versions).map(str::to_owned));
        let after = after.ok_or_else(|| format!("mise no longer lists {tool} as installed: nothing was restarted"))?;
        if after == before {
            return Ok(format!("Lithium is already the newest, {after}."));
        }
        Ok(format!("Lithium is now {after}, from {before}.\n{}", self.restarted(socket, &after).await))
    }

    /// The tool mise lists that holds this program, and its newest installed version.
    fn tool(&self) -> Result<(String, String), String> {
        let holds = |version: &Installed| {
            let folder = version.install_path.canonicalize().unwrap_or_else(|_| version.install_path.clone());
            self.program.starts_with(folder)
        };
        let (tool, versions) = self
            .installed()?
            .into_iter()
            .find(|(_, versions)| versions.iter().any(holds))
            .ok_or("no tool that mise lists as installed holds it")?;
        let newest = newest(&versions).expect("a tool that holds the program has a version").to_owned();
        Ok((tool, newest))
    }

    /// Each tool mise lists as installed, by its name, with its versions.
    fn installed(&self) -> Result<BTreeMap<String, Vec<Installed>>, String> {
        let unrun = |error: io::Error| match error.kind() {
            io::ErrorKind::NotFound => "there is no mise on PATH".to_owned(),
            _ => format!("cannot run mise: {error}"),
        };
        let listed = Command::new(&self.mise)
            .args(["ls", "--installed", "--json"])
            .stderr(Stdio::inherit())
            .output()
            .map_err(unrun)?;
        if !listed.status.success() {
            return Err(format!("mise did not list what it installed ({})", listed.status));
        }
        serde_json::from_slice(&listed.stdout).map_err(|error| format!("mise's list of what it installed is {error}"))
    }

    /// Restarts the daemon listening at `socket` where none of its threads is at work, so that it runs `version`, and
    /// says what came of it.
    async fn restarted(&self, socket: &Path, version: &str) -> String {
        let threads = match Link::connect(socket).await {
            Ok(mut link) => link.list().await.map(|(_, threads)| threads),
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                return format!("No daemon is running; it runs {version} when it next starts.");
            }
            Err(error) => Err(error),
        };
        let threads = match threads {
            Ok(threads) => threads,
            Err(error) => {
                return format!(
                    "The daemon was not restarted, as it could not be asked whether a thread is at work: {}. \
                     lithiumd service restart, once none is, runs {version}.",
                    printable_line(&error.to_string())
                );
            }
        };
        let at_work: Vec<String> = threads
            .iter()
            .filter(|thread| runs(thread.state))
            .map(|thread| match printable_line(&thread.title) {
                title if title.is_empty() => format!("thread {}", thread.id.0),
                title => format!("\"{title}\""),
            })
            .collect();
        if !at_work.is_empty() {
            let count = match at_work.len() {
                1 => "1 thread is".to_owned(),
                count => format!("{count} threads are"),
            };
            return format!(
                "{count} at work: {}. The daemon was not restarted, as a restart ends the turns under way: once none \
                 is at work, lithiumd service restart runs {version}.",
                at_work.join(", ")
            );
        }
        match Command::new(&self.daemon).args(["service", "restart"]).stdin(Stdio::null()).output() {
            Ok(done) if done.status.success() => format!("The daemon was restarted, and runs {version}."),
            Ok(done) => format!(
                "lithiumd service restart said: {}. The daemon runs the version it started with until it is restarted.",
                printable_line(&String::from_utf8_lossy(&done.stderr))
            ),
            Err(error) => format!(
                "Cannot run {}: {error}. The daemon runs the version it started with until it is restarted.",
                self.daemon.display()
            ),
        }
    }
}

/// The newest of a tool's `versions`, which mise lists oldest first.
fn newest(versions: &[Installed]) -> Option<&str> {
    versions.last().map(|installed| installed.version.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestDirectory;
    use lithium_protocol::{ClientMessage, DaemonMessage, SendId, ThreadId, ThreadState};
    use lithiumd::{Agents, Git, LocalSocket, Store, Terminals, TestAgent, serve};
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    fn script(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// An update that installs a newer version restarts the daemon while none of its threads is at work, and leaves
    /// it running while one is, since the restart would end that turn's work.
    #[test]
    fn an_update_restarts_the_daemon_only_while_no_turn_runs() {
        let places = TestDirectory::new("update");
        let (root, socket) = (places.0.clone(), places.socket("lithiumd.sock"));
        let version = |number: u32| root.join("installs/lithium").join(number.to_string());
        let bin = version(1).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("lithium"), "").unwrap();
        let (restarts, installed, next) = (root.join("restarts"), root.join("installed.json"), root.join("next.json"));
        script(&bin.join("lithiumd"), &format!("#!/bin/sh\necho \"$*\" >> '{}'\n", restarts.display()));
        let (installed_at, next_at) = (installed.display(), next.display());
        let upgrade =
            format!("if [ \"$1\" = upgrade ]; then cp '{next_at}' '{installed_at}'; else cat '{installed_at}'; fi");
        script(&root.join("mise"), &format!("#!/bin/sh\n{upgrade}\n"));
        let installs = |newest: u32| {
            let versions: Vec<_> = (1..=newest)
                .map(|number| serde_json::json!({"version": number.to_string(), "install_path": version(number)}))
                .collect();
            serde_json::json!({ "lithium": versions }).to_string()
        };
        let update = Update { mise: root.join("mise"), program: bin.join("lithium"), daemon: bin.join("lithiumd") };
        let restarted = || std::fs::read_to_string(&restarts).unwrap_or_default().lines().count();

        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let store = Store::open(&root.join("home")).unwrap();
        let listening = runtime.block_on(async { LocalSocket::bind(&socket) }).unwrap();
        let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::from_secs(3600))));
        let terminals = Terminals::with_shell(["/bin/false"]);
        runtime.spawn(serve(listening, store, agents, Git::with_settings("/dev/null"), terminals, Vec::new()));
        let folder = root.join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        let mut link = runtime.block_on(Link::connect(&socket)).unwrap();
        let start = ClientMessage::Start {
            agent: None,
            folder: folder.into_os_string().into_string().unwrap(),
            worktree: None,
            first: None,
            send_id: SendId::new().unwrap(),
        };
        let thread = runtime.block_on(async {
            link.tell(&start).await.unwrap();
            loop {
                if let DaemonMessage::Opened { thread } = link.next().await.unwrap() {
                    break thread.id;
                }
            }
        });

        std::fs::write(&installed, installs(1)).unwrap();
        std::fs::write(&next, installs(2)).unwrap();
        runtime.block_on(update.run(&socket)).unwrap();
        assert_eq!(restarted(), 1, "the daemon was not restarted with no turn running");

        let message = ClientMessage::Send {
            thread,
            text: "Say hello.".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            steer: None,
            attachments: Vec::new(),
        };
        runtime.block_on(link.tell(&message)).unwrap();
        runtime.block_on(at_work(&socket, thread));
        std::fs::write(&next, installs(3)).unwrap();
        runtime.block_on(update.run(&socket)).unwrap();
        assert_eq!(restarted(), 1, "the daemon was restarted while a turn ran");
    }

    /// Waits until the daemon at `socket` lists `thread` as working.
    async fn at_work(socket: &Path, thread: ThreadId) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (_, threads) = Link::connect(socket).await.unwrap().list().await.unwrap();
            if threads.iter().any(|listed| listed.id == thread && listed.state == ThreadState::Working) {
                return;
            }
            assert!(Instant::now() < deadline, "the thread did not start working");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
