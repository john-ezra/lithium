//! A restart ends every turn under way and every process in the threads' terminals, so it waits on the user's consent.
//! A restart not made is noted in [`RESTART_PENDING`], so that a later update asks again though nothing newer is
//! installed.

use crate::fit::printable_line;
use crate::interface::Interface;
use crate::list::runs;
use lithium_client::data::ThreadSummary;
use lithium_client::files::write_whole;
use lithium_client::link::Link;
use lithium_client::local::{Home, RESTART_PENDING, started_as};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const SYNOPSIS: &str = "       lithium update [--yes]";

pub const ABOUT: &str = "\
lithium update upgrades Lithium through what installed it, its install script or mise, looking on the channel
chosen in Settings > General (Stable by default). Returning to Stable waits until it includes the installed Dev build.
When the daemon needs a restart it names the threads at work and asks first. Restarting ends their turns and every
process in the threads' terminals. Use --yes to restart without asking, including from a script without a terminal.
After that restart, or where no daemon is running, the older versions the install script unpacked are removed.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    #[default]
    Stable,
    Dev,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

impl Release {
    fn version(&self, channel: Channel) -> Option<Version> {
        let version = Version::parse(self.tag_name.strip_prefix('v')?).ok()?;
        let matches = match channel {
            Channel::Stable => !self.prerelease && version.pre.is_empty(),
            Channel::Dev => {
                self.prerelease && version.pre.strip_prefix("build.").is_some_and(|n| n.parse::<u64>().is_ok())
            }
        };
        (!self.draft && matches && version.build.is_empty()).then_some(version)
    }
}

fn github<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> {
    let url = format!("https://api.github.com/repos/john-ezra/lithium/{path}");
    let response = Command::new("curl")
        .args(["-fsSL", &url])
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("cannot ask GitHub for releases: {error}"))?;
    if !response.status.success() {
        return Err(format!("cannot read {url} ({})", response.status));
    }
    serde_json::from_slice(&response.stdout).map_err(|error| format!("cannot read GitHub's answer: {error}"))
}

impl Channel {
    fn next(self, current: &str) -> Result<Option<Version>, String> {
        let current = Version::parse(current).map_err(|error| format!("cannot read the installed version: {error}"))?;
        let candidate = match self {
            Self::Dev => {
                let releases: Vec<Release> = github("releases")?;
                releases.iter().filter_map(|release| release.version(self)).max()
            }
            Self::Stable => {
                let latest: Release = github("releases/latest")?;
                latest.version(self)
            }
        };
        let Some(next) = candidate.filter(|v| v > &current) else { return Ok(None) };
        if self == Self::Dev && !current.pre.is_empty() {
            return Ok(Some(next));
        }

        // Either channel may lack changes from the other, even at a higher version. After a promotion
        // the stable merge commit and its Dev parent have different IDs but identical source trees.
        let comparison: serde_json::Value = github(&format!("compare/v{current}...v{next}?per_page=1"))?;
        let tree = |path| comparison.pointer(path).and_then(|v| v.as_str()).ok_or("GitHub omitted the commit tree");
        let included = tree("/base_commit/commit/tree/sha")? == tree("/merge_base_commit/commit/tree/sha")?;
        Ok(included.then_some(next))
    }
}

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

/// What installed this program, and so what fetches a newer one.
pub enum Installer {
    Mise {
        mise: PathBuf,
        /// As mise lists it.
        tool: String,
    },
    /// Lithium's own install.sh.
    Script {
        /// Holds a folder for each version unpacked, and [`CURRENT`].
        versions: PathBuf,
        /// The copy that came with this program's version.
        script: PathBuf,
    },
}

/// install.sh's link, in the folder of its versions, to the one in use.
const CURRENT: &str = "current";

#[derive(Deserialize)]
struct InstalledVersion {
    version: String,
    install_path: PathBuf,
    active: Option<bool>,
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
        let installer = Installer::of(Path::new("mise"), &program)?;
        Ok(Self { installer, daemon, state: home.userdata(), consent })
    }

    pub async fn run(&self, socket: &Path) -> Result<(), String> {
        let before = self.installer.version()?;
        let channel = Interface::in_state(&self.state).update_channel();
        // Let the installer resolve its normal stable request, including any configured version pin.
        let after = if channel == Channel::Stable && !before.contains('-') {
            self.installer.upgrade(None)?;
            self.installer.version()?
        } else if let Some(next) = channel.next(&before)? {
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
        } else if self.state.join(RESTART_PENDING).exists() {
            println!("The daemon is still waiting to restart on Lithium {after}.");
        } else {
            println!("Keeping Lithium {after}.");
            return Ok(());
        }
        if before.contains('-') || after.contains('-') || before.split('.').nth(1) != after.split('.').nth(1) {
            println!("Update linked machines together. Different protocol versions cannot work together.");
        }
        if self.restart(socket, &after).await {
            self.installer.remove_older();
        }
        Ok(())
    }

    /// Whether no daemon is left running an older version. The pending restart is noted before asking, so that an
    /// update stopped at the question asks again as one answered no does. The restarted daemon clears the note.
    async fn restart(&self, socket: &Path, version: &str) -> bool {
        match Link::connect(socket).await {
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                println!("No daemon is running; it runs {version} when it next starts.");
                return true;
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
            Consent::Given => return self.restart_service(version),
            Consent::Asked(ask) if ask(&question) => return self.restart_service(version),
            Consent::Asked(_) => println!("The daemon was not restarted: the next lithium update asks again."),
            Consent::Withheld => println!(
                "Not a terminal, so the daemon keeps running the version it started with: lithium update --yes \
                 restarts it now, as lithiumd service restart does."
            ),
        }
        false
    }

    fn restart_service(&self, version: &str) -> bool {
        let still = "The daemon runs the version it started with until it is restarted.";
        match Command::new(&self.daemon).args(["service", "restart"]).stdin(Stdio::null()).output() {
            Ok(done) if done.status.success() => {
                println!("The daemon was restarted, and runs {version}.");
                return true;
            }
            Ok(done) => println!(
                "lithiumd service restart said: {}. {still}",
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

impl Installer {
    /// `program` with every link resolved, so that it lies inside the install that holds it.
    pub fn of(mise: &Path, program: &Path) -> Result<Self, String> {
        if let Some(version) = program.parent().and_then(Path::parent)
            && let Some(versions) = version.parent()
            && versions.join(CURRENT).is_symlink()
        {
            return Ok(Self::Script { versions: versions.to_owned(), script: version.join("install.sh") });
        }
        let holds = |version: &InstalledVersion| {
            let folder = version.install_path.canonicalize().unwrap_or_else(|_| version.install_path.clone());
            program.starts_with(folder)
        };
        let tool = installed(mise).and_then(|tools| {
            let held = tools.into_iter().find(|(_, versions)| versions.iter().any(holds));
            held.map(|(tool, _)| tool).ok_or_else(|| "no tool that mise lists as installed holds it".to_owned())
        });
        match tool {
            Ok(tool) => Ok(Self::Mise { mise: mise.to_owned(), tool }),
            Err(why) => Err(format!(
                "this Lithium, {}, was installed neither by its install script nor through mise ({why}), so it is \
                 updated however it was installed",
                program.display()
            )),
        }
    }

    /// The version selected by the installer.
    fn version(&self) -> Result<String, String> {
        match self {
            Self::Mise { mise, tool } => {
                let versions = installed(mise)?.remove(tool);
                versions
                    .into_iter()
                    .flatten()
                    .rfind(|v| v.active != Some(false))
                    .map(|v| v.version)
                    .ok_or_else(|| format!("mise has no active version of {tool}. Nothing was restarted"))
            }
            Self::Script { versions, .. } => {
                in_use(versions).and_then(|folder| Some(folder.file_name()?.to_str()?.to_owned())).ok_or_else(|| {
                    format!("{} leads to no version: nothing was restarted", versions.join(CURRENT).display())
                })
            }
        }
    }

    fn upgrade(&self, target: Option<&Version>) -> Result<(), String> {
        let (mut command, by) = match self {
            Self::Mise { mise, tool } => {
                let mut command = Command::new(mise);
                command.env("MISE_FETCH_REMOTE_VERSIONS_CACHE", "0s");
                if let Some(version) = target {
                    command.arg("install").arg(format!("{tool}@{version}")).env("MISE_PRERELEASES", "1");
                } else {
                    command.args(["upgrade", tool]).env("MISE_PRERELEASES", "0");
                }
                (command, "mise")
            }
            Self::Script { versions, script } => {
                let mut command = Command::new("sh");
                command.arg(script).arg("upgrade");
                if let Some(version) = target {
                    command.env("LITHIUM_VERSION", version.to_string());
                }
                // The home these versions are in, whatever this shell names as Lithium's.
                if let Some(home) = versions.parent() {
                    command.env("LITHIUM_HOME", home);
                }
                (command, "the install script")
            }
        };
        let upgraded = command.status().map_err(|error| format!("cannot run {by}: {error}"))?;
        match upgraded.success() {
            true => Ok(()),
            false => Err(format!("{by} did not upgrade Lithium ({upgraded}), so nothing was restarted")),
        }
    }

    /// For once no daemon runs an older version: one that does goes on finding its parts in that version's folder.
    /// What mise installed is mise's to remove.
    fn remove_older(&self) {
        let Self::Script { versions, .. } = self else { return };
        let Some(in_use) = in_use(versions) else { return };
        let Ok(folders) = std::fs::read_dir(versions) else { return };
        for folder in folders.flatten() {
            let path = versions.join(folder.file_name());
            if folder.file_type().is_ok_and(|kind| kind.is_dir())
                && path.canonicalize().is_ok_and(|path| path != in_use)
                && let Err(error) = std::fs::remove_dir_all(&path)
            {
                println!("Cannot remove the older version in {}: {error}.", path.display());
            }
        }
    }
}

/// The folder [`CURRENT`] leads to, where that is a version's, directly inside `versions`.
fn in_use(versions: &Path) -> Option<PathBuf> {
    let in_use = versions.join(CURRENT).canonicalize().ok()?;
    (in_use.parent()? == versions.canonicalize().ok()?).then_some(in_use)
}

/// mise lists a tool's versions oldest first.
fn installed(mise: &Path) -> Result<BTreeMap<String, Vec<InstalledVersion>>, String> {
    let unrun = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => "there is no mise on PATH".to_owned(),
        _ => format!("cannot run mise: {error}"),
    };
    let listed = Command::new(mise).args(["ls", "--installed", "--json"]).stderr(Stdio::inherit()).output();
    let listed = listed.map_err(unrun)?;
    if !listed.status.success() {
        return Err(format!("mise did not list what it installed ({})", listed.status));
    }
    serde_json::from_slice(&listed.stdout).map_err(|error| format!("mise's list of what it installed is {error}"))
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
        let (daemon, state) = (bin.join("lithiumd"), root.join("state"));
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
        let installer = Installer::of(&root.join("mise"), &bin.join("lithium")).unwrap();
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
        let (home, socket) = (places.0.canonicalize().unwrap().join("home"), places.socket("lithiumd.sock"));
        let versions = home.join("versions");
        for folder in [versions.join("1/bin"), versions.join("2/bin"), home.join("userdata")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::os::unix::fs::symlink("1", versions.join(CURRENT)).unwrap();
        script(&versions.join("1/install.sh"), &format!("ln -sfn 2 '{}'\n", versions.join(CURRENT).display()));
        let installer = Installer::of(Path::new("mise"), &versions.join("1/bin/lithium")).unwrap();
        let daemon = versions.join(CURRENT).join("bin/lithiumd");
        let update = Update { installer, daemon, state: home.join("userdata"), consent: Consent::Withheld };
        let listener = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            for mut connection in listener.incoming().flatten() {
                let _ = connection.write_all(b"{\"protocol\":0}\n");
            }
        });
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

        runtime.block_on(update.run(&socket)).unwrap();
        assert!(versions.join("1").is_dir(), "the version a daemon still runs was removed");

        runtime.block_on(update.run(&places.socket("none.sock"))).unwrap();
        assert!(!versions.join("1").exists(), "the older version was kept though no daemon runs");
        assert!(versions.join("2").is_dir(), "the version in use was removed");
        assert!(home.join("userdata").is_dir(), "a folder that is no version's was removed");
    }
}
