mod components;
mod launcher;
mod mise;
mod removal;

pub use components::{Components, channel};
pub use launcher::LauncherEntry;
use lithium_protocol::canonical;
use lithium_protocol::machines::Channel;
pub use removal::{Interface, PROGRAMS, command_folders};
pub use semver::Version;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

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
    // A release check must not pick up extra requests or credentials from a user's curl configuration.
    let response = Command::new("curl")
        .args(["-q", "-fsSL", "--max-time", "30", &url])
        .output()
        .map_err(|error| format!("cannot ask GitHub for releases: {error}"))?;
    if !response.status.success() {
        return Err(format!("cannot read {url} ({})", response.status));
    }
    serde_json::from_slice(&response.stdout).map_err(|error| format!("cannot read GitHub's answer: {error}"))
}

pub fn next_release(channel: Channel, current: &str) -> Result<Option<Version>, String> {
    let current = Version::parse(current).map_err(|error| format!("cannot read the installed version: {error}"))?;
    let candidate = match channel {
        Channel::Dev => {
            let releases: Vec<Release> = github("releases")?;
            releases.iter().filter_map(|release| release.version(channel)).max()
        }
        Channel::Stable => {
            let latest: Release = github("releases/latest")?;
            latest.version(channel)
        }
    };
    let Some(next) = candidate.filter(|v| v > &current) else { return Ok(None) };
    if channel == Channel::Dev && !current.pre.is_empty() {
        return Ok(Some(next));
    }

    // Either channel may lack changes from the other, even at a higher version. After a promotion
    // the stable merge commit and its Dev parent have different IDs but identical source trees.
    let comparison: serde_json::Value = github(&format!("compare/v{current}...v{next}?per_page=1"))?;
    let tree = |path| comparison.pointer(path).and_then(|v| v.as_str()).ok_or("GitHub omitted the commit tree");
    let included = tree("/base_commit/commit/tree/sha")? == tree("/merge_base_commit/commit/tree/sha")?;
    Ok(included.then_some(next))
}

/// What installed this program, and so what fetches a newer one. Nothing records it: it is told from where the
/// program is.
///
/// The install script's sets and mise's packages are each an installation of separate packages, which
/// [`Installer::components`] reads, [`Installer::plan`] finds the next release for, and [`Installer::install`]
/// changes one package at a time. The older combined package gives every program one version, and is upgraded whole.
pub enum Installer {
    /// mise, holding the older combined package as one tool.
    Mise {
        mise: PathBuf,
        /// As mise lists it.
        tool: String,
    },
    /// mise, holding each package as a tool of its own.
    MisePackages {
        mise: PathBuf,
        /// The folder of all that mise installed, where each tool has a folder of its versions.
        installs: PathBuf,
    },
    /// Lithium's own install script.
    Script {
        /// Holds a folder for each version unpacked, and [`CURRENT`].
        versions: PathBuf,
        /// The copy that came with this program's version.
        script: PathBuf,
    },
}

/// The install script's link, in the folder of its versions, to the one in use.
pub const CURRENT: &str = "current";

/// The install script that comes with each version.
pub const SCRIPT: &str = if cfg!(windows) { "install.ps1" } else { "install.sh" };

/// The empty file the install script puts in each set, for the programs started from that set to lock.
const IN_USE: &str = "in-use";

/// The folder the install script makes among the versions while it selects one, which is its lock and no version.
const SWITCHING: &str = ".switching";

#[derive(Deserialize)]
struct InstalledVersion {
    version: String,
    install_path: PathBuf,
    active: Option<bool>,
}

impl Installer {
    /// The installer of the installation that holds `program`, where the place alone tells it, so that no package
    /// manager is run: the install script's, or mise's separate packages. `program` has every link resolved, so that
    /// it lies inside the install that holds it.
    pub fn at(program: &Path) -> Option<Self> {
        Self::placed(Path::new("mise"), program)
    }

    fn placed(mise: &Path, program: &Path) -> Option<Self> {
        if let Some(version) = version_of(program) {
            return Some(Self::Script { versions: version.parent()?.to_owned(), script: version.join(SCRIPT) });
        }
        let installs = mise::installs_of(program)?.to_owned();
        Some(Self::MisePackages { mise: mise.to_owned(), installs })
    }

    /// As [`Installer::at`], and otherwise asks `mise` whether one of its tools holds `program`.
    pub fn of(mise: &Path, program: &Path) -> Result<Self, String> {
        if let Some(placed) = Self::placed(mise, program) {
            return Ok(placed);
        }
        // The folder of all the tool's versions is enough, as an upgrade may have removed the one that held `program`.
        let holds = |version: &InstalledVersion| {
            let folder = |path: &Path| canonical(path).unwrap_or_else(|_| path.to_owned());
            program.starts_with(folder(&version.install_path))
                || version.install_path.parent().is_some_and(|versions| program.starts_with(folder(versions)))
        };
        let tool = installed(mise).and_then(|tools| {
            let held = tools.into_iter().find(|(_, versions)| versions.iter().any(holds));
            held.map(|(tool, _)| tool).ok_or_else(|| "no tool that mise lists as installed holds it".to_owned())
        });
        match tool {
            Ok(tool) => Ok(Self::Mise { mise: mise.to_owned(), tool }),
            Err(why) => Err(format!(
                "Use the package manager or installer that provided {} to update Lithium. The Lithium install script \
                 and mise do not manage this copy ({why}).",
                program.display()
            )),
        }
    }

    /// The selected daemon version. Older installations give every program the same version.
    pub fn version(&self) -> Result<String, String> {
        if let Some(installed) = self.components()? {
            return Ok(installed.daemon().to_owned());
        }
        self.selected()
    }

    /// Names what is selected, and differs whenever that does: the combined package's version, the install script's
    /// set, or the collection each of mise's packages is at.
    pub fn selected(&self) -> Result<String, String> {
        match self {
            Self::Mise { mise, tool } => active(mise, tool).map(|(version, _)| version),
            Self::MisePackages { installs, .. } => mise::selection(installs),
            Self::Script { versions, .. } => set(versions).map(|(name, _)| name),
        }
    }

    /// The selected program of the package `name`.
    pub fn program(&self, name: &str) -> Result<PathBuf, String> {
        let folder = match self {
            Self::Mise { mise, tool } => active(mise, tool)?.1,
            Self::MisePackages { installs, .. } => return mise::program(installs, name),
            Self::Script { versions, .. } => set(versions)?.1,
        };
        Ok(folder.join("bin").join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
    }

    /// Upgrades the combined package whole.
    pub fn upgrade(&self, target: Option<&Version>) -> Result<(), String> {
        let (mut command, by) = match self {
            Self::MisePackages { .. } => return Err("mise holds separate packages. Check for updates again.".into()),
            Self::Mise { mise, tool } => {
                let mut command = Command::new(mise);
                // Asking mise's version service would send it the repository's name, where GitHub answers the same.
                command.env("MISE_FETCH_REMOTE_VERSIONS_CACHE", "0s").env("MISE_USE_VERSIONS_HOST", "false");
                command.env(mise::NO_NEWER_MISE.0, mise::NO_NEWER_MISE.1);
                if let Some(version) = target {
                    command.arg("install").arg(format!("{tool}@{version}")).env("MISE_PRERELEASES", "1");
                } else {
                    command.args(["upgrade", tool]).env("MISE_PRERELEASES", "0");
                }
                (command, "mise")
            }
            Self::Script { versions, script } => {
                let mut command = Command::new(if cfg!(windows) { "powershell" } else { "sh" });
                if cfg!(windows) {
                    command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]);
                }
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

    /// Removes the versions beside the selected one that nothing keeps, and returns those it could not remove, which
    /// the next call tries again. The combined package that mise holds is mise's to remove.
    ///
    /// A set is kept by each program started from it, which holds [`hold_set`]'s lock for as long as it runs. A set
    /// from an installer older than that lock has no file to hold, and neither has any version of the combined
    /// package, one left beside the sets that replaced it included, so their programs cannot say that they run: those
    /// go only where `no_older_daemon`, as a daemon gives its agents its own path for Lithium's tools until it ends.
    ///
    /// mise removes its own packages, and itself keeps a version that a running program was started from.
    pub fn remove_unused(&self, no_older_daemon: bool) -> Vec<(PathBuf, io::Error)> {
        let mut failed = Vec::new();
        let versions = match self {
            Self::Mise { .. } => return failed,
            Self::MisePackages { mise, installs } => return mise::remove_unused(mise, installs),
            Self::Script { versions, .. } => versions,
        };
        // Listed before the link is read, so that a set an installer adds and selects meanwhile is not taken for an
        // older one.
        let Ok(folders) = std::fs::read_dir(versions) else { return failed };
        let folders: Vec<_> = folders.flatten().collect();
        let Some(selected) = selection(versions) else { return failed };
        for folder in folders {
            let path = versions.join(folder.file_name());
            if !folder.file_type().is_ok_and(|kind| kind.is_dir())
                || !canonical(&path).is_ok_and(|path| path != selected)
                || folder.file_name() == SWITCHING
            {
                continue;
            }
            // Held until the folder is gone, so that no program starts from a set that is going.
            let in_use = File::open(path.join(IN_USE));
            let unused = match &in_use {
                Ok(in_use) => in_use.try_lock().is_ok(),
                Err(error) => no_older_daemon && error.kind() == io::ErrorKind::NotFound,
            };
            if unused && let Err(error) = std::fs::remove_dir_all(&path) {
                failed.push((path, error));
            }
        }
        failed
    }
}

/// Where an interface started as `started`, links kept, finds the daemon to start: beside itself, and for one of
/// mise's packages in the daemon's own tool.
pub fn daemon_for(started: &Path) -> PathBuf {
    let beside = started.with_file_name(format!("lithiumd{}", std::env::consts::EXE_SUFFIX));
    if beside.exists() {
        return beside;
    }
    canonical(started).ok().and_then(|program| mise::daemon_beside(&program)).unwrap_or(beside)
}

/// What a person types to manage this installation: `lithium`, which hands the daemon's own commands to it. `lithiumd`
/// takes those itself, for a machine without the terminal interface, where there is no `lithium`.
pub fn command_name() -> &'static str {
    let installer = std::env::current_exe().and_then(canonical).ok().and_then(|program| Installer::at(&program));
    match installer {
        Some(installer) if !installer.program("lithium").is_ok_and(|program| program.is_file()) => "lithiumd",
        // The combined package and a build in the repository have both.
        _ => "lithium",
    }
}

/// Keeps the set this program started from, for as long as what is returned is held: a shared lock on the set's
/// [`IN_USE`] file, which [`Installer::remove_unused`] finds taken. Every program holds it until it ends. The lock
/// ends with the program, and passes neither to the programs it starts nor to one that takes its place. `None` where
/// the program started from no set: a build in its repository, mise's, the combined package's.
#[must_use = "the set is kept only while this is held"]
pub fn hold_set() -> Option<File> {
    hold(&std::env::current_exe().and_then(canonical).ok()?)
}

fn hold(program: &Path) -> Option<File> {
    let in_use = File::open(version_of(program)?.join(IN_USE)).ok()?;
    in_use.lock_shared().ok()?;
    Some(in_use)
}

/// The folder directly inside the install script's versions that holds `program`, which has every link resolved.
fn version_of(program: &Path) -> Option<&Path> {
    // A resolved daemon can be inside the macOS app bundle. Find the version that holds the program
    // without assuming how deep inside that version the executable lives.
    let version = program.ancestors().find(|p| p.parent().is_some_and(|dir| dir.ends_with("versions")))?;
    version.parent()?.join(CURRENT).is_symlink().then_some(version)
}

/// The version of `tool` that mise has active, and its folder.
fn active(mise: &Path, tool: &str) -> Result<(String, PathBuf), String> {
    let versions = installed(mise)?.remove(tool);
    versions
        .into_iter()
        .flatten()
        .rfind(|v| v.active != Some(false))
        .map(|v| (v.version, v.install_path))
        .ok_or_else(|| format!("mise has no active version of {tool}. Nothing was restarted"))
}

/// The install script's selected folder, a set or a version of the combined package, and its name.
pub(crate) fn set(versions: &Path) -> Result<(String, PathBuf), String> {
    selection(versions)
        .and_then(|folder| Some((folder.file_name()?.to_str()?.to_owned(), folder)))
        .ok_or_else(|| format!("{} leads to no version: nothing was restarted", versions.join(CURRENT).display()))
}

/// The folder [`CURRENT`] leads to, where that is a version's, directly inside `versions`.
fn selection(versions: &Path) -> Option<PathBuf> {
    let selected = canonical(versions.join(CURRENT)).ok()?;
    (selected.parent()? == canonical(versions).ok()?).then_some(selected)
}

/// mise lists a tool's versions oldest first.
fn installed(mise: &Path) -> Result<BTreeMap<String, Vec<InstalledVersion>>, String> {
    let unrun = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => "there is no mise on PATH".to_owned(),
        _ => format!("cannot run mise: {error}"),
    };
    let mut list = Command::new(mise);
    list.args(["ls", "--installed", "--json"]).env(mise::NO_NEWER_MISE.0, mise::NO_NEWER_MISE.1);
    // Where it reads the user's own settings and no project's, which may be one mise is not to trust.
    if let Some(home) = lithium_protocol::home().filter(|home| home.is_dir()) {
        list.current_dir(home);
    }
    let listed = list.output().map_err(unrun)?;
    if !listed.status.success() {
        let why = String::from_utf8_lossy(&listed.stderr);
        return Err(format!("mise did not list what it installed ({}): {}", listed.status, why.trim()));
    }
    serde_json::from_slice(&listed.stdout).map_err(|error| format!("mise's list of what it installed is {error}"))
}

// Only `install.sh` makes sets.
#[cfg(all(test, unix))]
mod tests {
    use super::{CURRENT, IN_USE, Installer, SWITCHING, hold};
    use lithium_testing::TestFolder;

    #[test]
    fn a_set_is_removed_only_once_nothing_keeps_it() {
        let folder = TestFolder::new("lithium-sets", 0);
        let versions = folder.path().join("versions");
        let set = |name: &str, lockable: bool| {
            let set = versions.join(name);
            std::fs::create_dir_all(set.join("bin")).unwrap();
            std::fs::write(set.join("components"), "").unwrap();
            if lockable {
                std::fs::write(set.join(IN_USE), "").unwrap();
            }
            set
        };
        let (selected, held, unheld) = (set("set-selected", true), set("set-held", true), set("set-unheld", true));
        let older = set("set-older", false);
        let combined = versions.join("0.28.0");
        std::fs::create_dir_all(combined.join("bin")).unwrap();
        let switching = versions.join(SWITCHING);
        std::fs::create_dir(&switching).unwrap();
        std::os::unix::fs::symlink("set-selected", versions.join(CURRENT)).unwrap();
        let installer = Installer::at(&selected.join("bin/lithium")).unwrap();
        let running = hold(&held.join("bin/lithiumd")).expect("a program started from a set holds it");

        assert!(installer.remove_unused(false).is_empty());
        assert!(!unheld.exists(), "a set that nothing holds was kept");
        assert!(held.is_dir(), "a set was removed while a program started from it runs");
        assert!(older.is_dir(), "a set whose daemon cannot say that it runs was removed though one may run");

        drop(running);
        assert!(installer.remove_unused(false).is_empty());
        assert!(!held.exists(), "a set was kept though the program started from it has ended");
        assert!(older.is_dir(), "a set whose daemon cannot say that it runs was removed though one may run");
        assert!(combined.is_dir(), "the combined package was removed though its daemon may run");

        assert!(installer.remove_unused(true).is_empty());
        assert!(!older.exists(), "a set from an older installer was kept though no older daemon runs");
        assert!(!combined.exists(), "the combined package was kept beside the sets that replaced it");
        assert!(selected.join("components").is_file(), "the selected set was removed");
        assert!(switching.is_dir(), "the install script's lock was removed");
    }
}
