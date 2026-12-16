use super::{Settings, source};
use lithium_protocol::configuration::Providers;
use lithium_protocol::{Bytes, ContentHash, encode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const LIMIT: usize = 16 * 1024 * 1024;
const COUNT: usize = 4096;

#[derive(Serialize, Deserialize)]
pub(in crate::machines) struct Bundle {
    pub(super) instructions: Option<String>,
    pub(super) providers: Providers,
    files: BTreeMap<String, File>,
}

#[derive(Serialize, Deserialize)]
struct File {
    bytes: Bytes,
    executable: bool,
}

fn invalid() -> io::Error {
    io::Error::other("Invalid agent configuration file or path.")
}

fn too_large() -> io::Error {
    io::Error::other("Share at most 4096 files and 16 MiB per machine.")
}

fn safe(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains('/') && !name.contains(char::is_control)
}

impl Settings {
    pub(super) fn providers(&self) -> Providers {
        self.providers
            .iter()
            .filter(|(name, _)| self.enabled.contains(*name))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    fn root(&self) -> io::Result<&Path> {
        self.source.as_deref().ok_or_else(invalid)
    }

    // Only names present in the outgoing tree belong in a provider's exclusion list.
    fn selected(&self, home: &Path, omitted: &BTreeSet<String>) -> io::Result<(Providers, Vec<String>)> {
        let folder = source::inspect(self.root()?, home)?;
        if self.instructions.as_ref().is_some_and(|name| !folder.documents.contains(name)) {
            return Err(io::Error::other("The selected instructions are missing."));
        }
        let mut providers = self.providers();
        let skills: Vec<_> = folder
            .skills
            .into_iter()
            .filter(|name| !omitted.contains(name) && providers.values().any(|excluded| !excluded.contains(name)))
            .collect();
        for excluded in providers.values_mut() {
            excluded.retain(|name| skills.contains(name));
        }
        Ok((providers, skills))
    }

    pub(super) fn bundle(&self, home: &Path, omitted: &BTreeSet<String>) -> io::Result<Bundle> {
        let (providers, skills) = self.selected(home, omitted)?;
        let files = self.files(skills, false)?;
        Bundle::read(self.root()?, self.instructions.clone(), providers, files)
    }

    pub(super) fn unchanged(&self) -> io::Result<bool> {
        let Some(replica) = &self.replica else { return Ok(true) };
        let root = self.root()?;
        let files = self.files(vec![], true)?;
        if files.keys().ne(replica.names.iter()) {
            return Ok(false);
        }
        Ok(Bundle::read(root, self.instructions.clone(), self.providers(), files)?.digest() == replica.digest)
    }

    pub(super) fn stamp(&self, home: &Path) -> io::Result<ContentHash> {
        let mut hash = Sha256::new();
        let mut enabled = self.destinations.values().filter(|d| d.enabled);
        let mut omitted = enabled.next().map(|d| d.excluded.clone()).unwrap_or_default();
        for destination in enabled {
            omitted.retain(|name| destination.excluded.contains(name));
        }
        let (_, skills) = self.selected(home, &omitted)?;
        for (name, meta) in self.files(skills, false)? {
            use std::os::unix::fs::MetadataExt;
            hash.update(name.as_bytes());
            for n in [meta.ino(), meta.len(), meta.ctime() as u64, meta.ctime_nsec() as u64] {
                hash.update(n.to_le_bytes());
            }
        }
        Ok(ContentHash(hash.finalize().into()))
    }

    // A source is an allowlist. When verifying a copy, even additions outside that list must prevent removal.
    fn files(&self, skills: Vec<String>, verify: bool) -> io::Result<BTreeMap<String, fs::Metadata>> {
        let root = self.root()?;
        if !root.symlink_metadata()?.is_dir() {
            return Err(invalid());
        }
        let mut files = BTreeMap::new();
        let mut pending = Vec::new();
        if verify {
            pending.push(PathBuf::new());
        } else {
            if let Some(name) = &self.instructions {
                files.insert(name.clone(), root.join(name).symlink_metadata()?);
            }
            if root.join("docs").symlink_metadata().is_ok_and(|m| m.is_dir()) {
                pending.push(PathBuf::from("docs"));
            }
            for skill in skills {
                if !safe(&skill) {
                    return Err(invalid());
                }
                pending.push(Path::new("skills").join(skill));
            }
        }
        while let Some(folder) = pending.pop() {
            let dir = root.join(&folder);
            if !dir.symlink_metadata()?.is_dir() {
                return Err(invalid());
            }
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let name = entry.file_name().into_string().map_err(|_| invalid())?;
                let meta = entry.metadata()?;
                if !safe(&name) || !(meta.is_dir() || meta.is_file()) {
                    if verify {
                        return Err(invalid());
                    }
                    continue;
                }
                let relative = folder.join(name);
                if meta.is_dir() {
                    pending.push(relative);
                } else {
                    files.insert(relative.into_os_string().into_string().map_err(|_| invalid())?, meta);
                    if files.len() > COUNT {
                        return Err(too_large());
                    }
                }
            }
        }
        Ok(files)
    }
}

impl Bundle {
    fn read(
        root: &Path,
        instructions: Option<String>,
        providers: Providers,
        entries: BTreeMap<String, fs::Metadata>,
    ) -> io::Result<Self> {
        let mut files = BTreeMap::new();
        let mut remaining = LIMIT;
        for (name, meta) in entries {
            if !meta.is_file() {
                return Err(invalid());
            }
            if meta.len() > remaining as u64 {
                return Err(too_large());
            }
            let path = root.join(&name);
            if !path.canonicalize()?.starts_with(root.canonicalize()?) {
                return Err(invalid());
            }
            let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
            let mut bytes = Vec::new();
            file.take(remaining as u64 + 1).read_to_end(&mut bytes)?;
            remaining = remaining.checked_sub(bytes.len()).ok_or_else(too_large)?;
            files.insert(name, File { bytes: Bytes(bytes), executable: meta.permissions().mode() & 0o111 != 0 });
        }
        Ok(Self { instructions, providers, files })
    }

    pub(super) fn names(&self) -> BTreeSet<String> {
        self.files.keys().cloned().collect()
    }

    pub(super) fn digest(&self) -> ContentHash {
        ContentHash(Sha256::digest(encode(self)).into())
    }

    pub(super) fn write(&self, root: &Path) -> io::Result<()> {
        if self.files.len() > COUNT || self.files.values().map(|f| f.bytes.0.len()).sum::<usize>() > LIMIT {
            return Err(too_large());
        }
        if let Some(name) = &self.instructions
            && (!safe(name) || !name.ends_with(".md") || !self.files.contains_key(name))
        {
            return Err(invalid());
        }
        for (name, file) in &self.files {
            if !name.split('/').all(safe)
                || !(Some(name) == self.instructions.as_ref()
                    || name.starts_with("docs/")
                    || name.starts_with("skills/"))
            {
                return Err(invalid());
            }
            let path = root.join(name);
            fs::DirBuilder::new().mode(0o700).recursive(true).create(path.parent().ok_or_else(invalid)?)?;
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(if file.executable { 0o700 } else { 0o600 })
                .open(path)?;
            out.write_all(&file.bytes.0)?;
            out.sync_all()?;
        }
        Ok(())
    }
}
