mod library;
pub(in crate::machines::configuration) use library::LibraryFiles;

use super::shown;
use lithium_protocol::configuration::SkillDifference;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, openat, readlinkat, statat};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Item {
    Directory,
    File { hash: [u8; 32], execute: u32 },
    Link(OsString),
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(in crate::machines) struct Package {
    items: BTreeMap<PathBuf, Item>,
    pub name: Option<String>,
    pub problems: Vec<String>,
}

impl Package {
    pub fn read(root: &Path) -> io::Result<Self> {
        let directory = File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(root)?;
        let package = Self::inspect(&directory, root);
        if let Some(problem) = package.problems.first() {
            return Err(io::Error::other(format!("{} · {problem}", shown(root))));
        }
        Ok(package)
    }

    pub fn files(&self) -> Vec<String> {
        self.items
            .iter()
            .map(|(path, item)| match item {
                Item::Directory => format!("{}/", shown(path)),
                Item::Link(target) => format!("{} → {}", shown(path), shown(Path::new(target))),
                Item::File { execute, .. } if *execute != 0 => format!("{} · executable", shown(path)),
                _ => shown(path),
            })
            .collect()
    }

    pub fn revision(&self) -> String {
        let mut digest = Sha256::new();
        for (path, item) in &self.items {
            digest.update(path.as_os_str().as_bytes());
            match item {
                Item::Directory => digest.update(b"\0D"),
                Item::File { hash, execute } => {
                    digest.update(b"\0F");
                    digest.update(hash);
                    digest.update(execute.to_be_bytes());
                }
                Item::Link(target) => {
                    digest.update(b"\0L");
                    digest.update(target.as_bytes());
                    digest.update([0]);
                }
            }
        }
        lithium_protocol::ContentHash(digest.finalize().into()).to_string()
    }

    /// Absolute links inside the source must still lead inside the copy after the move.
    pub fn portable(&self, root: &Path) -> Self {
        let mut package = self.clone();
        for (path, item) in &mut package.items {
            if let Item::Link(target) = item
                && let Ok(relative) = Path::new(target).strip_prefix(root)
            {
                let up = PathBuf::from_iter(path.parent().unwrap().components().map(|_| ".."));
                *target = up.join(".").join(relative).into_os_string();
            }
        }
        package
    }

    /// Copy only inventoried entries. A parent replaced with a link during the copy cannot redirect a read.
    pub fn copy_to(&self, source: &Path, destination: &Path) -> io::Result<()> {
        self.copy_files(source, destination)?;
        if !self.identical(&Self::read(destination)?) {
            return Err(io::Error::other("The staged package differs from the reviewed version."));
        }
        Ok(())
    }

    fn copy_files(&self, source: &Path, destination: &Path) -> io::Result<()> {
        let root = File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(source)?;
        let flags = OFlags::CLOEXEC | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        for (path, item) in &self.items {
            let to = destination.join(path);
            match item {
                Item::Directory => fs::DirBuilder::new().mode(0o700).create(to)?,
                Item::Link(target) => symlink(target, to)?,
                Item::File { .. } => {
                    let mut parent = root.try_clone()?;
                    for part in path.parent().unwrap() {
                        parent = File::from(openat(&parent, part, flags | OFlags::DIRECTORY, Mode::empty())?);
                    }
                    let mut file = File::from(openat(&parent, path.file_name().unwrap(), flags, Mode::empty())?);
                    let metadata = file.metadata()?;
                    if !metadata.is_file() {
                        return Err(io::Error::other("The source changed during the copy."));
                    }
                    let mut copy = File::options().create_new(true).write(true).mode(0o600).open(to)?;
                    io::copy(&mut file, &mut copy)?;
                    copy.set_permissions(fs::Permissions::from_mode(metadata.mode() & 0o777))?;
                    copy.sync_all()?;
                }
            }
        }
        Ok(())
    }

    pub fn inspect(directory: &File, root: &Path) -> Self {
        let mut package = Self::default();
        if let Err(error) = package.visit(directory, Path::new(""), 0) {
            package.problems.push(error.to_string());
        }
        package.problems.extend(package.link_problems(root));
        if package.problems.is_empty() && !package.items.contains_key(Path::new("SKILL.md")) {
            package.problems.push("Missing SKILL.md".into());
        }
        package.problems.sort();
        package
    }

    fn link_problems(&self, root: &Path) -> Vec<String> {
        let mut problems = Vec::new();
        for (path, item) in &self.items {
            if let Item::Link(target) = item {
                let mut parent = path.parent().unwrap().to_owned();
                match self.resolve(root, &mut parent, Path::new(target), &mut 40) {
                    Err(problem) => problems.push(format!("{} · {problem}", shown(path))),
                    Ok(())
                        if path == Path::new("SKILL.md")
                            && !matches!(self.items.get(&parent), Some(Item::File { .. })) =>
                    {
                        problems.push("SKILL.md must point to a regular file".into());
                    }
                    Ok(()) => {}
                }
            }
        }
        problems
    }

    // Open each component relative to its already-open parent. A replaced directory must never redirect a read.
    fn visit(&mut self, directory: &File, parent: &Path, depth: usize) -> io::Result<()> {
        if depth > 128 {
            return Err(io::Error::other("Too many nested folders"));
        }
        let before = directory.metadata()?.modified()?;
        for entry in Dir::read_from(directory)? {
            let entry = entry?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            if name == "." || name == ".." || name.eq_ignore_ascii_case(".git") {
                continue;
            }
            let path = parent.join(name);
            if let Err(error) = self.item(directory, name, &path, depth) {
                self.problems.push(format!("{} · {error}", shown(&path)));
            }
        }
        if directory.metadata()?.modified()? != before {
            return Err(io::Error::other("Folder changed during inspection"));
        }
        Ok(())
    }

    fn item(&mut self, directory: &File, name: &OsStr, path: &Path, depth: usize) -> io::Result<()> {
        let info = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let kind = FileType::from_raw_mode(info.st_mode);
        let flags = OFlags::CLOEXEC | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let item = match kind {
            FileType::Symlink => {
                let target = readlinkat(directory, name, Vec::new())?;
                Item::Link(OsString::from_vec(target.into_bytes()))
            }
            FileType::Directory if path == Path::new("SKILL.md") => return Err(io::Error::other("Expected a file")),
            FileType::Directory => {
                let folder = File::from(openat(directory, name, flags | OFlags::DIRECTORY, Mode::empty())?);
                self.visit(&folder, path, depth + 1)?;
                Item::Directory
            }
            FileType::RegularFile => {
                let file = File::from(openat(directory, name, flags, Mode::empty())?);
                let mut header = Vec::new();
                let item = fingerprint(file, (path == Path::new("SKILL.md")).then_some(&mut header))?;
                if !header.is_empty() {
                    self.name = declared_name(&header);
                }
                item
            }
            _ => return Err(io::Error::other("Not a regular file")),
        };
        self.items.insert(path.to_owned(), item);
        Ok(())
    }

    // Resolve only against the inventory. Even a chain that leaves the package and comes back must stop at its edge.
    fn resolve(&self, root: &Path, at: &mut PathBuf, target: &Path, left: &mut u8) -> Result<(), &'static str> {
        const OUTSIDE: &str = "Link outside the package";
        let target = if target.is_absolute() {
            at.clear();
            target.strip_prefix(root).map_err(|_| OUTSIDE)?
        } else {
            target
        };
        for component in target.components() {
            if matches!(self.items.get(at), Some(Item::File { .. })) {
                return Err("Broken link");
            }
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    if !at.pop() {
                        return Err(OUTSIDE);
                    }
                }
                Component::Normal(name) => {
                    at.push(name);
                    match self.items.get(at) {
                        Some(Item::Link(next)) => {
                            *left = left.checked_sub(1).ok_or("Link loop or too many links")?;
                            at.pop();
                            self.resolve(root, at, Path::new(next), left)?;
                        }
                        Some(_) => {}
                        None => return Err("Broken or unreadable link"),
                    }
                }
                _ => return Err(OUTSIDE),
            }
        }
        Ok(())
    }

    pub fn identical(&self, other: &Self) -> bool {
        self.problems.is_empty() && other.problems.is_empty() && self.items == other.items
    }

    pub fn differences(versions: &[Self]) -> Vec<SkillDifference> {
        let complete: Vec<_> = versions.iter().filter(|v| v.problems.is_empty()).collect();
        if complete.len() < 2 {
            return Vec::new();
        }
        let paths: BTreeSet<_> = complete.iter().flat_map(|package| package.items.keys()).collect();
        let mut differences = Vec::new();
        for path in paths {
            let mut reasons = BTreeSet::new();
            let first = complete[0].items.get(path);
            for package in &complete[1..] {
                let other = package.items.get(path);
                if first == other {
                    continue;
                }
                match (first, other) {
                    (Some(Item::File { hash, execute }), Some(Item::File { hash: h, execute: x })) => {
                        if hash != h {
                            reasons.insert("contents");
                        }
                        if execute != x {
                            reasons.insert("execute permission");
                        }
                    }
                    (None, _) | (_, None) => {
                        reasons.insert("missing in some versions");
                    }
                    (Some(Item::Link(_)), Some(Item::Link(_))) => {
                        reasons.insert("link target");
                    }
                    _ => {
                        reasons.insert("file type");
                    }
                }
            }
            if !reasons.is_empty() {
                differences.push(SkillDifference {
                    path: shown(path),
                    reason: reasons.into_iter().collect::<Vec<_>>().join(", "),
                });
            }
        }
        differences
    }
}

fn fingerprint(mut file: File, header: Option<&mut Vec<u8>>) -> io::Result<Item> {
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(io::Error::other("Not a regular file"));
    }
    let mut digest = Sha256::new();
    let mut bytes = 0;
    if let Some(header) = header {
        bytes += (&mut file).take(16 * 1024).read_to_end(header)? as u64;
        digest.update(header);
    }
    let mut chunk = [0; 32 * 1024];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        digest.update(&chunk[..n]);
    }
    let after = file.metadata()?;
    if bytes != before.len() || (before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec()) {
        return Err(io::Error::other("File changed during inspection"));
    }
    Ok(Item::File { hash: digest.finalize().into(), execute: before.mode() & 0o111 })
}

pub(super) fn declared_name(header: &[u8]) -> Option<String> {
    let mut lines = header.split(|&byte| byte == b'\n');
    if lines.next()?.trim_ascii() != b"---" {
        return None;
    }
    for line in lines {
        let line = std::str::from_utf8(line).ok()?;
        if line.trim_end() == "---" {
            break;
        }
        if let Some(name) = line.strip_prefix("name:") {
            let name = name.split(" #").next()?.trim().trim_matches(['\'', '"']);
            return (!name.is_empty() && name.len() <= 256 && !name.contains(char::is_control))
                .then(|| name.to_owned());
        }
    }
    None
}
