//! Check the names and file metadata again after review, without reading conversations or following links.
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    revision: u64,
    bytes: u64,
    empty: bool,
    nested_checkout: bool,
    pub(super) repository: bool,
    pub(super) conversations: u64,
}

impl Snapshot {
    pub(crate) fn of(path: &Path) -> Result<Self, String> {
        let mut state = DefaultHasher::new();
        let mut snapshot = Self::default();
        snapshot.bytes = snapshot
            .visit(path, &mut state, 0)
            .map_err(|error| format!("Cannot inspect {}: {error}", path.display()))?;
        snapshot.revision = state.finish();
        Ok(snapshot)
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.empty
    }

    pub(crate) fn nested_checkout(&self) -> bool {
        self.nested_checkout
    }

    fn visit(&mut self, path: &Path, state: &mut DefaultHasher, depth: usize) -> io::Result<u64> {
        let meta = path.symlink_metadata()?;
        path.file_name().hash(state);
        (
            meta.dev(),
            meta.ino(),
            meta.mode(),
            meta.len(),
            meta.ctime(),
            meta.ctime_nsec(),
            meta.mtime(),
            meta.mtime_nsec(),
        )
            .hash(state);
        if !meta.is_dir() {
            self.nested_checkout |= depth > 1 && path.ends_with(".git");
            return Ok(meta.len());
        }
        self.repository |= path.ends_with(".git");
        self.nested_checkout |= depth > 2 && path.ends_with(".git/worktrees");
        let mut entries =
            fs::read_dir(path)?.map(|entry| entry.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()?;
        entries.sort_unstable();
        entries.len().hash(state);
        if depth == 0 {
            self.empty = entries.is_empty();
        }
        let mut bytes = 0;
        for name in entries {
            let size = self.visit(&path.join(&name), state, depth + 1)?;
            if depth == 0 && matches!(name.to_str(), Some("threads" | "content" | "terminals")) {
                self.conversations += size;
            }
            bytes += size;
        }
        Ok(bytes)
    }
}
