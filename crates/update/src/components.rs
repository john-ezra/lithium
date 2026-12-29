//! The installer resolves the machine's selection. The daemon keeps the proposed manifest with
//! the offer, so a later release cannot add a restart or a companion to a user's confirmation.

use crate::{Installer, Version, mise};
use lithium_protocol::machines::{Channel, PackageVersion};
use serde::Deserialize;
use std::io;
use std::path::Path;
use std::process::Command;

/// The file in a set that records its packages, each in a row, under the release they came from.
pub(crate) const RECORD: &str = "components";

#[derive(Debug, PartialEq, Eq)]
pub struct Components {
    pub channel: Channel,
    pub versions: Vec<PackageVersion>,
    pub threads: u32,
    pub machines: u32,
    /// Of the release a set or a plan came from. Empty for mise's packages, each of which has a collection of its
    /// own, and whose programs say nothing of the rows.
    tag: String,
    manifest: String,
}

impl Components {
    pub fn read(folder: &Path) -> Result<Option<Self>, String> {
        match std::fs::read_to_string(folder.join(RECORD)) {
            Ok(text) => Self::parse(text).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("Cannot read the installed packages: {e}")),
        }
    }

    fn parse(manifest: String) -> Result<Self, String> {
        let manifest = manifest.trim_end().to_owned();
        let mut lines = manifest.lines();
        let (channel, tag) = lines.next().and_then(|s| s.split_once(' ')).ok_or("Missing release channel and tag")?;
        let channel = match channel {
            "stable" if tag.starts_with("stable-") => Channel::Stable,
            "dev" if tag.starts_with("dev-") => Channel::Dev,
            _ => return Err("Unknown release channel or tag".into()),
        };
        let mut versions: Vec<PackageVersion> = vec![];
        let mut compatible = None;
        for line in lines {
            let fields = line.split_ascii_whitespace().collect::<Vec<_>>();
            let [name, version, threads, machines, platform, _, _] = fields[..] else {
                return Err("Incomplete package information".into());
            };
            if !matches!(name, "lithiumd" | "lithium" | "lithium-gui") || versions.iter().any(|p| p.name == name) {
                return Err(format!("Unknown or duplicate package {name}"));
            }
            let info = (
                threads.parse::<u32>().map_err(|_| "Invalid thread protocol")?,
                machines.parse::<u32>().map_err(|_| "Invalid machines protocol")?,
                platform,
            );
            if compatible.replace(info).is_some_and(|previous| previous != info) {
                return Err("The packages cannot run together. Check for a compatible release.".into());
            }
            Version::parse(version).map_err(|_| format!("Invalid version for {name}"))?;
            versions.push(PackageVersion { name: name.into(), version: version.into() });
        }
        if !versions.iter().any(|p| p.name == "lithiumd") {
            return Err("The daemon is missing from the installation".into());
        }
        let (threads, machines, _) = compatible.unwrap();
        Ok(Self { channel, tag: tag.into(), versions, threads, machines, manifest })
    }

    /// What mise holds, as the programs themselves tell it. Their protocols are not compared: mise switches each
    /// package on its own, and the plan that follows refuses a selection that cannot run together.
    pub(crate) fn held(versions: Vec<PackageVersion>, threads: u32, machines: u32) -> Result<Self, String> {
        let daemon =
            versions.iter().find(|p| p.name == "lithiumd").ok_or("The daemon is missing from the installation")?;
        let channel = channel_of(&daemon.version)?;
        Ok(Self { channel, versions, threads, machines, tag: String::new(), manifest: String::new() })
    }

    /// The release's tag without its channel, which is what mise knows the collection by.
    pub(crate) fn date(&self) -> Result<&str, String> {
        let date = self.tag.strip_prefix("stable-").or_else(|| self.tag.strip_prefix("dev-"));
        date.ok_or_else(|| "The update names no release".into())
    }

    pub fn version(&self, name: &str) -> Option<&str> {
        self.versions.iter().find(|p| p.name == name).map(|p| p.version.as_str())
    }

    pub fn daemon(&self) -> &str {
        self.version("lithiumd").expect("every selection includes a daemon")
    }

    /// An upgrade keeps the installed selection. The script checks ordering across channels.
    pub fn changes_from(&self, before: &Self) -> Result<Vec<PackageVersion>, String> {
        if self.versions.len() != before.versions.len() {
            return Err("The update does not include the installed packages".to_owned());
        }
        let mut changes = vec![];
        for package in &self.versions {
            let old = before.version(&package.name).ok_or("The selected packages changed")?;
            if package.version != old {
                changes.push(package.clone());
            }
        }
        Ok(changes)
    }
}

/// The channel that built a package. Only a Dev build's version says which build it is, and a collection holds
/// only its own channel's builds.
pub(crate) fn channel_of(version: &str) -> Result<Channel, String> {
    let version = Version::parse(version).map_err(|_| format!("Invalid version {version}"))?;
    Ok(if version.pre.is_empty() { Channel::Stable } else { Channel::Dev })
}

/// Choosing a channel in Settings overrides the installation's starting channel. A fresh
/// installation must not create interface.json before first-run setup.
pub fn channel(state: &Path, default: Channel) -> Result<Channel, String> {
    #[derive(Deserialize)]
    struct Settings {
        update_channel: Option<Channel>,
    }
    match std::fs::read(state.join("interface.json")) {
        Ok(bytes) => serde_json::from_slice::<Settings>(&bytes)
            .map(|settings| settings.update_channel.unwrap_or(default))
            .map_err(|_| "Cannot read update channel".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(default),
        Err(_) => Err("Cannot read update channel".into()),
    }
}

impl Installer {
    /// The separate packages in use, read without the network or a package manager. `None` for the older combined
    /// package, which gives every program one version.
    pub fn components(&self) -> Result<Option<Components>, String> {
        match self {
            Self::App { app } => Components::read(&app.join(crate::RESOURCES)),
            Self::Mise { .. } => Ok(None),
            Self::MisePackages { installs, .. } => mise::installed(installs).map(Some),
            Self::Script { versions, .. } => Components::read(&crate::set(versions)?.1),
        }
    }

    /// The channel this installation follows, which the install script starts and Settings can change. The
    /// installer's own folders follow the choice kept in `state`. What mise holds follows the channel its own
    /// configuration declares the tools on, as that is where mise takes each next release from whoever asks it, and
    /// the channel that built the daemon where the configuration cannot be read.
    pub fn channel(&self, state: &Path, installed: &Components) -> Result<Channel, String> {
        match self {
            Self::MisePackages { installs, .. } => Ok(mise::channel(installs).unwrap_or(installed.channel)),
            _ => channel(state, installed.channel),
        }
    }

    /// Has the owner follow `channel` where the owner keeps that choice itself, and says whether it does: mise,
    /// whose configuration then declares each of Lithium's tools on it. Nothing is installed. The installer's own
    /// folders keep no choice, so theirs is the caller's to keep in `state`, where [`Installer::channel`] reads it.
    pub fn follow(&self, channel: Channel) -> Result<bool, String> {
        match self {
            Self::MisePackages { installs, .. } => mise::follow(installs, channel).map(|()| true),
            _ => Ok(false),
        }
    }

    fn script_command(&self, action: &str, channel: Channel) -> Result<Command, String> {
        let mut command = match self {
            Self::Script { versions, script } => {
                let mut command = Command::new("sh");
                command.arg(script).env("LITHIUM_HOME", versions.parent().ok_or("Cannot locate Lithium's home")?);
                command
            }
            Self::App { app } => crate::app_script(app),
            _ => return Err("Use the installer to migrate this installation first".into()),
        };
        command.arg(action).arg(match channel {
            Channel::Stable => "--stable",
            Channel::Dev => "--dev",
        });
        Ok(command)
    }

    /// What a release on `channel` would make of the packages in use, by the install script's rules.
    pub fn plan(&self, channel: Channel) -> Result<Components, String> {
        let output = match self {
            Self::MisePackages { installs, .. } => mise::plan(installs, channel)?,
            _ => run(&mut self.script_command("plan", channel)?)?,
        };
        Components::parse(output)
    }

    /// Installs the packages that `proposed` changes and confirms that it is now what is in use.
    pub fn install(&self, proposed: &Components) -> Result<(), String> {
        if let Self::MisePackages { mise, installs } = self {
            return mise::install(mise, installs, proposed);
        }
        run(self
            .script_command("upgrade", proposed.channel)?
            .env("LITHIUM_RELEASE_TAG", &proposed.tag)
            .env("LITHIUM_EXPECTED_COMPONENTS", proposed.manifest.trim_end()))?;
        if self.components()?.as_ref() != Some(proposed) {
            return Err("The installer selected other packages. Check the installation.".into());
        }
        Ok(())
    }
}

pub(crate) fn run(command: &mut Command) -> Result<String, String> {
    answered(command.output().map_err(|e| format!("Cannot run the installer: {e}"))?)
}

/// What the installer said, or why it failed, which is the last thing it said of that.
pub(crate) fn answered(output: std::process::Output) -> Result<String, String> {
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(error.lines().last().unwrap_or("The installer failed").to_owned());
    }
    String::from_utf8(output.stdout).map_err(|_| "Cannot read the installer's answer".into())
}
