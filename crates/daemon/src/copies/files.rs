//! Capture source files and build a fresh isolated folder without following links out of either tree.

#[cfg(all(test, unix))]
mod tests;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use crate::{Git, private_files};
use lithium_protocol::{ContentHash, environment::suggested_file};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use unicode_normalization::UnicodeNormalization;
#[cfg(unix)]
use unix::Root;
#[cfg(windows)]
use windows::Root;

pub(super) const LIMIT: usize = 512 * 1024 * 1024;
const COUNT: usize = 100_000;
const TOO_LARGE: &str = "A working copy can carry at most 512 MiB and 100,000 files.";

pub(super) type Manifest = BTreeMap<String, Entry>;
pub(super) type Blobs = BTreeMap<String, Vec<u8>>;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Entry {
    pub hash: String,
    pub executable: bool,
    pub link: bool,
}

pub(super) fn digest(bytes: &[u8]) -> String {
    ContentHash(Sha256::digest(bytes).into()).to_string()
}

impl Entry {
    fn of(bytes: &[u8], executable: bool, link: bool) -> Self {
        Self { hash: digest(bytes), executable, link }
    }

    fn keep(bytes: Vec<u8>, executable: bool, link: bool, blobs: &mut Blobs) -> Self {
        let entry = Self::of(&bytes, executable, link);
        blobs.entry(entry.hash.clone()).or_insert(bytes);
        entry
    }

    fn bytes<'a>(&self, blobs: &'a Blobs) -> Result<&'a [u8], String> {
        blobs
            .get(&self.hash)
            .filter(|bytes| digest(bytes) == self.hash)
            .map(Vec::as_slice)
            .ok_or_else(|| "File contents are missing or damaged. Try making the copy again.".to_owned())
    }
}

fn key(path: &str) -> String {
    // Lowercasing alone misses names such as σ and ς that APFS treats as the same.
    if path.is_ascii() {
        return path.to_ascii_lowercase();
    }
    unicase::UniCase::new(path.nfd().collect::<String>()).to_folded_case().nfd().collect()
}

// Selected private inputs are prepared separately before the project setup command runs.
fn reserved(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".worktrees"
            | ".ssh"
            | ".aws"
            | ".gnupg"
            | ".kube"
            | ".secrets"
            | ".netrc"
            | ".npmrc"
            | ".pypirc"
            | ".git-credentials"
            | "id_rsa"
            | "id_ed25519"
            | "credentials.json"
            | "secrets.json"
            | "secrets.toml"
            | "secrets.yaml"
            | "secrets.yml"
    ) || name.starts_with(".lithium-private-")
        || name.starts_with(".lithium-copy-")
        || suggested_file(name)
        || [".p12", ".pfx", ".key", ".pem", ".keystore"].iter().any(|suffix| name.ends_with(suffix))
}

fn output(name: &str) -> bool {
    matches!(
        name,
        "node_modules"
            | "target"
            | "build"
            | "dist"
            | "deriveddata"
            | "__pycache__"
            | "coverage"
            | ".build"
            | ".venv"
            | ".cache"
            | ".gradle"
            | ".turbo"
            | ".next"
            | ".pytest_cache"
            | ".ds_store"
    )
}

pub(super) fn validate_paths(manifest: &Manifest, private: &[String]) -> Result<(), String> {
    if manifest.len() > COUNT {
        return Err(TOO_LARGE.into());
    }
    let blocked: BTreeSet<_> = private.iter().map(|p| key(p)).collect();
    for (path, entry) in manifest {
        private_files::validate(path)?;
        let normalized = key(path);
        if normalized.split('/').any(reserved)
            || blocked.contains(&normalized)
            || ancestors(path).any(|part| manifest.contains_key(part) || blocked.contains(&key(part)))
            || entry.link && entry.executable
            || entry.hash.parse::<ContentHash>().is_err()
        {
            return Err(format!("Invalid working copy entry for {path}."));
        }
    }
    Ok(())
}

fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(|(i, _)| &path[..i])
}

pub(super) fn capture(git: &Git, root: &Path, private: &[String]) -> Result<(Manifest, Blobs, Vec<String>), String> {
    let mut snapshot = Snapshot {
        root,
        git,
        directory: Root::open(root, false)?,
        private: private.iter().map(|p| key(p)).collect(),
        files: Manifest::new(),
        blobs: Blobs::new(),
        repositories: Vec::new(),
        remaining: LIMIT,
    };
    snapshot.visit(root, "", None, false)?;
    validate_paths(&snapshot.files, private)?;
    // A relative link may point only at another file we actually copied. Never inspect
    // targets outside the folder or follow another link to resolve one.
    let mut skip = Vec::new();
    for (path, entry) in snapshot.files.iter().filter(|(_, entry)| entry.link) {
        let target = link_target(path, &snapshot.blobs[&entry.hash]);
        if !target.is_some_and(|target| snapshot.files.get(&target).is_some_and(|file| !file.link)) {
            skip.push(path.clone());
        }
    }
    if !skip.is_empty() {
        for path in skip {
            snapshot.files.remove(&path);
        }
        let used: BTreeSet<_> = snapshot.files.values().map(|file| &file.hash).collect();
        snapshot.blobs.retain(|hash, _| used.contains(hash));
    }
    snapshot.repositories.sort();
    Ok((snapshot.files, snapshot.blobs, snapshot.repositories))
}

struct Snapshot<'a> {
    root: &'a Path,
    git: &'a Git,
    directory: Root,
    private: BTreeSet<String>,
    files: Manifest,
    blobs: Blobs,
    repositories: Vec<String>,
    remaining: usize,
}

impl Snapshot<'_> {
    fn visit(
        &mut self,
        folder: &Path,
        prefix: &str,
        inherited: Option<&BTreeMap<String, bool>>,
        tracked_only: bool,
    ) -> Result<(), String> {
        let listed;
        let relative = prefix.trim_end_matches('/');
        let repository = match folder.join(".git").symlink_metadata() {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.to_string()),
        };
        if repository {
            if !self.git.source_checkout(self.root, folder)? {
                if prefix.is_empty() {
                    return Err(format!("Cannot verify the checkout in {}.", folder.display()));
                }
                return Ok(());
            }
            self.repositories.push(relative.to_owned());
        }
        let allowed = if prefix.is_empty() || repository {
            listed = self.git.source_files(folder)?.map(|files| {
                let mut names = BTreeMap::<String, bool>::new();
                for (file, tracked) in files {
                    let path = format!("{prefix}{}", file.trim_end_matches('/'));
                    for part in ancestors(&path).chain([path.as_str()]) {
                        *names.entry(part.to_owned()).or_default() |= tracked;
                    }
                }
                names
            });
            listed.as_ref()
        } else {
            inherited
        };
        let failed = |e: std::io::Error| format!("Cannot read {}. {e}", folder.display());
        for item in std::fs::read_dir(folder).map_err(failed)? {
            let item = item.map_err(failed)?;
            let name = item.file_name().into_string().map_err(|_| "A file name is not valid UTF-8.")?;
            let path = format!("{prefix}{name}");
            let lower = key(&name);
            if reserved(&lower) || self.private.contains(&key(&path)) {
                continue;
            }
            let kind = item.file_type().map_err(failed)?;
            let listed = allowed.and_then(|names| names.get(&path));
            let ignored = allowed.is_some() && listed.is_none();
            // An outer repository may ignore its independent children. Only check the marker
            // at this very directory, never search ignored folders or generated trees.
            let generated = tracked_only || output(&lower);
            let independent =
                ignored && !generated && kind.is_dir() && item.path().join(".git").symlink_metadata().is_ok();
            let restricted = generated || ignored && !independent;
            if restricted && listed != Some(&true) {
                continue;
            }
            private_files::validate(&path)?;
            if kind.is_dir() {
                self.visit(&item.path(), &format!("{path}/"), allowed, restricted)?;
            } else if kind.is_file() || kind.is_symlink() {
                let (bytes, executable, link) = self
                    .directory
                    .read(&path)
                    .map_err(failed)?
                    .ok_or_else(|| format!("{path} changed while it was being copied."))?;
                self.remaining = self.remaining.checked_sub(bytes.len()).ok_or(TOO_LARGE)?;
                if self.files.len() == COUNT {
                    return Err(TOO_LARGE.into());
                }
                self.files.insert(path, Entry::keep(bytes, executable, link, &mut self.blobs));
            }
        }
        Ok(())
    }
}

// Only leading parent steps are safe. In a/b/../c the b component could be a link.
fn link_target(path: &str, target: &[u8]) -> Option<String> {
    let mut parts: Vec<_> = path.split('/').collect();
    parts.pop()?;
    let mut nested = false;
    for part in std::str::from_utf8(target).ok()?.split('/') {
        match part {
            ".." if !nested => {
                parts.pop()?;
            }
            "." => (),
            "" | ".." => return None,
            name => {
                nested = true;
                parts.push(name);
            }
        }
    }
    let resolved = parts.join("/");
    private_files::validate(&resolved).ok()?;
    (!key(&resolved).split('/').any(reserved)).then_some(resolved)
}

fn check_contents(manifest: &Manifest, blobs: &Blobs) -> Result<(), String> {
    let mut remaining = LIMIT;
    for (path, entry) in manifest {
        let bytes = entry.bytes(blobs)?;
        remaining = remaining.checked_sub(bytes.len()).ok_or(TOO_LARGE)?;
        if entry.link
            && !link_target(path, bytes).is_some_and(|name| manifest.get(&name).is_some_and(|file| !file.link))
        {
            return Err(format!("{path} points outside the working copy."));
        }
    }
    Ok(())
}

// Check directory components too, before writing any files in the destination.
fn check_names<'a>(directory: &Root, paths: impl Iterator<Item = &'a String>) -> Result<(), String> {
    let mut seen = BTreeMap::new();
    for path in paths.flat_map(|path| ancestors(path).chain([path.as_str()])) {
        if let Some(other) = seen.insert(key(path), path)
            && other != path
            && directory.aliases(other, path).map_err(|e| e.to_string())?
        {
            return Err(format!("This folder cannot distinguish {other} from {path}. Choose distinct names."));
        }
    }
    Ok(())
}

/// The destination is new, possibly with Git metadata prepared by the caller. Never overlay
/// an existing file. A repeated call may find a matching file from the first attempt.
pub(super) fn materialize(root: &Path, manifest: &Manifest, blobs: &Blobs) -> Result<(), String> {
    validate_paths(manifest, &[])?;
    check_contents(manifest, blobs)?;
    let folder = Root::open(root, true)?;
    check_names(&folder, manifest.keys())?;
    for (path, entry) in manifest {
        folder.create(path, &blobs[&entry.hash], entry).map_err(|e| format!("Cannot prepare {path}. {e}"))?;
    }
    // Filesystems can fold names differently from Unicode. Check the actual entries
    // before handing off the copy, including each distinct parent directory.
    #[cfg(unix)]
    {
        let mut seen = BTreeMap::new();
        let mut parents = BTreeSet::new();
        for path in manifest.keys() {
            for name in ancestors(path).filter(|part| parents.insert(*part)).chain([path.as_str()]) {
                let id = folder.identity(name).map_err(|e| format!("Cannot verify {name}. {e}"))?;
                if let Some(other) = seen.insert(id, name) {
                    return Err(format!("This folder cannot distinguish {other} from {name}. Choose distinct names."));
                }
            }
        }
    }
    Ok(())
}
