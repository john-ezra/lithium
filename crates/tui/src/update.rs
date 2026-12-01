//! `lithium update`: upgrades Lithium through the mise that installed it, as `mise upgrade` does, and then restarts
//! the daemon's service, as `lithiumd service restart` does, where the upgrade installed a newer version and none of
//! the daemon's threads is at work, since a restart ends every running turn. A daemon it leaves running an older
//! version, as where a thread was at work, it notes in the state directory's [`RESTART_PENDING`], as T3 Code's update
//! notes a restart it put off, so that a later update restarts it though nothing newer is installed then.

use crate::drafts::write_whole;
use crate::fit::printable_line;
use crate::link::Link;
use crate::list::runs;
use lithium_protocol::{Home, RESTART_PENDING, started_as};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const SYNOPSIS: &str = "       lithium update";

pub const ABOUT: &str = "\
lithium update upgrades Lithium through mise, which installed it, looking afresh for a newer release, and says which
version it is now. Where that installed a newer version, or an update before it left the daemon running an older one,
it restarts the daemon's service, as lithiumd service restart does, so that the daemon runs the newest, unless a
thread of the daemon's is at work, whose turn a restart would end: it then names them, and lithium update, once they
are done, restarts it.";

/// What `lithium update` runs, and the program it updates.
pub struct Update {
    /// The `mise` it asks and runs.
    pub mise: PathBuf,
    /// This program, with every link in its path resolved, which a version of the tool to upgrade holds.
    pub program: PathBuf,
    /// The `lithiumd` beside this program as it was started, links and all, which once the upgrade is done is the
    /// new version's where it was started through mise's link for the newest version.
    pub daemon: PathBuf,
    /// Lithium's state directory, where it notes that the daemon runs an older version than is installed.
    pub state: PathBuf,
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
    /// This program's, with the `mise` on `PATH`, and this user's state directory.
    pub fn of_this_program() -> Result<Self, String> {
        let unnamed = |error: io::Error| format!("cannot find this program: {error}");
        let program = std::env::current_exe().and_then(|program| program.canonicalize()).map_err(unnamed)?;
        let daemon = started_as().map_err(unnamed)?.with_file_name("lithiumd");
        let home = Home::of_this_user().map_err(|error| format!("cannot find Lithium's home: {error}"))?;
        Ok(Self { mise: PathBuf::from("mise"), program, daemon, state: home.userdata() })
    }

    /// Upgrades the tool that holds this program, and restarts the daemon listening at `socket` where that installed a
    /// newer version, or the daemon was left running an older one, and none of its threads is at work. Returns what it
    /// says of that, or why it changed nothing, or, where mise failed, why the upgrade did not happen.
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
        let said = if after == before {
            if !self.state.join(RESTART_PENDING).exists() {
                return Ok(format!("Lithium is already the newest, {after}."));
            }
            format!("Lithium is already the newest, {after}, which the daemon does not run yet.")
        } else {
            format!("Lithium is now {after}, from {before}.")
        };
        Ok(format!("{said}\n{}", self.restarted(socket, &after).await))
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
    /// says what came of it, noting where it leaves the daemon running an older version.
    async fn restarted(&self, socket: &Path, version: &str) -> String {
        match self.restart(socket, version).await {
            Left::Newest(said) => said,
            Left::Older(said) => match self.note_restart_pending(version) {
                Ok(()) => said,
                Err(error) => format!("{said} Cannot note that a restart is due, for lithium update to make: {error}."),
            },
        }
    }

    /// Notes in the state directory that the daemon runs a version older than `version`, which is installed.
    fn note_restart_pending(&self, version: &str) -> io::Result<()> {
        let incoming = self.state.join(format!(".incoming-{RESTART_PENDING}-{}", std::process::id()));
        write_whole(&self.state, &incoming, &self.state.join(RESTART_PENDING), &format!("{version}\n"))
    }

    /// Restarts the daemon listening at `socket` where none of its threads is at work, and says whether it is left
    /// running an older version than `version`, and what came of it.
    async fn restart(&self, socket: &Path, version: &str) -> Left {
        let threads = match Link::connect(socket).await {
            Ok(mut link) => link.list().await.map(|(_, threads)| threads),
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                return Left::Newest(format!("No daemon is running; it runs {version} when it next starts."));
            }
            Err(error) => Err(error),
        };
        let threads = match threads {
            Ok(threads) => threads,
            Err(error) => {
                return Left::Older(format!(
                    "The daemon was not restarted, as it could not be asked whether a thread is at work: {}. \
                     lithium update, once none is, restarts it to run {version}, as lithiumd service restart does now.",
                    printable_line(&error.to_string())
                ));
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
            return Left::Older(format!(
                "{count} at work: {}. The daemon was not restarted, as a restart ends the turns under way: \
                 lithium update, once none is at work, restarts it to run {version}, as lithiumd service restart does \
                 now.",
                at_work.join(", ")
            ));
        }
        let still = "The daemon runs the version it started with until it is restarted.";
        match Command::new(&self.daemon).args(["service", "restart"]).stdin(Stdio::null()).output() {
            Ok(done) if done.status.success() => Left::Newest(format!("The daemon was restarted, and runs {version}.")),
            Ok(done) => Left::Older(format!(
                "lithiumd service restart said: {}. {still}",
                printable_line(&String::from_utf8_lossy(&done.stderr))
            )),
            Err(error) => Left::Older(format!("Cannot run {}: {error}. {still}", self.daemon.display())),
        }
    }
}

/// What a restart left the daemon running, with what is said of it.
enum Left {
    /// The newest version installed, or nothing, so that the daemon's next start runs the newest.
    Newest(String),
    /// A version older than the newest installed.
    Older(String),
}

/// The newest of a tool's `versions`, which mise lists oldest first.
fn newest(versions: &[Installed]) -> Option<&str> {
    versions.last().map(|installed| installed.version.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestDirectory;
    use lithium_protocol::{ClientMessage, DaemonMessage, SendId, ThreadId};
    use lithiumd::{Agents, Git, LocalSocket, Store, Terminals, TestAgent, serve};
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    fn script(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// An update that installs a newer version restarts the daemon while none of its threads is at work, and leaves
    /// it running while one is, since the restart would end that turn's work; and the next update, once none is,
    /// restarts it though it installs nothing, so that the daemon is not left running the older version.
    #[test]
    fn an_update_restarts_the_daemon_only_while_no_turn_runs_and_once_none_does() {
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
        let (mise, program, daemon, state) =
            (root.join("mise"), bin.join("lithium"), bin.join("lithiumd"), root.join("state"));
        let update = Update { mise, program, daemon, state };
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
        runtime.block_on(standing(&socket, thread, true));
        std::fs::write(&next, installs(3)).unwrap();
        runtime.block_on(update.run(&socket)).unwrap();
        assert_eq!(restarted(), 1, "the daemon was restarted while a turn ran");

        runtime.block_on(async {
            let opened = Link::connect(&socket).await.unwrap().open(thread).await.unwrap();
            // A turn being given its message has it still waiting.
            let turn = opened.running_turn.or(opened.next_waiting().map(|waiting| waiting.id)).unwrap();
            link.tell(&ClientMessage::Interrupt { thread, turn }).await.unwrap();
            standing(&socket, thread, false).await;
        });
        runtime.block_on(update.run(&socket)).unwrap();
        assert_eq!(restarted(), 2, "the daemon was left running the older version once no turn ran");
    }

    /// Waits until the daemon at `socket` lists `thread` as at work, or as not, as `working` says.
    async fn standing(socket: &Path, thread: ThreadId, working: bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (_, threads) = Link::connect(socket).await.unwrap().list().await.unwrap();
            if threads.iter().any(|listed| listed.id == thread && runs(listed.state) == working) {
                return;
            }
            assert!(Instant::now() < deadline, "the thread did not come to stand as asked");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
