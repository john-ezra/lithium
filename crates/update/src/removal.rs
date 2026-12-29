//! Taking away what an installer put on this machine. Nothing records what an installation owns: a thing is its own
//! where it leads into the folders that hold its programs. Serving the same home proves nothing, as two installations
//! can share one.

use crate::components::run;
use crate::{CURRENT, Installer, RESOURCES, mise, program_in};
use lithium_protocol::canonical;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Every command an installation can have, the daemon's first.
pub const PROGRAMS: [&str; 3] = ["lithiumd", "lithium", "lithium-gui"];

/// What an install script leaves in a home when it is cut short.
const STAGING: &str = ".install.";

/// A program the user opens, in a package of its own beside the daemon's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interface {
    Tui,
    Desktop,
}

impl Interface {
    /// Its package, named as its program is.
    pub fn package(self) -> &'static str {
        match self {
            Self::Tui => "lithium",
            Self::Desktop => "lithium-gui",
        }
    }

    /// As the install script is told of it.
    pub(crate) fn option(self) -> &'static str {
        match self {
            Self::Tui => "--tui",
            Self::Desktop => "--desktop",
        }
    }
}

impl Installer {
    /// Whether uninstalling is Lithium's to do: all of it, or `interface` alone. `Err` names what removes the
    /// programs where it is not: the install script set up its own folders and mise's separate packages, and the
    /// combined package was given to mise by hand. The Mac app is uninstalled as the install script's folders are,
    /// but for the app itself, which [`Installer::stays`], and carries its programs as one.
    pub fn removes(&self, interface: Option<Interface>) -> Result<(), String> {
        match (self, interface) {
            (Self::App { app }, Some(_)) => Err(format!(
                "This copy of Lithium is the app {}, which carries its programs as one, so no interface is removed \
                 alone.",
                app.display()
            )),
            (Self::Mise { tool, .. }, _) => Err(format!(
                "mise installed this copy of Lithium, as {tool}, and removes its programs: use mise unuse or mise \
                 uninstall. lithium service uninstall removes the login service."
            )),
            (Self::App { .. } | Self::MisePackages { .. } | Self::Script { .. }, _) => Ok(()),
        }
    }

    /// What an uninstall leaves for the person to remove, in words for them: the Mac app, which is theirs to move to
    /// the Trash, as they put it where it is.
    pub fn stays(&self) -> Option<String> {
        let Self::App { app } = self else { return None };
        Some(format!("The app itself stays in {}. To remove it, move it to the Trash.", app.display()))
    }

    /// Whether `path` leads into this installation: it lies among its versions or in the app, itself or through
    /// links, or it is the install script's link to a program of the version in use. Once the app has gone from its
    /// place, what is named inside that place is still the app's.
    pub fn holds(&self, path: &Path) -> bool {
        match self {
            Self::App { app } => canonical(path).unwrap_or_else(|_| path.to_owned()).starts_with(app),
            Self::Mise { .. } => false,
            Self::MisePackages { installs, .. } => mise::holds(installs, path),
            Self::Script { versions, .. } => {
                canonical(path).is_ok_and(|path| path.starts_with(versions)) || selects(path, versions)
            }
        }
    }

    /// The home whose folders hold the programs. `None` where a package manager holds them outside any home.
    pub fn home(&self) -> Option<&Path> {
        let Self::Script { versions, .. } = self else { return None };
        versions.parent()
    }

    /// The links to this installation's programs, for each of `programs` in each of `folders`: the install script's
    /// to the version in use, and the Mac app's into the app, each told from the link's own words, so the app's is
    /// told once the app has gone. mise puts its tools on `PATH` itself, with what goes when the tools do.
    pub fn links(&self, folders: impl IntoIterator<Item = PathBuf>, programs: &[&str]) -> Vec<PathBuf> {
        let own = |link: &Path, program: &str| match self {
            Self::App { app } => {
                std::fs::read_link(link).is_ok_and(|named| named == program_in(&app.join(RESOURCES), program))
            }
            Self::Script { versions, .. } => selects(link, versions),
            Self::Mise { .. } | Self::MisePackages { .. } => false,
        };
        let mut links = Vec::new();
        // One folder can be named in more than one way.
        for folder in folders.into_iter().filter_map(|folder| canonical(folder).ok()) {
            for program in programs {
                let link = folder.join(program);
                if own(&link, program) && !links.contains(&link) {
                    links.push(link);
                }
            }
        }
        links
    }

    /// The folders that hold the installed programs, each with what it is in words for the user. The install script's
    /// are every version, and what an install that was cut short left beside them, and everything else in the home is
    /// the user's. mise's are its tools that hold a package of Lithium's. None are Lithium's to remove where
    /// [`Installer::removes`] says so, and the Mac app has none, as the app [`Installer::stays`].
    pub fn folders(&self) -> Result<Vec<(String, PathBuf)>, String> {
        let versions = match self {
            Self::Mise { .. } | Self::App { .. } => return Ok(Vec::new()),
            Self::MisePackages { installs, .. } => {
                let tool = |(name, folder)| (format!("mise's tool {name}, with its configuration,"), folder);
                return Ok(mise::tools(installs)?.into_iter().map(tool).collect());
            }
            Self::Script { versions, .. } => versions,
        };
        let left = versions.parent().and_then(|home| std::fs::read_dir(home).ok()).into_iter().flatten().flatten();
        let staged = left.filter(|entry| {
            entry.file_name().to_string_lossy().starts_with(STAGING)
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
        });
        let staged = staged.map(|entry| ("an unfinished install".to_owned(), entry.path()));
        Ok(std::iter::once(("the installed programs".to_owned(), versions.clone())).chain(staged).collect())
    }

    /// For once no daemon runs from this installation, as one that does goes on naming its own program to its agents.
    pub fn remove_programs(&self) -> Result<(), String> {
        if let Self::MisePackages { installs, .. } = self {
            return mise::remove(installs, None);
        }
        for (_, folder) in self.folders()? {
            std::fs::remove_dir_all(&folder).map_err(|error| format!("cannot remove {}: {error}", folder.display()))?;
        }
        Ok(())
    }

    /// Takes `interface` out of the installation, with nothing downloaded. The install script selects a set without
    /// it, put together from the one in use, and no set changes in place, so the daemon and an open interface go on
    /// running from theirs. mise removes the interface's tool, which leaves the daemon's as it is.
    pub fn remove_interface(&self, interface: Interface) -> Result<(), String> {
        match self {
            Self::Mise { .. } | Self::App { .. } => return self.removes(Some(interface)),
            Self::MisePackages { installs, .. } => mise::remove(installs, Some(interface))?,
            Self::Script { versions, script } => {
                let mut remove = Command::new("sh");
                remove.arg(script).args(["remove", interface.option()]);
                remove.env("LITHIUM_HOME", versions.parent().ok_or("Cannot locate Lithium's home")?);
                run(&mut remove)?;
            }
        }
        match self.components()? {
            Some(installed) if installed.version(interface.package()).is_none() => Ok(()),
            _ => Err(format!("The installer still selects {}. Check the installation.", interface.package())),
        }
    }
}

/// Where the install script links its commands, and wherever else this program was found: the folder it was started
/// from, and those on `PATH`.
pub fn command_folders() -> Vec<PathBuf> {
    let started = lithium_protocol::started_as().ok().and_then(|program| Some(program.parent()?.to_owned()));
    let usual = lithium_protocol::home().map(|home| home.join(".local/bin"));
    let chosen = std::env::var_os("LITHIUM_INSTALL_BIN_DIR").and_then(|folder| std::path::absolute(folder).ok());
    let path = std::env::var_os("PATH").unwrap_or_default();
    // A relative entry of `PATH` names a different folder wherever the command is run.
    let found = std::env::split_paths(&path).filter(|folder| folder.is_absolute());
    started.into_iter().chain(usual).chain(chosen).chain(found).collect()
}

/// Whether `link` is the install script's for the program of its own name: a link to that program in the version in
/// use. Read from the link's own words, so that it is told even once its program has left the selection.
fn selects(link: &Path, versions: &Path) -> bool {
    let (Ok(target), Some(folder)) = (std::fs::read_link(link), link.parent()) else { return false };
    let target = folder.join(target);
    let named = |path: &Path, name: &std::ffi::OsStr| path.file_name() == Some(name);
    let Some((bin, selected)) = target.parent().and_then(|bin| Some((bin, bin.parent()?))) else { return false };
    link.file_name().is_some_and(|name| named(&target, name))
        && named(bin, "bin".as_ref())
        && named(selected, CURRENT.as_ref())
        && selected.parent().is_some_and(|held| canonical(held).is_ok_and(|held| held == versions))
}

// Only `install.sh` makes links.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use lithium_testing::TestFolder;
    use std::os::unix::fs::symlink;

    #[test]
    fn only_what_leads_into_an_installation_is_its_own_to_remove() {
        let folder = TestFolder::new("lithium-removal", 0);
        let root = canonical(folder.path()).unwrap();
        let installed = |home: &str| {
            let versions = root.join(home).join("versions");
            std::fs::create_dir_all(versions.join("set-1/bin")).unwrap();
            std::fs::write(versions.join("set-1/bin/lithiumd"), "").unwrap();
            symlink("set-1", versions.join(CURRENT)).unwrap();
            versions
        };
        let (own, other) = (installed("own"), installed("other"));
        let installer = Installer::at(&own.join("set-1/bin/lithiumd")).unwrap();
        let bin = root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        symlink(own.join("current/bin/lithiumd"), bin.join("lithiumd")).unwrap();
        // Its program has left the selection, as after its interface was removed.
        symlink(own.join("current/bin/lithium"), bin.join("lithium")).unwrap();
        symlink(other.join("current/bin/lithium-gui"), bin.join("lithium-gui")).unwrap();
        let (staged, userdata) = (root.join("own/.install.Ab12Cd34"), root.join("own/userdata"));
        for kept in [&staged, &userdata] {
            std::fs::create_dir(kept).unwrap();
        }

        let links = installer.links([bin.clone(), root.join("absent")], &PROGRAMS);
        assert_eq!(links, [bin.join("lithiumd"), bin.join("lithium")]);
        assert!(installer.holds(&bin.join("lithiumd")) && installer.holds(&bin.join("lithium")));
        assert!(!installer.holds(&bin.join("lithium-gui")), "a link to another installation was taken for this one's");
        assert!(!installer.holds(&other.join("set-1/bin/lithiumd")));

        installer.remove_programs().unwrap();
        assert!(!own.exists() && !staged.exists(), "the installed programs were kept");
        assert!(userdata.is_dir(), "what the user made was removed with the programs");
        assert!(other.join("set-1/bin/lithiumd").is_file(), "another installation's programs were removed");
    }
}
