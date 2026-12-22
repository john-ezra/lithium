//! The installer resolves the machine's selection. The daemon keeps the proposed manifest with
//! the offer, so a later release cannot add a restart or a companion to a user's confirmation.

use crate::{Installer, Version};
use lithium_protocol::machines::{Channel, PackageVersion};
use serde::Deserialize;
use std::io;
use std::path::Path;
use std::process::Command;

#[derive(Debug, PartialEq, Eq)]
pub struct Components {
    pub channel: Channel,
    pub versions: Vec<PackageVersion>,
    pub threads: u32,
    tag: String,
    manifest: String,
}

impl Components {
    pub fn read(folder: &Path) -> Result<Option<Self>, String> {
        match std::fs::read_to_string(folder.join("components")) {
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
        Ok(Self { channel, tag: tag.into(), versions, threads: compatible.unwrap().0, manifest })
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
    pub fn components(&self) -> Result<Option<Components>, String> {
        if !matches!(self, Self::Script { .. }) {
            return Ok(None);
        }
        Components::read(&self.selected()?.1)
    }

    fn script_command(&self, action: &str, channel: Channel) -> Result<Command, String> {
        let Self::Script { versions, script } = self else {
            return Err("Use the installer to migrate this installation first".into());
        };
        let mut command = Command::new("sh");
        command.arg(script).arg(action).arg(match channel {
            Channel::Stable => "--stable",
            Channel::Dev => "--dev",
        });
        command.env("LITHIUM_HOME", versions.parent().ok_or("Cannot locate Lithium's home")?);
        Ok(command)
    }

    pub fn plan(&self, channel: Channel) -> Result<Components, String> {
        let output = run(&mut self.script_command("plan", channel)?)?;
        Components::parse(output)
    }

    pub fn install(&self, proposed: &Components) -> Result<(), String> {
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
    let output = command.output().map_err(|e| format!("Cannot run the installer: {e}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(error.lines().last().unwrap_or("The installer failed").to_owned());
    }
    String::from_utf8(output.stdout).map_err(|_| "Cannot read the installer's answer".into())
}
