//! The wire names are relative to the library, except that each machine chooses its own name for the same instructions.
//! A skill moves into place as one directory. Never replace a directory containing private entries we did not copy.

use super::{Settings, noise, source};
use crate::machines::personal_skills;
use lithium_protocol::{Bytes, ContentHash, configuration::ConflictFile, encode};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, symlink};
use std::path::{Component, Path, PathBuf};

pub(super) const INSTRUCTIONS: &str = "instructions";
pub(super) const SKILL: &str = "skills/";
const LIMIT: usize = 16 * 1024 * 1024;
const COUNT: usize = 4096;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
enum Item {
    Folder,
    File { bytes: Bytes, executable: bool },
    Link(String),
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Package(BTreeMap<String, Item>);

pub(super) struct Working {
    pub package: Package,
    git: bool,
    pub external: Vec<String>,
}

impl Working {
    pub(super) fn protected(&self) -> bool {
        self.git || !self.external.is_empty()
    }

    pub(super) fn hides(&self, previous: &Package, paths: &source::NativePaths) -> bool {
        let hidden: BTreeSet<_> = self.external.iter().map(|name| paths.key(Path::new(name))).collect();
        previous.names().any(|name| hidden.contains(&paths.key(name)))
    }
}

fn invalid() -> io::Error {
    io::Error::other("Check the file types and relative paths in the library.")
}

fn too_large() -> io::Error {
    io::Error::other("Keep each skill or document under 16 MiB and 4,096 entries.")
}

fn component(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !matches!(name, "." | "..")
        && !name.eq_ignore_ascii_case(".git")
        && !name.contains(char::is_control)
}

fn relative(name: &str) -> bool {
    name.split('/').all(component)
}

// A rename keeps the same history. A different library at the old path starts its own.
// Include creation time where available because filesystems can reuse inode numbers.
pub(super) fn library_id(root: &Path) -> io::Result<String> {
    let meta = root.symlink_metadata()?;
    let created = meta.created().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    Ok(format!("{:x}-{:x}-{:x}", meta.dev(), meta.ino(), created.map_or(0, |time| time.as_nanos())))
}

impl Settings {
    pub(super) fn permits(&self, unit: &str) -> bool {
        match unit {
            INSTRUCTIONS => self.instructions.is_some(),
            _ if let Some(name) = unit.strip_prefix(SKILL) => {
                component(name)
                    && !name.starts_with('.')
                    && !personal_skills::provider_synced(name)
                    && self.includes_skill(name)
            }
            _ => unit.starts_with("docs/") && relative(unit) && !unit.contains("/."),
        }
    }

    pub(super) fn local_name<'a>(&'a self, unit: &'a str) -> &'a str {
        if unit == INSTRUCTIONS { self.instructions.as_deref().expect("selected instructions") } else { unit }
    }

    pub(super) fn units(&self, root: &Path, home: &Path) -> io::Result<BTreeSet<String>> {
        let folder = source::inspect(root, home)?;
        let mut units = BTreeSet::new();
        if self.instructions.is_some() {
            units.insert(INSTRUCTIONS.to_owned());
        }
        // Keep the spelling of excluded skills for name checks without reading their contents.
        for name in folder.skills {
            units.insert(format!("{SKILL}{name}"));
        }
        let mut pending = vec![PathBuf::from("docs")];
        while let Some(relative) = pending.pop() {
            let dir = root.join(&relative);
            if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                continue;
            }
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let name = entry.file_name().into_string().map_err(|_| invalid())?;
                if !component(&name) || name.starts_with('.') {
                    continue;
                }
                let path = relative.join(name);
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    pending.push(path);
                } else if kind.is_file() {
                    units.insert(path.to_str().ok_or_else(invalid)?.to_owned());
                }
            }
        }
        Ok(units)
    }

    pub(super) fn peer_stamp(&self, home: &Path) -> io::Result<ContentHash> {
        let (root, _) = self.approved_library()?;
        let mut hash = Sha256::new();
        for unit in self.units(root, home)?.into_iter().filter(|u| self.permits(u)) {
            let mut pending = vec![root.join(self.local_name(&unit))];
            while let Some(path) = pending.pop() {
                hash.update(path.as_os_str().as_encoded_bytes());
                let Ok(meta) = path.symlink_metadata() else { continue };
                for value in [meta.ino(), meta.len(), meta.ctime() as u64, meta.ctime_nsec() as u64] {
                    hash.update(value.to_le_bytes());
                }
                if unit.starts_with(SKILL) && meta.is_dir() {
                    let mut paths = Vec::new();
                    for entry in fs::read_dir(&path)? {
                        let entry = entry?;
                        if !entry.file_name().eq_ignore_ascii_case(".git") {
                            paths.push(entry.path());
                        }
                    }
                    paths.sort();
                    pending.extend(paths);
                }
            }
        }
        Ok(ContentHash(hash.finalize().into()))
    }
}

// Never follow a link to decide what it points at. Relative links that stay inside the
// package can only refer to other included entries, all subject to the same check.
fn local_link(name: &str, target: &str) -> bool {
    let mut depth = name.split('/').count() - 1;
    // Once a normal component may itself be a link, ".." is no longer
    // guaranteed to refer to its lexical parent.
    let mut nested = false;
    for part in Path::new(target).components() {
        match part {
            Component::ParentDir if depth > 0 && !nested => depth -= 1,
            Component::Normal(c) if !c.eq_ignore_ascii_case(".git") => nested = true,
            Component::CurDir => {}
            _ => return false,
        }
    }
    true
}

fn parent(root: &Path, name: &str, create: bool) -> io::Result<PathBuf> {
    if !relative(name) || root.canonicalize()? != root {
        return Err(invalid());
    }
    let mut folder = root.to_owned();
    for part in Path::new(name).parent().ok_or_else(invalid)?.iter() {
        folder.push(part);
        if create && folder.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            DirBuilder::new().mode(0o700).create(&folder)?;
        }
        if !folder.symlink_metadata()?.is_dir() {
            return Err(invalid());
        }
    }
    Ok(folder)
}

pub(super) fn read(root: &Path, name: &str, skill: bool) -> io::Result<Option<Working>> {
    let inspect = || {
        parent(root, name, false)?;
        let path = root.join(name);
        let meta = path.symlink_metadata()?;
        if skill != meta.is_dir() || !skill && !meta.is_file() {
            return Err(invalid());
        }
        Ok(path)
    };
    let path = match inspect() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    if skill {
        // An incoming skill name can also be the name of an unrelated local folder.
        if personal_skills::plugin(&path)? || personal_skills::Profiles::current()?.reserved(&path) {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "This folder belongs to a plugin or a provider."));
        }
        let manifest = path.join("SKILL.md");
        if !manifest.symlink_metadata().is_ok_and(|m| m.is_file()) || manifest.canonicalize()? != manifest {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "The local folder has no regular SKILL.md. Its files were left in place.",
            ));
        }
    }
    let mut package = Package::default();
    let mut git = false;
    let mut external = Vec::new();
    let mut pending = vec![(path, String::new())];
    let mut left = LIMIT;
    while let Some((path, key)) = pending.pop() {
        let meta = path.symlink_metadata()?;
        let item = if meta.is_symlink() {
            let link = fs::read_link(path)?.into_os_string().into_string().map_err(|_| invalid())?;
            if !local_link(&key, &link) {
                external.push(key);
                continue;
            }
            Item::Link(link)
        } else if meta.is_dir() {
            if path.canonicalize()? != path {
                return Err(invalid());
            }
            for entry in fs::read_dir(path)? {
                let entry = entry?;
                let file = entry.file_name().into_string().map_err(|_| invalid())?;
                if file.eq_ignore_ascii_case(".git") {
                    git = true;
                    continue;
                }
                let child = if key.is_empty() { file } else { format!("{key}/{file}") };
                pending.push((entry.path(), child));
            }
            if key.is_empty() {
                continue;
            }
            Item::Folder
        } else if meta.is_file() && path.canonicalize()? == path {
            let mut file =
                OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
            let mut bytes = Vec::new();
            (&mut file).take(left as u64 + 1).read_to_end(&mut bytes)?;
            left = left.checked_sub(bytes.len()).ok_or_else(too_large)?;
            let after = file.metadata()?;
            if (meta.ino(), meta.ctime(), meta.ctime_nsec()) != (after.ino(), after.ctime(), after.ctime_nsec()) {
                return Err(io::Error::other("File changed during inspection."));
            }
            Item::File { bytes: Bytes(bytes), executable: meta.mode() & 0o111 != 0 }
        } else {
            return Err(invalid());
        };
        package.0.insert(key, item);
    }
    package.check(skill)?;
    Ok(Some(Working { package, git, external }))
}

impl Package {
    pub(super) fn names(&self) -> impl Iterator<Item = &Path> {
        self.0.keys().map(Path::new)
    }

    // A document always has one entry, even when empty. A skill has at least
    // its manifest. Only an explicitly confirmed deletion carries no files.
    pub(super) fn deleted(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn blank(&self) -> bool {
        matches!(self.0.get(""),Some(Item::File{bytes,..}) if bytes.0.is_empty())
    }

    pub(super) fn digest(&self) -> ContentHash {
        ContentHash(Sha256::digest(encode(self)).into())
    }

    pub(super) fn check(&self, skill: bool) -> io::Result<()> {
        if self.0.len() > COUNT {
            return Err(too_large());
        }
        if skill && !matches!(self.0.get("SKILL.md"), Some(Item::File { .. })) {
            return Err(io::Error::other("Missing SKILL.md."));
        }
        let mut remaining = LIMIT;
        for (name, item) in &self.0 {
            if skill {
                if !relative(name) {
                    return Err(invalid());
                }
                if let Some((folder, _)) = name.rsplit_once('/')
                    && !matches!(self.0.get(folder), Some(Item::Folder))
                {
                    return Err(invalid());
                }
            } else if !name.is_empty() || !matches!(item, Item::File { .. }) {
                return Err(invalid());
            }
            match item {
                Item::Link(target) if !local_link(name, target) => return Err(invalid()),
                Item::File { bytes, .. } => remaining = remaining.checked_sub(bytes.0.len()).ok_or_else(too_large)?,
                _ => {}
            }
        }
        if self.0.is_empty() {
            return Err(invalid());
        }
        Ok(())
    }

    fn write(&self, path: &Path, skill: bool) -> io::Result<()> {
        if skill {
            DirBuilder::new().mode(0o700).create(path)?;
        }
        for (name, item) in &self.0 {
            let file = if skill { path.join(name) } else { path.to_owned() };
            match item {
                Item::Folder => DirBuilder::new().mode(0o700).create(file)?,
                Item::Link(target) => symlink(target, file)?,
                Item::File { bytes, executable } => {
                    let mut out = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(if *executable { 0o700 } else { 0o600 })
                        .open(file)?;
                    out.write_all(&bytes.0)?;
                    out.sync_all()?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn install(&self, root: &Path, name: &str, previous: Option<&Working>) -> io::Result<()> {
        let skill = name.starts_with(SKILL);
        if previous.is_some_and(Working::protected) {
            return Err(io::Error::other("A private entry in this skill prevents replacing it."));
        }
        if self.deleted() && previous.is_none() {
            return match read(root, name, skill)? {
                None => Ok(()),
                Some(_) => Err(io::Error::other("Local files changed. Check the library and refresh.")),
            };
        }
        let folder = parent(root, name, !self.deleted())?;
        let temporary = format!(".lithium-update-{:032x}", u128::from_le_bytes(noise::random_id()?));
        let staged = folder.join(&temporary);
        let destination = root.join(name);
        let clean = || if skill { fs::remove_dir_all(&staged) } else { fs::remove_file(&staged) };
        let prepare = || {
            self.write(&staged, skill)?;
            let relative = staged.strip_prefix(root).unwrap().to_str().ok_or_else(invalid)?;
            if read(root, relative, skill)?.is_none_or(|copy| copy.package != *self) {
                return Err(io::Error::other("Could not verify the incoming version."));
            }
            let flags = if previous.is_some() { RenameFlags::EXCHANGE } else { RenameFlags::NOREPLACE };
            renameat_with(CWD, &staged, CWD, &destination, flags)?;
            Ok(())
        };
        if self.deleted() {
            renameat_with(CWD, &destination, CWD, &staged, RenameFlags::NOREPLACE)?;
        } else if let Err(error) = prepare() {
            let _ = clean();
            return Err(error);
        }
        if let Some(before) = previous {
            // Check the *displaced* copy. An editor may have saved after our scan.
            let relative = staged.strip_prefix(root).unwrap().to_str().ok_or_else(invalid)?;
            if !matches!(read(root,relative,skill), Ok(Some(old)) if !old.protected() && old.package == before.package)
            {
                let flags = if self.deleted() { RenameFlags::NOREPLACE } else { RenameFlags::EXCHANGE };
                renameat_with(CWD, &staged, CWD, &destination, flags)?;
                return Err(io::Error::other("Local files changed. Check the library and refresh."));
            }
            clean()?;
        }
        Ok(())
    }
}

/// Compare the actual files, including removals and executable changes. Show the
/// first differing text line inline. Review copies retain the full contents.
pub(super) fn differences(local: Option<&Package>, others: &[&Package]) -> Vec<ConflictFile> {
    let empty = Package::default();
    let packages: Vec<_> = std::iter::once(local.unwrap_or(&empty)).chain(others.iter().copied()).collect();
    let names: BTreeSet<_> = packages.iter().flat_map(|p| p.0.keys()).collect();
    let mut files = Vec::new();
    for path in names {
        let items: Vec<_> = packages.iter().map(|p| p.0.get(path)).collect();
        if items.iter().all(|i| *i == items[0]) {
            continue;
        }
        let mut texts = items.iter().filter_map(|item| match item {
            Some(Item::File { bytes, .. }) => Some(bytes.0.as_slice()),
            _ => None,
        });
        let first = texts.next().unwrap_or_default();
        let index = texts
            .filter(|other| *other != first)
            .map(|other| first.iter().zip(other).take_while(|(a, b)| a == b).count())
            .min()
            .unwrap_or(0);
        let line = first[..index].iter().filter(|c| **c == b'\n').count();
        let values = items
            .into_iter()
            .map(|item| match item {
                None => "Missing".to_string(),
                Some(Item::Folder) => "Directory".to_string(),
                Some(Item::Link(target)) => format!("Link to {target}"),
                Some(Item::File { bytes, executable }) => {
                    let mode = if *executable { " · executable" } else { "" };
                    let summary = match std::str::from_utf8(&bytes.0) {
                        Ok(text) if !text.contains('\0') => {
                            let value = text.lines().nth(line).unwrap_or("(end of file)");
                            let column = first[..index].rsplit(|c| *c == b'\n').next().unwrap_or_default().len();
                            let start = value.floor_char_boundary(column.saturating_sub(60).min(value.len()));
                            let before = if start > 0 { "…" } else { "" };
                            let tail = &value[start..];
                            let end = tail.floor_char_boundary(tail.len().min(120));
                            let after = if end < tail.len() { "…" } else { "" };
                            format!("Line {} · {before}{}{after}", line + 1, &tail[..end])
                        }
                        _ => format!("Binary · {:.12}", ContentHash(Sha256::digest(&bytes.0).into()).to_string()),
                    };
                    format!("{} B{mode} · {summary}", bytes.0.len())
                }
            })
            .collect();
        files.push(ConflictFile { path: path.clone(), values });
    }
    files
}
