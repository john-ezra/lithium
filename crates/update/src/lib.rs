mod components;
mod launcher;
mod mise;
mod removal;
mod removed;

pub use components::{Components, channel};
pub use launcher::LauncherEntry;
use lithium_protocol::machines::Channel;
use lithium_protocol::{Home, canonical};
pub use removal::{Interface, PROGRAMS, command_folders};
pub use semver::Version;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
/// The Mac app carries one set of the separate packages, and is read and planned for as a set is, but is sealed, so
/// what [`Installer::install`] changes is the whole app, for the one a release holds.
pub enum Installer {
    /// The Mac app that a person drags to their Applications folder, with every package inside it.
    App {
        /// The app's folder, whose [`RESOURCES`] hold what one of the install script's sets holds.
        app: PathBuf,
    },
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

/// The empty file each set has, for the programs started from that set to lock.
const IN_USE: &str = "in-use";

/// Where the Mac app keeps its set, from the app's folder.
const RESOURCES: &str = "Contents/Resources";

/// The folder in Lithium's home where an update sets aside the Mac app it replaced, each in a folder of its own,
/// until no program started from it runs.
const REPLACED: &str = "replaced";

/// The status the install script ends with where the Mac app is to ask its person before a move that ends work.
const ASKS: i32 = 3;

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
    /// manager is run: the install script's, the Mac app, or mise's separate packages. `program` has every link
    /// resolved, so that it lies inside the install that holds it.
    pub fn at(program: &Path) -> Option<Self> {
        Self::placed(Path::new("mise"), program)
    }

    fn placed(mise: &Path, program: &Path) -> Option<Self> {
        if let Some(version) = version_of(program) {
            return Some(Self::Script { versions: version.parent()?.to_owned(), script: version.join(SCRIPT) });
        }
        if let Some(app) = app_of(program) {
            return Some(Self::App { app: app.to_owned() });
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
    /// set, the collection each of mise's packages is at, or the app's own record of what it carries.
    pub fn selected(&self) -> Result<String, String> {
        match self {
            Self::App { app } => {
                let record = app.join(RESOURCES).join(components::RECORD);
                std::fs::read_to_string(&record).map_err(|error| format!("cannot read {}: {error}", record.display()))
            }
            Self::Mise { mise, tool } => active(mise, tool).map(|(version, _)| version),
            Self::MisePackages { installs, .. } => mise::selection(installs),
            Self::Script { versions, .. } => set(versions).map(|(name, _)| name),
        }
    }

    /// The selected program of the package `name`.
    pub fn program(&self, name: &str) -> Result<PathBuf, String> {
        let folder = match self {
            Self::App { app } => app.join(RESOURCES),
            Self::Mise { mise, tool } => active(mise, tool)?.1,
            Self::MisePackages { installs, .. } => return mise::program(installs, name),
            Self::Script { versions, .. } => set(versions)?.1,
        };
        Ok(program_in(&folder, name))
    }

    /// Upgrades the combined package whole.
    pub fn upgrade(&self, target: Option<&Version>) -> Result<(), String> {
        let (mut command, by) = match self {
            Self::App { .. } => return Err("The Lithium app holds separate packages. Check for updates again.".into()),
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
    /// mise removes its own packages, and itself keeps a version that a running program was started from. The app's
    /// older versions are the apps its updates set aside, each kept by its own set.
    pub fn remove_unused(&self, no_older_daemon: bool) -> Vec<(PathBuf, io::Error)> {
        let older = match self {
            Self::Mise { .. } => Vec::new(),
            Self::MisePackages { mise, installs } => return mise::remove_unused(mise, installs),
            Self::App { .. } => Home::of_this_user().map(|home| replaced_apps(home.path())).unwrap_or_default(),
            Self::Script { versions, .. } => older_sets(versions),
        };
        let mut failed = Vec::new();
        for Older { folder, set } in older {
            // Held until the folder is gone, so that no program starts from a set that is going.
            let in_use = File::open(set.join(IN_USE));
            let unused = match &in_use {
                Ok(in_use) => in_use.try_lock().is_ok(),
                Err(error) => no_older_daemon && error.kind() == io::ErrorKind::NotFound,
            };
            if unused && let Err(error) = std::fs::remove_dir_all(&folder) {
                failed.push((folder, error));
            }
        }
        failed
    }

    /// Has the Mac app set up what an installer sets up as it installs, the command a person types and the login
    /// service, by the install script the app carries, which says what is the app's to do. Asked each time the app
    /// opens, as the app can have been moved, and nothing changes where all is in place. Every other owner's
    /// installer has done it.
    ///
    /// Where another owner holds Lithium, the app moves that installation into itself, and nobody is asked unless
    /// the move would end running work. Then nothing changes and what would end comes back, in the words of the copy
    /// that holds it: its first line says what, and each line after names a thread. Once the person has `agreed` to
    /// that, the move is made whatever it ends.
    pub fn set_up(&self, agreed: bool) -> Result<Option<String>, String> {
        let Self::App { app } = self else { return Ok(None) };
        let mut script = app_script(app);
        if agreed {
            script.arg("--migrate");
        }
        let asked = script.stdin(Stdio::null()).output().map_err(|e| format!("Cannot run the installer: {e}"))?;
        if asked.status.code() == Some(ASKS) {
            return Ok(Some(String::from_utf8_lossy(&asked.stdout).trim_end().to_owned()));
        }
        components::answered(asked).map(|_| None)
    }

    /// Whether this is the Mac app, opened where it cannot stay: on its disk image, or in the folder macOS shows a
    /// downloaded app through until Finder has moved it, which is another folder at each start. Both are volumes
    /// that nothing can be written to, and nowhere a person keeps an app is one.
    pub fn misplaced(&self) -> bool {
        #[cfg(target_os = "macos")]
        if let Self::App { app } = self {
            use rustix::fs::{StatVfsMountFlags, statvfs};
            return statvfs(app).is_ok_and(|volume| volume.f_flag.contains(StatVfsMountFlags::RDONLY));
        }
        false
    }
}

/// The install script the Mac app carries, asked as the app: from the folder that holds its programs, by which the
/// script knows the app. It finds Lithium's home as this program does.
pub(crate) fn app_script(app: &Path) -> Command {
    let mut script = Command::new("sh");
    script.current_dir(app.join(RESOURCES)).arg(format!("./{SCRIPT}")).arg("app");
    script
}

/// A version that an update left behind: the folder to remove, and the set in it whose programs keep it.
struct Older {
    folder: PathBuf,
    set: PathBuf,
}

/// The install script's folders beside the selected one.
fn older_sets(versions: &Path) -> Vec<Older> {
    // Listed before the link is read, so that a set an installer adds and selects meanwhile is not taken for an
    // older one.
    let Ok(folders) = std::fs::read_dir(versions) else { return Vec::new() };
    let folders: Vec<_> = folders.flatten().collect();
    let Some(selected) = selection(versions) else { return Vec::new() };
    let older = folders.into_iter().filter(|folder| {
        folder.file_type().is_ok_and(|kind| kind.is_dir())
            && canonical(folder.path()).is_ok_and(|path| path != selected)
            && folder.file_name() != SWITCHING
    });
    older.map(|folder| Older { folder: folder.path(), set: folder.path() }).collect()
}

/// The Mac apps that updates set aside in the home at `home`, each alone in a folder of its own, under the name it
/// had.
fn replaced_apps(home: &Path) -> Vec<Older> {
    let folders = std::fs::read_dir(home.join(REPLACED)).into_iter().flatten().flatten();
    let app = |folder: &Path| std::fs::read_dir(folder).ok()?.flatten().next().map(|app| app.path());
    let older = folders.filter_map(|folder| {
        let app = app(&folder.path())?;
        Some(Older { folder: folder.path(), set: app.join(RESOURCES) })
    });
    older.collect()
}

/// Where an interface started as `started`, links kept, finds the daemon to start: beside itself, in the Mac app that
/// carries both, and for one of mise's packages in the daemon's own tool.
pub fn daemon_for(started: &Path) -> PathBuf {
    let beside = started.with_file_name(format!("lithiumd{}", std::env::consts::EXE_SUFFIX));
    if beside.exists() {
        return beside;
    }
    let elsewhere = |program: PathBuf| match app_of(&program) {
        Some(app) => Some(program_in(&app.join(RESOURCES), PROGRAMS[0])),
        None => mise::daemon_beside(&program),
    };
    canonical(started).ok().and_then(elsewhere).unwrap_or(beside)
}

/// Where a set, or a package unpacked, keeps the program `name`.
pub(crate) fn program_in(folder: &Path, name: &str) -> PathBuf {
    folder.join("bin").join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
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

/// What stopping the daemon for an update or removal would interrupt.
pub fn interrupted_work(turns: usize, terminals: usize, browsers: usize) -> Option<String> {
    let counted = |n: usize, what: &str| match n {
        0 => None,
        1 => Some(format!("1 {what}")),
        n => Some(format!("{n} {what}s")),
    };
    let work = [
        counted(turns, "active turn"),
        counted(terminals, "terminal").map(|terminals| format!("all processes in {terminals}")),
        counted(browsers, "browser session"),
    ];
    let mut work: Vec<String> = work.into_iter().flatten().collect();
    let last = work.pop()?;
    Some(if work.is_empty() { last } else { format!("{} and {last}", work.join(", ")) })
}

/// Keeps the set this program started from, for as long as what is returned is held: a shared lock on the set's
/// [`IN_USE`] file, which [`Installer::remove_unused`] finds taken. Every program holds it until it ends. The lock
/// ends with the program, and passes neither to the programs it starts nor to one that takes its place. The Mac app's
/// programs hold the app's set the same way. `None` where the program started from no set: a build in its repository,
/// mise's, the combined package's.
#[must_use = "the set is kept only while this is held"]
pub fn hold_set() -> Option<File> {
    hold(&std::env::current_exe().and_then(canonical).ok()?)
}

fn hold(program: &Path) -> Option<File> {
    let set = version_of(program).map(Path::to_owned).or_else(|| Some(app_of(program)?.join(RESOURCES)))?;
    let in_use = File::open(set.join(IN_USE)).ok()?;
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

/// The Mac app that holds `program`, which has every link resolved: the nearest app above it that keeps a record of
/// its packages where an app keeps its set. The daemon is in an app of its own inside that one, which keeps none, as
/// does the desktop app's package alone.
fn app_of(program: &Path) -> Option<&Path> {
    let carries = |folder: &&Path| {
        folder.extension().is_some_and(|kind| kind == "app")
            && folder.join(RESOURCES).join(components::RECORD).is_file()
    };
    program.ancestors().skip(1).find(carries)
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
    let mut list = mise::command(mise);
    list.args(["ls", "--installed", "--json"]);
    let listed = mise::run(&mut list)?;
    serde_json::from_str(&listed).map_err(|error| format!("mise's list of what it installed is {error}"))
}

// Only `install.sh` makes sets.
#[cfg(all(test, unix))]
mod tests {
    use super::{CURRENT, IN_USE, Installer, SWITCHING, daemon_for, hold};
    use lithium_protocol::canonical;
    use lithium_testing::TestFolder;
    use std::os::unix::fs::symlink;

    #[test]
    fn the_place_of_a_program_tells_which_installation_owns_it() {
        let folder = TestFolder::new("lithium-owners", 0);
        let root = canonical(folder.path()).unwrap();
        let program = |path: &str| {
            let program = root.join(path);
            std::fs::create_dir_all(program.parent().unwrap()).unwrap();
            std::fs::write(&program, "").unwrap();
            program
        };
        let script = program("home/versions/set-1/bin/lithiumd");
        symlink("set-1", root.join("home/versions").join(CURRENT)).unwrap();
        // mise holds the desktop app's package as an app too, which carries no other package.
        let mise = program("installs/lithium-gui/2026.12.28/Lithium.app/Contents/MacOS/lithium-gui");
        symlink("2026.12.28", root.join("installs/lithium-gui/latest")).unwrap();
        let app = root.join("Applications/Lithium.app");
        let carried = [
            program("Applications/Lithium.app/Contents/MacOS/lithium-gui"),
            program("Applications/Lithium.app/Contents/Resources/bin/lithium"),
            program("Applications/Lithium.app/Contents/Resources/lib/Lithium.app/Contents/MacOS/lithiumd"),
        ];
        program("Applications/Lithium.app/Contents/Resources/components");
        symlink("../lib/Lithium.app/Contents/MacOS/lithiumd", app.join("Contents/Resources/bin/lithiumd")).unwrap();

        for program in &carried {
            assert!(
                matches!(Installer::at(program), Some(Installer::App { app: found }) if found == app),
                "{} was not taken for the app's",
                program.display()
            );
        }
        assert!(matches!(Installer::at(&script), Some(Installer::Script { .. })));
        assert!(matches!(Installer::at(&mise), Some(Installer::MisePackages { .. })));
        assert!(Installer::at(&program("build/target/debug/lithiumd")).is_none());
        assert_eq!(
            canonical(daemon_for(&carried[0])).unwrap(),
            carried[2],
            "the app starts a daemon that is not its own"
        );
    }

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
