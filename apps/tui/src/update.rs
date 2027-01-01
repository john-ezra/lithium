//! A restart ends running turns, terminal processes and browser sessions, so it waits on the user's consent.
//! A restart not made is noted in [`RESTART_PENDING`], so that a later update asks again though nothing newer is
//! installed.

use crate::fit::printable_line;
use crate::interface::Interface;
use crate::list::runs;
use lithium_client::data::{Channel, ReleaseAction, ThreadSummary};
use lithium_client::files::write_whole;
use lithium_client::link::{Link, local_release};
use lithium_client::local::{Home, RESTART_PENDING, canonical};
use lithium_client::settings::package_versions;
use lithium_update::{Components, Installer, Version, next_release};
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const HELP: &str = "\
Usage: lithium update [--yes]

Upgrade Lithium from the channel chosen in Settings > Updates (default Stable).
Ask before updating multiple packages or restarting the daemon.
A restart ends running turns, processes in thread terminals and browser sessions.

  --yes  Install and restart if needed without asking";

pub struct Update {
    pub installer: Installer,
    /// Links kept, so that after the upgrade it is the new version's where this program was started through the
    /// installer's link to the newest.
    pub daemon: PathBuf,
    pub state: PathBuf,
    pub consent: Consent,
}

pub enum Consent {
    Given,
    Asked(Box<dyn Fn(&str) -> bool>),
    Withheld,
}

pub fn command(args: &[&str]) -> Result<bool, String> {
    match args.iter().find(|arg| **arg != "--yes") {
        Some(arg) => Err(format!("unexpected argument '{arg}'. The only option is --yes")),
        None => Ok(!args.is_empty()),
    }
}

impl Update {
    pub fn of_this_program(yes: bool) -> Result<Self, String> {
        let unnamed = |error: io::Error| format!("cannot find this program: {error}");
        let program = std::env::current_exe().and_then(canonical).map_err(unnamed)?;
        let daemon = lithium_client::startup::daemon().map_err(unnamed)?;
        let home = Home::of_this_user().map_err(|error| format!("cannot find Lithium's home: {error}"))?;
        let consent = match yes {
            true => Consent::Given,
            false if io::stdin().is_terminal() && io::stdout().is_terminal() => Consent::Asked(Box::new(ask)),
            false => Consent::Withheld,
        };
        let installer = Installer::of(Path::new("mise"), &program)?;
        Ok(Self { installer, daemon, state: home.userdata(), consent })
    }

    pub async fn run(&self, socket: &Path) -> Result<(), String> {
        if let Some(before) = self.installer.components()? {
            return self.update_components(socket, before).await;
        }
        let before = self.installer.version()?;
        let channel = Interface::in_state(&self.state).update_channel();
        // Let the installer resolve its normal stable request, including any configured version pin.
        let after = if channel == Channel::Stable && !before.contains('-') {
            self.installer.upgrade(None)?;
            self.installer.version()?
        } else if let Some(next) = next_release(channel, &before)? {
            self.installer.upgrade(Some(&next))?;
            let selected = self.installer.version()?;
            if selected != next.to_string() {
                return Err(format!("the installer did not select {next}. Check the version pin before restarting"));
            }
            selected
        } else {
            match channel {
                Channel::Stable => println!("Stable does not include this Dev build yet."),
                Channel::Dev => println!("No newer Dev build includes the installed changes yet."),
            }
            before.clone()
        };

        if after != before {
            println!("Lithium is now {after}, from {before}.");
        } else if self.state.join(RESTART_PENDING).exists() || running_older(socket, &after).await {
            println!("The daemon is still waiting to restart on Lithium {after}.");
        } else {
            println!("Keeping Lithium {after}.");
            return Ok(());
        }
        if self.restart(socket, &after).await {
            for (folder, error) in self.installer.remove_unused(true) {
                println!("Cannot remove the older version in {}: {error}.", folder.display());
            }
        }
        Ok(())
    }

    /// A running daemon owns the same checked offer as in Settings, including the snapshot of work
    /// covered by the confirmation. Only an installation with no running daemon updates directly.
    async fn update_components(&self, socket: &Path, before: Components) -> Result<(), String> {
        let status = match local_release(socket, ReleaseAction::Check).await {
            Ok(status) => status,
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                let channel = self.installer.channel(&self.state, &before)?;
                let proposed = self.installer.plan(channel)?;
                let changes = proposed.changes_from(&before)?;
                if changes.is_empty() {
                    println!("No newer compatible packages on {channel:?}.");
                    return Ok(());
                }
                if proposed.channel != channel {
                    return Err("The installer chose another channel. Check again.".into());
                }
                println!("Update on {channel:?}: {}", package_versions(&changes));
                if before.threads != proposed.threads {
                    println!("Conversations with linked machines may need matching protocol updates.");
                }
                if changes.len() > 1 && !self.confirm("Install these packages together?")? {
                    return Ok(());
                }
                self.installer.install(&proposed)?;
                println!("Updated. No daemon was running.");
                return Ok(());
            }
            Err(e) => return Err(printable_line(&e.to_string())),
        };
        if status.installed != before.versions {
            return Err("The daemon uses a different installation. Check your launch path.".into());
        }
        let Some(offer) = status.update else {
            println!("No newer compatible packages on {:?}.", status.channel);
            return Ok(());
        };
        println!("Update on {:?}: {}", status.channel, printable_line(&package_versions(&offer.changes)));
        if !offer.affected.is_empty() {
            println!(
                "Conversations with {} may need matching protocol updates.",
                printable_line(&offer.affected.join(", "))
            );
        }
        if offer.restarts() {
            let turn = if offer.turns == 1 { "turn" } else { "turns" };
            let terminal = if offer.terminals == 1 { "terminal" } else { "terminals" };
            println!(
                "Restarting ends {} active {turn} and all processes in {} {terminal}.",
                offer.turns, offer.terminals
            );
            warn_browsers(offer.browsers);
            for thread in &offer.threads {
                println!("  {}", printable_line(thread));
            }
            if !self.confirm("Install and restart the daemon?")? {
                return Ok(());
            }
        } else if offer.changes.len() > 1 && !self.confirm("Install these packages together?")? {
            return Ok(());
        }
        local_release(socket, offer.install()).await.map_err(|e| printable_line(&e.to_string()))?;
        if offer.restarts() {
            println!("Updated. The daemon now runs {}.", offer.target);
        } else {
            println!("Updated. The daemon kept running.");
        }
        Ok(())
    }

    fn confirm(&self, question: &str) -> Result<bool, String> {
        match &self.consent {
            Consent::Given => Ok(true),
            Consent::Asked(ask) if ask(question) => Ok(true),
            Consent::Asked(_) => {
                println!("No changes made.");
                Ok(false)
            }
            Consent::Withheld => Err("No changes made. Run lithium update --yes to confirm.".into()),
        }
    }

    /// Whether no daemon is left running an older version. The pending restart is noted before asking, so that an
    /// update stopped at the question asks again as one answered no does. The restarted daemon clears the note.
    async fn restart(&self, socket: &Path, version: &str) -> bool {
        let here = Link::connect(socket).await;
        if let Err(error) = &here
            && matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
        {
            println!("No daemon is running. It runs {version} when it next starts.");
            return true;
        }
        if let Err(error) = self.note_restart_pending(version) {
            println!("Cannot note that a restart is due, for lithium update to ask again: {error}.");
        }
        // An app-launched daemon can have a service enabled for its next login. Only the daemon actually running
        // can replace itself, and a manually launched one refuses the check.
        let ask_daemon = match Link::connect_for_machines(socket).await {
            Ok(mut link) => !matches!(link.running_as_service().await, Ok(true)),
            // After an upgrade only release requests may still be understood. Keep the service fallback for
            // older daemons that predate that exchange.
            Err(_) => local_release(socket, ReleaseAction::Status).await.is_ok(),
        };
        let restart = if ask_daemon {
            let status = match local_release(socket, ReleaseAction::Check).await {
                Ok(status) => status,
                Err(error) => {
                    println!("Cannot restart automatically. {}", printable_line(&error.to_string()));
                    return false;
                }
            };
            let Some(plan) = status.update.filter(|plan| plan.target == version) else {
                println!("The daemon did not confirm Lithium {version}. Check the running version and install path.");
                return false;
            };
            println!("{} active turns, {} open terminals.", plan.turns, plan.terminals);
            warn_browsers(plan.browsers);
            for thread in &plan.threads {
                println!("  {}", printable_line(thread));
            }
            Some(plan.install())
        } else {
            match here {
                Err(error) => println!("{}", unnamed(&error)),
                Ok(mut link) => match link.list().await {
                    Ok((_, threads)) => println!("{}", at_work(&threads)),
                    Err(error) => println!("{}", unnamed(&error)),
                },
            }
            None
        };
        println!("Restarting the daemon ends every turn under way and every process in its threads' terminals.");
        let question = format!("Restart the daemon now, so that it runs {version}?");
        match &self.consent {
            Consent::Given => {}
            Consent::Asked(ask) if ask(&question) => {}
            Consent::Asked(_) => {
                println!("The daemon was not restarted. The next lithium update asks again.");
                return false;
            }
            Consent::Withheld => {
                println!("The daemon keeps running until you restart it. Run lithium update --yes to restart now.");
                return false;
            }
        }
        let Some(action) = restart else { return self.restart_service(version) };
        match local_release(socket, action).await {
            Ok(_) => {
                println!("The daemon was restarted, and runs {version}.");
                true
            }
            Err(error) => {
                println!("Cannot confirm the restart. {}", printable_line(&error.to_string()));
                false
            }
        }
    }

    fn restart_service(&self, version: &str) -> bool {
        let still = "The daemon runs the version it started with until it is restarted.";
        match Command::new(&self.daemon).args(["service", "restart"]).stdin(Stdio::null()).output() {
            Ok(done) if done.status.success() => {
                println!("The daemon was restarted, and runs {version}.");
                return true;
            }
            Ok(done) => println!(
                "lithium service restart said: {}. {still}",
                printable_line(&String::from_utf8_lossy(&done.stderr))
            ),
            Err(error) => println!("Cannot run {}: {error}. {still}", self.daemon.display()),
        }
        false
    }

    fn note_restart_pending(&self, version: &str) -> io::Result<()> {
        let incoming = self.state.join(format!(".incoming-{RESTART_PENDING}-{}", std::process::id()));
        write_whole(&self.state, &incoming, &self.state.join(RESTART_PENDING), &format!("{version}\n"))
    }
}

/// Another installer can move the link without leaving a pending restart for us.
async fn running_older(socket: &Path, installed: &str) -> bool {
    let Ok(status) = local_release(socket, ReleaseAction::Status).await else { return false };
    matches!(
        (Version::parse(&status.running), Version::parse(installed)),
        (Ok(running), Ok(installed)) if running < installed
    )
}

fn warn_browsers(count: usize) {
    match count {
        0 => {}
        1 => println!("Restarting closes 1 browser session."),
        n => println!("Restarting closes {n} browser sessions."),
    }
}

fn at_work(threads: &[ThreadSummary]) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestDirectory;
    use lithium_testing::{program, slashed};

    /// Says hello in a protocol no lithium speaks, on a runtime of its own that the test keeps.
    fn answering(socket: &Path) -> tokio::runtime::Runtime {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let listener = runtime.block_on(async { lithiumd::LocalSocket::bind(socket) }).unwrap();
        runtime.spawn(async move {
            while let Ok(mut connection) = listener.accept().await {
                let _ = tokio::io::AsyncWriteExt::write_all(&mut connection, b"{\"protocol\":0}\n").await;
            }
        });
        runtime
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
        let daemon = program(
            &bin,
            "lithiumd",
            &format!("#!/bin/sh\necho \"$*\" >> '{}'\n", slashed(&restarts.display().to_string())),
        );
        let (installed_at, next_at) = (slashed(&installed.display().to_string()), slashed(&next.display().to_string()));
        let upgrade =
            format!("if [ \"$1\" = upgrade ]; then cp '{next_at}' '{installed_at}'; else cat '{installed_at}'; fi");
        let mise = program(&root, "mise", &format!("#!/bin/sh\n{upgrade}\n"));
        let installs = |newest: u32| {
            let versions: Vec<_> = (1..=newest)
                .map(|number| serde_json::json!({"version": number.to_string(), "install_path": version(number)}))
                .collect();
            serde_json::json!({ "lithium": versions }).to_string()
        };
        let state = root.join("state");
        let restarted = || std::fs::read_to_string(&restarts).unwrap_or_default().lines().count();
        let _answering = answering(&socket);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

        std::fs::write(&installed, installs(1)).unwrap();
        std::fs::write(&next, installs(2)).unwrap();
        // Canonical, as this program names itself.
        let installer = Installer::of(&mise, &canonical(bin.join("lithium")).unwrap()).unwrap();
        let mut update = Update { installer, daemon, state, consent: Consent::Withheld };
        runtime.block_on(update.run(&socket)).unwrap();
        update.consent = Consent::Asked(Box::new(|_| false));
        runtime.block_on(update.run(&socket)).unwrap();
        assert_eq!(restarted(), 0, "the daemon was restarted without consent");

        update.consent = Consent::Asked(Box::new(|_| true));
        runtime.block_on(update.run(&socket)).unwrap();
        assert_eq!(restarted(), 1, "the next update did not restart the daemon left running the older version");
    }

    #[test]
    fn an_update_by_the_install_script_removes_an_older_version_only_once_no_daemon_runs_it() {
        let places = TestDirectory::new("update-script");
        let (home, socket) = (canonical(&places.0).unwrap().join("home"), places.socket("lithiumd.sock"));
        let versions = home.join("versions");
        for folder in [versions.join("1/bin"), versions.join("2/bin"), home.join("userdata")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let link = versions.join(lithium_update::CURRENT);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("1", &link).unwrap();
            program(&versions.join("1"), "install.sh", &format!("ln -sfn 2 '{}'\n", link.display()));
        }
        // A junction, as install.ps1 makes, since a link to a folder needs an administrator.
        #[cfg(windows)]
        {
            let junction = |to: &str| {
                let (at, to) = (link.display(), versions.join(to));
                format!("New-Item -ItemType Junction -Path '{at}' -Target '{}' | Out-Null", to.display())
            };
            let made =
                std::process::Command::new("powershell").args(["-NoProfile", "-Command", &junction("1")]).status();
            assert!(made.unwrap().success());
            let moved = format!("[IO.Directory]::Delete('{}')\n{}\n", link.display(), junction("2"));
            std::fs::write(versions.join("1").join(lithium_update::SCRIPT), moved).unwrap();
        }
        let program = link.join("bin/lithium");
        std::fs::write(&program, "").unwrap();
        let installer = Installer::of(Path::new("mise"), &canonical(&program).unwrap()).unwrap();
        let daemon = link.join("bin/lithiumd");
        let update = Update { installer, daemon, state: home.join("userdata"), consent: Consent::Withheld };
        let _answering = answering(&socket);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

        runtime.block_on(update.run(&socket)).unwrap();
        assert!(versions.join("1").is_dir(), "the version a daemon still runs was removed");

        runtime.block_on(update.run(&places.socket("none.sock"))).unwrap();
        assert!(!versions.join("1").exists(), "the older version was kept though no daemon runs");
        assert!(versions.join("2").is_dir(), "the version in use was removed");
        assert!(home.join("userdata").is_dir(), "a folder that is no version's was removed");
    }
}
