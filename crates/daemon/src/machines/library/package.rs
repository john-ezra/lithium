//! Validate a package before keeping it on the hub or installing it locally.

use super::{INSTRUCTIONS, Item, Package, SKILL};
use lithium_protocol::{ContentHash, encode};
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Component, Path};

pub(in crate::machines) const LIMIT: usize = 16 * 1024 * 1024;
const COUNT: usize = 4096;

pub(in crate::machines) fn invalid() -> io::Error {
    io::Error::other("Check the file types and relative paths in the library.")
}

pub(in crate::machines) fn too_large() -> io::Error {
    io::Error::other("Keep each skill or document under 16 MiB and 4,096 entries.")
}

pub(in crate::machines) fn component(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !matches!(name, "." | "..")
        && !name.eq_ignore_ascii_case(".git")
        && !name.contains(char::is_control)
}

pub(in crate::machines) fn relative(name: &str) -> bool {
    name.split('/').all(component)
}

// Never follow a link to decide what it points at. Relative links that stay inside the
// package can only refer to other included entries, all subject to the same check.
pub(in crate::machines) fn local_link(name: &str, target: &str) -> bool {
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

impl Package {
    // A document always has one entry, even when empty. A skill has at least
    // its manifest. Only an explicitly confirmed deletion carries no files.
    pub(in crate::machines) fn deleted(&self) -> bool {
        self.0.is_empty()
    }

    pub(in crate::machines) fn digest(&self) -> ContentHash {
        ContentHash(Sha256::digest(encode(self)).into())
    }

    pub(in crate::machines) fn check(&self, skill: bool) -> io::Result<()> {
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
}

pub(in crate::machines) fn provider_synced(name: &str) -> bool {
    name.eq_ignore_ascii_case("synced")
        || name.split(':').next().is_some_and(|prefix| prefix.eq_ignore_ascii_case("anthropic-skills"))
}

pub(in crate::machines) fn valid_unit(unit: &str) -> bool {
    match unit {
        INSTRUCTIONS => true,
        _ if let Some(name) = unit.strip_prefix(SKILL) => {
            component(name) && !name.starts_with('.') && !provider_synced(name)
        }
        _ => unit.starts_with("docs/") && relative(unit) && !unit.contains("/."),
    }
}
