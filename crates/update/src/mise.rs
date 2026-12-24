//! mise as the owner of Lithium's separate packages. Each package is a mise tool of its own, named for its program
//! and holding that package unpacked, one folder for each collection it was installed from:
//!
//! ```text
//! <installs>/lithiumd/<collection date>/bin/lithiumd
//! <installs>/lithiumd/latest             mise's link to the highest date installed
//! <installs>/lithium/...
//! <installs>/lithium-gui/...
//! ```
//!
//! What a tool's `latest` leads to is the package in use: mise puts it on `PATH`, and the login service and the
//! launcher start programs through it. Nothing here reads mise's configuration or writes it: the install script
//! that came with the daemon knows how the tools are declared there, and is asked which channel they are declared
//! on, to declare them on another, and to take them back.

use crate::{Components, Interface, PROGRAMS, SCRIPT, components};
use lithium_protocol::canonical;
use lithium_protocol::machines::{Channel, PackageVersion};
use serde::Deserialize;
use std::env::consts::EXE_SUFFIX;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const LATEST: &str = "latest";

/// Given to every run of mise, which otherwise asks its own project whether a newer mise is out.
pub(crate) const NO_NEWER_MISE: (&str, &str) = ("MISE_DISABLE_UPDATE_WARNING", "1");

/// The folder of mise's installs that holds `program` in a version of the tool named for it. `program` has every
/// link resolved.
pub(crate) fn installs_of(program: &Path) -> Option<&Path> {
    let name = program.file_stem()?;
    if !PROGRAMS.iter().any(|package| name == *package) {
        return None;
    }
    // The macOS daemon is inside an app within its version, so the depth is not assumed.
    let tool = program
        .ancestors()
        .skip(1)
        .find(|folder| folder.file_name() == Some(name) && folder.join(LATEST).is_symlink())?;
    tool.parent()
}

/// A package in use, as its own program tells it.
struct Held {
    name: &'static str,
    version: String,
    threads: u32,
    machines: u32,
    /// Of the version `latest` leads to, which mise names for the collection's date.
    folder: PathBuf,
}

impl Held {
    /// mise's version is the collection's tag without its channel, which both channels share. The package's own
    /// version says which channel built it.
    fn tag(&self) -> Result<String, String> {
        let date = self.folder.file_name().and_then(|date| date.to_str()).ok_or("Cannot read mise's version")?;
        Ok(format!("{}-{date}", channel_name(components::channel_of(&self.version)?)))
    }
}

fn channel_name(channel: Channel) -> &'static str {
    match channel {
        Channel::Stable => "stable",
        Channel::Dev => "dev",
    }
}

fn program_in(folder: &Path, name: &str) -> PathBuf {
    folder.join("bin").join(format!("{name}{EXE_SUFFIX}"))
}

/// The version of `tool` that mise's link leads to, where that is directly inside the tool's folder.
fn selected(installs: &Path, tool: &str) -> Option<PathBuf> {
    let folder = installs.join(tool);
    let selected = canonical(folder.join(LATEST)).ok()?;
    (selected.parent()? == canonical(folder).ok()?).then_some(selected)
}

/// Each tool counts only where its selected program says it is that package, so a tool of another's that shares a
/// name is left alone.
fn held(installs: &Path) -> Result<Vec<Held>, String> {
    let mut packages = Vec::new();
    for name in PROGRAMS {
        let Some(folder) = selected(installs, name) else { continue };
        let program = program_in(&folder, name);
        let answered = match Command::new(&program).arg("--package-info").stdin(Stdio::null()).output() {
            Ok(answered) => answered,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("Cannot run {}: {error}", program.display())),
        };
        let info = String::from_utf8_lossy(&answered.stdout);
        let fields = info.split_ascii_whitespace().collect::<Vec<_>>();
        match fields[..] {
            [package, version, threads, machines] if answered.status.success() && package == name => {
                let threads = threads.parse().map_err(|_| format!("Invalid thread protocol for {name}"))?;
                let machines = machines.parse().map_err(|_| format!("Invalid machines protocol for {name}"))?;
                packages.push(Held { name, version: version.to_owned(), threads, machines, folder });
            }
            [package, ..] if answered.status.success() && package != name => {}
            _ => return Err(format!("Cannot read the installed version of {}", program.display())),
        }
    }
    if packages.first().is_none_or(|package| package.name != "lithiumd") {
        return Err("The daemon is missing from the installation".into());
    }
    Ok(packages)
}

pub(crate) fn installed(installs: &Path) -> Result<Components, String> {
    let held = held(installs)?;
    let versions = held.iter().map(|p| PackageVersion { name: p.name.into(), version: p.version.clone() }).collect();
    Components::held(versions, held[0].threads, held[0].machines)
}

/// The install script that came with the daemon in use, asked about the channel mise's configuration declares.
fn channel_command(installs: &Path) -> Option<Command> {
    let mut command = Command::new("sh");
    command.arg(selected(installs, PROGRAMS[0])?.join(SCRIPT)).args(["channel", "--mise"]).stdin(Stdio::null());
    Some(command)
}

/// The channel mise's configuration declares the daemon's tool on. `None` where the script reads none there: the
/// tools are declared outside the person's own configuration, or mise cannot be run.
pub(crate) fn channel(installs: &Path) -> Option<Channel> {
    match components::run(&mut channel_command(installs)?).ok()?.trim() {
        "stable" => Some(Channel::Stable),
        "dev" => Some(Channel::Dev),
        _ => None,
    }
}

/// Has the install script declare each of Lithium's tools on `channel`, which changes no package: each stays
/// until that channel has a release that comes after it.
pub(crate) fn follow(installs: &Path, channel: Channel) -> Result<(), String> {
    let mut declare = channel_command(installs).ok_or("The daemon is missing from the installation")?;
    let declared = components::run(declare.arg(format!("--{}", channel_name(channel))))?;
    match declared.trim() == channel_name(channel) {
        true => Ok(()),
        false => Err("mise's configuration still declares the other channel. Check mise's configuration.".into()),
    }
}

/// Each tool's collection, which changes whenever what is selected does.
pub(crate) fn selection(installs: &Path) -> Result<String, String> {
    let selected = PROGRAMS.iter().filter_map(|tool| {
        let folder = selected(installs, tool)?;
        Some(format!("{tool}@{}", folder.file_name()?.to_str()?))
    });
    let selected = selected.collect::<Vec<_>>();
    if selected.is_empty() {
        return Err(format!("mise selects no Lithium package in {}: nothing was restarted", installs.display()));
    }
    Ok(selected.join(" "))
}

pub(crate) fn program(installs: &Path, name: &str) -> Result<PathBuf, String> {
    let folder = selected(installs, name).ok_or_else(|| format!("{name} is not installed"))?;
    Ok(program_in(&folder, name))
}

/// The daemon of the installation that holds the interface `program`, through mise's link, so that it goes on
/// leading to the daemon in use after an update. `program` has every link resolved.
pub(crate) fn daemon_beside(program: &Path) -> Option<PathBuf> {
    let installs = installs_of(program)?;
    held(installs).ok()?;
    Some(program_in(&installs.join(PROGRAMS[0]).join(LATEST), PROGRAMS[0]))
}

/// The install script that came with the daemon holds the rules for what a release changes. It is told what is
/// installed, each package with the release it came from, and reads those releases' rows itself.
pub(crate) fn plan(installs: &Path, channel: Channel) -> Result<String, String> {
    let held = held(installs)?;
    let mut command = Command::new("sh");
    command.arg(held[0].folder.join(SCRIPT)).arg("plan").arg(format!("--{}", channel_name(channel)));
    for package in &held {
        command.arg(format!("{}={}@{}", package.name, package.version, package.tag()?));
    }
    components::run(&mut command)
}

/// mise installs each changed package's version beside the others, and its link then leads to the highest. Packages
/// that do not change are not named, so their programs go on running. Each package has a call of its own, as mise
/// takes two tools of one repository at one version for a single install. The daemon is last, so that where another
/// package fails, the one whose change needs a restart has not moved.
pub(crate) fn install(mise: &Path, installs: &Path, proposed: &Components) -> Result<(), String> {
    for package in proposed.changes_from(&installed(installs)?)?.iter().rev() {
        let mut install = command(mise);
        install.arg("install").arg(format!("{}@{}", package.name, proposed.date()?));
        // The collection is one mise has not listed yet. Asking its version service would send it the repository's
        // name, where GitHub answers the same question.
        install.env("MISE_FETCH_REMOTE_VERSIONS_CACHE", "0s").env("MISE_USE_VERSIONS_HOST", "false");
        run(&mut install).map_err(|why| format!("mise did not install the update: {why}"))?;
    }
    if installed(installs)?.versions != proposed.versions {
        return Err("mise selected other packages. Check mise's configuration.".into());
    }
    Ok(())
}

/// Whether `path` leads into a version of a tool that holds one of Lithium's packages.
pub(crate) fn holds(installs: &Path, path: &Path) -> bool {
    let Ok(path) = canonical(path) else { return false };
    held(installs).is_ok_and(|held| held.iter().any(|package| path.starts_with(installs.join(package.name))))
}

/// Each tool that holds one of Lithium's packages, with the folder of its versions.
pub(crate) fn tools(installs: &Path) -> Result<Vec<(&'static str, PathBuf)>, String> {
    Ok(held(installs)?.iter().map(|package| (package.name, installs.join(package.name))).collect())
}

/// Has the install script take `interface` from mise, or with none every tool that holds a package of Lithium's:
/// the tool's entry in mise's configuration, its alias and all its versions. mise removes a version whatever runs
/// from it, and a program goes on running without its file.
pub(crate) fn remove(installs: &Path, interface: Option<Interface>) -> Result<(), String> {
    let held = held(installs)?;
    let mut remove = Command::new("sh");
    remove.arg(held[0].folder.join(SCRIPT)).args(["remove", "--mise"]).args(interface.map(Interface::option));
    // The script and mise look where these tools were found, whatever this program's environment says.
    remove.env("MISE_DATA_DIR", installs.parent().ok_or("Cannot locate mise's folders")?);
    components::run(&mut remove)?;
    let gone = |package: &&Held| interface.is_none_or(|interface| interface.package() == package.name);
    match held.iter().filter(gone).find(|package| installs.join(package.name).exists()) {
        Some(package) => Err(format!("mise still holds {}. Check mise's configuration.", package.name)),
        None => Ok(()),
    }
}

/// Has mise remove the versions of Lithium's tools that its configuration does not select and no running program was
/// started from, and returns the earlier versions where mise could not be asked. mise decides what is selected from
/// its configuration alone, so where that no longer declares a tool, or pins another version, it would remove the one
/// `latest` leads to: then nothing is removed.
pub(crate) fn remove_unused(mise: &Path, installs: &Path) -> Vec<(PathBuf, io::Error)> {
    #[derive(Deserialize)]
    struct Version {
        install_path: PathBuf,
    }
    let Ok(held) = held(installs) else { return Vec::new() };
    let earlier = |package: &Held| {
        let versions = std::fs::read_dir(installs.join(package.name)).into_iter().flatten().flatten();
        let folders = versions.filter(|version| version.file_type().is_ok_and(|kind| kind.is_dir()));
        folders.map(|version| version.path()).filter(|folder| *folder != package.folder).collect::<Vec<_>>()
    };
    let earlier = held.iter().flat_map(earlier).collect::<Vec<_>>();
    if earlier.is_empty() {
        return Vec::new();
    }
    let tools = || held.iter().map(|package| package.name);
    let removed = || {
        let mut list = command(mise);
        list.args(["ls", "--prunable", "--json"]).args(tools()).env("MISE_OFFLINE", "1");
        let prunable: Vec<Version> = serde_json::from_str(&run(&mut list)?)
            .map_err(|error| format!("mise's list of what it would remove is {error}"))?;
        let in_use = |version: &Version| {
            let folder = canonical(&version.install_path).unwrap_or_else(|_| version.install_path.clone());
            held.iter().any(|package| package.folder == folder)
        };
        if prunable.is_empty() || prunable.iter().any(in_use) {
            return Ok(());
        }
        let mut prune = command(mise);
        prune.args(["prune", "--yes", "--tools"]).args(tools()).env("MISE_OFFLINE", "1");
        run(&mut prune).map(|_| ())
    };
    match removed() {
        Ok(()) => Vec::new(),
        Err(why) => earlier.into_iter().map(|folder| (folder, io::Error::other(why.clone()))).collect(),
    }
}

/// Run where mise reads the user's own configuration and no project's.
fn command(mise: &Path) -> Command {
    let mut command = Command::new(mise);
    command.stdin(Stdio::null()).env(NO_NEWER_MISE.0, NO_NEWER_MISE.1);
    if let Some(home) = lithium_protocol::home().filter(|home| home.is_dir()) {
        command.current_dir(home);
    }
    command
}

fn run(command: &mut Command) -> Result<String, String> {
    let output = command.output().map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => "there is no mise on PATH".to_owned(),
        _ => format!("cannot run mise: {error}"),
    })?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let lines = || said.lines().map(str::trim).filter(|line| !line.is_empty());
        let why = lines().find_map(|line| line.strip_prefix("mise ERROR ")).or(lines().next_back());
        return Err(why.map_or(output.status.to_string(), str::to_owned));
    }
    String::from_utf8(output.stdout).map_err(|_| "cannot read mise's answer".into())
}
