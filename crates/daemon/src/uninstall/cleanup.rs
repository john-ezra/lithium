//! Program removal is complete before this offer. Only the items on the review can be removed.
use super::Options;
use super::inventory::Snapshot;
use super::review;
use super::work::Work;
use crate::machines::UninstallLibrary;
use lithium_protocol::{Home, canonical, unfollowed};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

pub(super) struct Data {
    pub(super) home: Home,
    pub(super) private: Option<Snapshot>,
    pub(super) log: Option<(PathBuf, Snapshot)>,
    pub(super) library: Option<UninstallLibrary>,
    pub(super) work: Vec<Work>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Library {
    Export,
    Keep,
    Delete,
}

pub(super) struct Choices {
    pub(super) library: Library,
    pub(super) update_links: bool,
    pub(super) delete: Vec<bool>,
}

impl Data {
    fn inspect(home: &Home, log: Option<PathBuf>, purge: bool) -> Result<Self, String> {
        let home = checked_home(home)?;
        let private = if directory(&home.userdata())? { Some(Snapshot::of(&home.userdata())?) } else { None };
        let log = match log {
            Some(path) if path.symlink_metadata().is_ok_and(|file| file.is_file()) => {
                let state = Snapshot::of(&path)?;
                Some((path, state))
            }
            _ => None,
        };
        // A scripted purge has no reason to read a skill, inspect an agent profile or run Git.
        let (library, work) =
            if purge { (None, Vec::new()) } else { (UninstallLibrary::inspect(&home)?, Work::inspect(&home)?) };
        Ok(Self { home, private, log, library, work })
    }

    pub(super) fn needs_review(&self) -> bool {
        self.library.is_some() || !self.work.is_empty()
    }

    pub(super) fn private_bytes(&self) -> u64 {
        self.private.as_ref().map_or(0, Snapshot::bytes) + self.log.as_ref().map_or(0, |(_, log)| log.bytes())
    }

    pub(super) fn bytes_removed(&self, choices: &Choices) -> u64 {
        let library = self.library.as_ref().filter(|_| choices.library == Library::Delete);
        self.private_bytes()
            + library.map_or(0, |library| library.bytes)
            + self.selected(choices).map(|item| item.bytes).sum::<u64>()
    }

    fn selected<'a>(&'a self, choices: &'a Choices) -> impl Iterator<Item = &'a Work> {
        self.work.iter().zip(&choices.delete).filter_map(|(work, delete)| delete.then_some(work))
    }

    fn apply(&self, choices: &Choices) -> Result<(), String> {
        if checked_home(&self.home)? != self.home {
            return Err("The location of Lithium's data changed. Cleanup stopped.".into());
        }
        let _guard = self.private.as_ref().map(|_| lock(&self.home.userdata())).transpose()?;
        let library = self.library.as_ref().filter(|_| choices.library != Library::Keep);
        if let Some(library) = library {
            library.validate()?;
        }
        for item in self.selected(choices) {
            item.validate()?;
        }
        if let Some(private) = &self.private {
            unchanged(&self.home.userdata(), private)?;
        }
        if let Some((file, log)) = &self.log {
            unchanged(file, log)?;
        }

        let export = library.filter(|_| choices.library == Library::Export);
        if let Some(library) = export {
            library.export(choices.update_links)?;
            let folder = library.destination.file_name().unwrap().to_string_lossy();
            println!("\n  Your agent configuration has been exported to");
            println!("  the {folder} folder in your home directory.");
            println!("\n  ~/{folder}/");
        }
        if let Some(library) = library {
            library.remove()?;
        }
        for item in self.selected(choices) {
            item.remove()?;
            if item.path.starts_with(self.home.worktrees()) {
                remove_empty(item.path.parent().unwrap())?;
            }
        }
        if let Some((file, log)) = &self.log {
            unchanged(file, log)?;
            fs::remove_file(file).map_err(|error| format!("Cannot remove {}: {error}", file.display()))?;
        }
        if let Some(private) = &self.private {
            let path = self.home.userdata();
            unchanged(&path, private)?;
            fs::remove_dir_all(&path).map_err(|error| format!("Cannot remove {}: {error}", path.display()))?;
        }

        remove_empty(&self.home.scratch())?;
        remove_empty(&self.home.worktrees())?;
        if self.library.is_none() && choices.library != Library::Keep {
            remove_empty(&self.home.path().join("docs"))?;
            remove_empty(&self.home.path().join("skills"))?;
        }
        if remove_empty(self.home.path())? {
            if export.is_none() {
                println!("All local Lithium data removed.");
            }
        } else {
            println!();
            let bytes = self.bytes_removed(choices);
            if bytes > 0 {
                println!("  About {} recovered.", review::size(bytes));
            }
            println!("  Remaining files kept in {}/", review::location(self.home.path()));
        }
        Ok(())
    }
}

fn checked_home(home: &Home) -> Result<Home, String> {
    if !directory(home.path())? {
        return Ok(home.clone());
    }
    let path = canonical(home.path()).map_err(|error| error.to_string())?;
    let user = lithium_protocol::home().ok_or("Cannot locate your home directory.")?;
    if canonical(user).map_err(|error| error.to_string())?.starts_with(&path) {
        return Err(format!("{} contains your home directory. Local data kept.", path.display()));
    }
    Ok(Home::at(path))
}

fn directory(path: &Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(format!("{} is not a directory or is a link. Local data kept.", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("Cannot inspect {}: {error}", path.display())),
    }
}

// The interface locks the directory when changing settings or starting a daemon. The daemon holds
// the lock file for the lifetime of its store, even when listening on a different socket.
fn lock(state: &Path) -> Result<(File, Option<File>), String> {
    let busy = |_| format!("Another program is using {}. Local data kept.", state.display());
    let directory = unfollowed(&mut File::options()).read(true).open(state).map_err(|e| e.to_string())?;
    directory.try_lock().map_err(busy)?;
    let file = match unfollowed(&mut File::options()).write(true).open(state.join("lock")) {
        Ok(file) => {
            file.try_lock().map_err(busy)?;
            Some(file)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("Cannot lock {}: {error}", state.display())),
    };
    Ok((directory, file))
}

fn unchanged(path: &Path, before: &Snapshot) -> Result<(), String> {
    if Snapshot::of(path)? != *before {
        return Err(format!("{} changed since you reviewed it. Cleanup stopped.", path.display()));
    }
    Ok(())
}

fn remove_empty(path: &Path) -> Result<bool, String> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) if matches!(error.kind(), io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotADirectory) => {
            Ok(false)
        }
        Err(error) => Err(format!("Cannot remove {}: {error}", path.display())),
    }
}

fn check_other_installation(home: &Home) -> Result<(), String> {
    if home.path().join("versions").symlink_metadata().is_ok() {
        return Err(format!("Another installation uses {}. Local data kept.", home.path().display()));
    }
    Ok(())
}

// Reject an unsafe or busy target before taking the programs away. The installer has its own
// versions directory until removal, and a daemon we are about to stop still owns its lock.
pub(super) fn check_purge(home: &Home, outside: bool, stopping: bool) -> Result<(), String> {
    let home = checked_home(home)?;
    if outside {
        check_other_installation(&home)?;
    }
    if directory(&home.userdata())? && !stopping {
        lock(&home.userdata())?;
    }
    Ok(())
}

pub(super) fn offer(home: &Home, log: Option<PathBuf>, options: &Options) -> Result<(), String> {
    check_other_installation(home)?;
    let data = Data::inspect(home, log, options.purge)?;
    if data.private.is_none() && data.log.is_none() && !data.needs_review() && !home.path().exists() {
        return Ok(());
    }
    if options.purge && options.yes {
        return data.apply(&Choices { library: Library::Keep, update_links: false, delete: Vec::new() });
    }
    match review::cleanup(&data, options.purge)? {
        Some(choices) => data.apply(&choices),
        None => {
            println!("Local data kept in {}/", review::location(home.path()));
            Ok(())
        }
    }
}
