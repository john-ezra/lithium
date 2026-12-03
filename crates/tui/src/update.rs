//! A restart ends every turn under way and every process in the threads' terminals, so it waits on the user's consent.
//! A restart not made is noted in [`RESTART_PENDING`], so that a later update asks again though nothing newer is
//! installed.

use crate::drafts::write_whole;
use crate::fit::printable_line;
use crate::link::Link;
use crate::list::runs;
use lithium_protocol::{Home, RESTART_PENDING, started_as};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const SYNOPSIS: &str = "       lithium update [--yes]";

pub const ABOUT: &str = "\
lithium update upgrades Lithium through mise, which installed it, looking afresh for a newer release, and says which
version it is now. Where that installed a newer version, or an update before it left the daemon running an older one,
it names the daemon's threads at work, says that a restart ends their turns and every process in the threads'
terminals, and asks whether to restart the daemon's service, as lithiumd service restart does, so that the daemon runs
the newest. With --yes it restarts without asking, as a script, which has no terminal to ask at, needs it to.";

pub struct Update {
    pub mise: PathBuf,
    /// Every link resolved, so that the path lies inside the mise install that holds it.
    pub program: PathBuf,
    /// Links kept, so that after the upgrade it is the new version's where this program was started through mise's link
    /// to the newest.
    pub daemon: PathBuf,
    pub state: PathBuf,
    pub consent: Consent,
}

pub enum Consent {
    Given,
    Asked(Box<dyn Fn(&str) -> bool>),
    Withheld,
}

#[derive(Deserialize)]
struct Installed {
    version: String,
    install_path: PathBuf,
}

pub fn command(args: impl Iterator<Item = OsString>) -> Result<bool, String> {
    let mut yes = false;
    for arg in args {
        match arg.to_str() {
            Some("--yes") => yes = true,
            _ => return Err(format!("lithium update takes --yes alone, and was given {}", arg.to_string_lossy())),
        }
    }
    Ok(yes)
}

impl Update {
    pub fn of_this_program(yes: bool) -> Result<Self, String> {
        let unnamed = |error: io::Error| format!("cannot find this program: {error}");
        let program = std::env::current_exe().and_then(|program| program.canonicalize()).map_err(unnamed)?;
        let daemon = started_as().map_err(unnamed)?.with_file_name("lithiumd");
        let home = Home::of_this_user().map_err(|error| format!("cannot find Lithium's home: {error}"))?;
        let consent = match yes {
            true => Consent::Given,
            false if io::stdin().is_terminal() && io::stdout().is_terminal() => Consent::Asked(Box::new(ask)),
            false => Consent::Withheld,
        };
        Ok(Self { mise: PathBuf::from("mise"), program, daemon, state: home.userdata(), consent })
    }

    pub async fn run(&self, socket: &Path) -> Result<(), String> {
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
        if after != before {
            println!("Lithium is now {after}, from {before}.");
        } else if self.state.join(RESTART_PENDING).exists() {
            println!("Lithium is already the newest, {after}, which the daemon does not run yet.");
        } else {
            println!("Lithium is already the newest, {after}.");
            return Ok(());
        }
        self.restart(socket, &after).await;
        Ok(())
    }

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

    /// The pending restart is noted before asking, so that an update stopped at the question asks again as one answered
    /// no does. The restarted daemon clears the note.
    async fn restart(&self, socket: &Path, version: &str) {
        match Link::connect(socket).await {
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                println!("No daemon is running; it runs {version} when it next starts.");
                return;
            }
            Err(error) => println!("{}", unnamed(&error)),
            Ok(mut link) => match link.list().await {
                Ok((_, threads)) => println!("{}", at_work(&threads)),
                Err(error) => println!("{}", unnamed(&error)),
            },
        }
        if let Err(error) = self.note_restart_pending(version) {
            println!("Cannot note that a restart is due, for lithium update to ask again: {error}.");
        }
        println!("Restarting the daemon ends every turn under way and every process in its threads' terminals.");
        let question = format!("Restart the daemon now, so that it runs {version}?");
        match &self.consent {
            Consent::Given => self.restart_service(version),
            Consent::Asked(ask) if ask(&question) => self.restart_service(version),
            Consent::Asked(_) => println!("The daemon was not restarted: the next lithium update asks again."),
            Consent::Withheld => println!(
                "Not a terminal, so the daemon keeps running the version it started with: lithium update --yes \
                 restarts it now, as lithiumd service restart does."
            ),
        }
    }

    fn restart_service(&self, version: &str) {
        let still = "The daemon runs the version it started with until it is restarted.";
        match Command::new(&self.daemon).args(["service", "restart"]).stdin(Stdio::null()).output() {
            Ok(done) if done.status.success() => println!("The daemon was restarted, and runs {version}."),
            Ok(done) => println!(
                "lithiumd service restart said: {}. {still}",
                printable_line(&String::from_utf8_lossy(&done.stderr))
            ),
            Err(error) => println!("Cannot run {}: {error}. {still}", self.daemon.display()),
        }
    }

    fn note_restart_pending(&self, version: &str) -> io::Result<()> {
        let incoming = self.state.join(format!(".incoming-{RESTART_PENDING}-{}", std::process::id()));
        write_whole(&self.state, &incoming, &self.state.join(RESTART_PENDING), &format!("{version}\n"))
    }
}

fn at_work(threads: &[lithium_protocol::ThreadSummary]) -> String {
    let at_work: Vec<String> = threads
        .iter()
        .filter(|thread| runs(thread.state))
        .map(|thread| match printable_line(&thread.title) {
            title if title.is_empty() => format!("thread {}", thread.id.0),
            title => format!("\"{title}\""),
        })
        .collect();
    match at_work.len() {
        0 => "No thread of the daemon's is at work.".to_owned(),
        1 => format!("1 thread is at work: {}.", at_work[0]),
        count => format!("{count} threads are at work: {}.", at_work.join(", ")),
    }
}

fn unnamed(error: &io::Error) -> String {
    format!(
        "The daemon's threads at work cannot be named, as it could not be asked: {}.",
        printable_line(&error.to_string())
    )
}

fn ask(question: &str) -> bool {
    print!("{question} [Y/n] ");
    let _ = io::stdout().flush();
    let mut answer = String::new();
    match io::stdin().lock().read_line(&mut answer) {
        Ok(0) | Err(_) => {
            println!();
            false
        }
        Ok(_) => matches!(answer.trim().to_lowercase().as_str(), "" | "y" | "yes"),
    }
}

/// mise lists versions oldest first.
fn newest(versions: &[Installed]) -> Option<&str> {
    versions.last().map(|installed| installed.version.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestDirectory;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    fn script(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn an_update_restarts_the_daemon_only_with_consent_and_asks_again_until_it_does() {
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
        let mut update = Update { mise, program, daemon, state, consent: Consent::Withheld };
        let restarted = || std::fs::read_to_string(&restarts).unwrap_or_default().lines().count();
        let listener = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            for mut connection in listener.incoming().flatten() {
                let _ = connection.write_all(b"{\"protocol\":0}\n");
            }
        });
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

        std::fs::write(&installed, installs(1)).unwrap();
        std::fs::write(&next, installs(2)).unwrap();
        runtime.block_on(update.run(&socket)).unwrap();
        update.consent = Consent::Asked(Box::new(|_| false));
        runtime.block_on(update.run(&socket)).unwrap();
        assert_eq!(restarted(), 0, "the daemon was restarted without consent");

        update.consent = Consent::Asked(Box::new(|_| true));
        runtime.block_on(update.run(&socket)).unwrap();
        assert_eq!(restarted(), 1, "the next update did not restart the daemon left running the older version");
    }
}
