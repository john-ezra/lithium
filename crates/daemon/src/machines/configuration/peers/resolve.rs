//! A review is a snapshot of one complete unit. The daemon repeats discovery under
//! the same lock as a peer exchange before it can publish the user's choice.

use super::{
    Configuration, Machines, Packet, PublicKey, Record, Roster, SKILL, Settings,
    files::{self, Working},
    noise, source,
};
use crate::machines::library::Package;
use lithium_protocol::configuration::{Conflict, ConflictKey, Resolution, ResolutionChoice as Pick, Resolve};
use lithium_protocol::{ContentHash, encode};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use sha2::{Digest, Sha256};
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

pub(super) struct Dispute {
    pub record: Record,
    pub working: Option<Working>,
    pub key: PublicKey,
    pub editor: bool,
}

pub(super) fn author(roster: &Roster, here: PublicKey, key: PublicKey) -> &str {
    if key == here {
        roster.of(&here).map(|m| m.entry.name.as_str()).filter(|name| !name.is_empty()).unwrap_or("This machine")
    } else {
        roster.of(&key).and_then(|m| m.here.as_ref()).map_or("Former member", |l| &l.name)
    }
}

fn changed() -> io::Error {
    io::Error::other("The conflict or the files changed. Refresh and review again.")
}

const MERGES: &str = "library-merges";

impl Configuration {
    pub(in crate::machines::configuration) fn holds_merge(&self, folder: &str) -> bool {
        let Some(parent) = Path::new(folder).parent() else { return false };
        parent.ends_with(MERGES) && self.merge_directory().is_ok_and(|root| parent == root)
    }

    fn merge_directory(&self) -> io::Result<PathBuf> {
        Ok(self.home.userdata().canonicalize()?.join(MERGES))
    }

    pub(in crate::machines::configuration) fn resolve(
        &self,
        settings: &Settings,
        machines: &Machines,
        roster: &Roster,
        action: Resolve,
    ) -> io::Result<Option<Box<Conflict>>> {
        let (unit, reviewed) = match &action {
            Resolve::Review(unit) => (unit, None),
            Resolve::Prepare(key) | Resolve::Preview { key, .. } | Resolve::Accept(Resolution { key, .. }) => {
                (&key.unit, Some(key.revision))
            }
        };
        let round = self.round(settings, machines, roster, Packet::default(), Some(unit));
        let Dispute { mut record, working, key: me, editor } = round.selected.ok_or_else(changed)?;
        if !record.conflict(editor) {
            return Err(changed());
        }
        if !editor && reviewed.is_some() {
            return Err(io::Error::other("Choose a version on an editable machine."));
        }
        let (root, library) = settings.approved_library()?;
        let name = &record.name;
        let mut versions = record.versions(editor);
        // An acknowledgement may move the same version from a draft to the accepted
        // list. Keep the numbers stable across that transition.
        versions.sort_by_key(|v| (v.revision.digest.0, v.revision.author));
        let local = working.as_ref().map(|w| &w.package);
        let revisions: Vec<_> = versions.iter().map(|v| &v.revision).collect();
        let identity = (root, library, name, revisions, local.map(Package::digest));
        let revision = ContentHash(Sha256::digest(encode(&identity)).into());
        if reviewed.is_some_and(|prior| prior != revision) {
            return Err(changed());
        }
        let key = ConflictKey { unit: unit.clone(), revision };
        let folder = self.merge_directory()?.join(revision.to_string());
        if source::projected(&folder)? != folder {
            return Err(io::Error::other("The merge folder points elsewhere."));
        }
        let common = editor && local.is_some_and(|p| record.common(p));
        let copies: Vec<_> = versions.iter().map(|v| &v.package).collect();
        if matches!(action, Resolve::Prepare(_)) && !folder.try_exists()? {
            prepare(&folder, name, local, common, &copies)?;
        }
        let workspace = if editor && folder.is_dir() {
            Some(folder.to_str().ok_or_else(|| io::Error::other("Use a UTF-8 folder for merges."))?.to_string())
        } else {
            None
        };
        let (files, preview) = match &action {
            Resolve::Review(_) | Resolve::Prepare(_) => (files::differences(local, &copies), None),
            Resolve::Preview { choice, .. } | Resolve::Accept(Resolution { choice, .. }) => {
                let merged;
                let deletion = Package::default();
                let package = match choice {
                    Pick::Delete if copies.iter().any(|p| p.deleted()) => &deletion,
                    Pick::Delete => return Err(changed()),
                    Pick::Local => local.ok_or_else(changed)?,
                    Pick::Version(i) => copies.get(*i).copied().filter(|p| !p.deleted()).ok_or_else(changed)?,
                    Pick::Merged => {
                        merged = files::read(&folder.join("merged"), name, name.starts_with(SKILL))?
                            .ok_or_else(|| io::Error::other("The merged copy is missing."))?;
                        if merged.protected() {
                            return Err(io::Error::other("Remove Git data and external links from the merged copy."));
                        }
                        &merged.package
                    }
                };
                let resolution = Resolution { key: key.clone(), choice: *choice, digest: package.digest() };
                if let Resolve::Accept(approved) = &action {
                    if approved != &resolution {
                        return Err(changed());
                    }
                    let archive = self.file.with_file_name("library-peers").join(library);
                    record.publish(me, package.clone(), root, working.as_ref(), &archive)?;
                    return Ok(None);
                }
                (files::differences(local, &[package]), Some(resolution))
            }
        };
        Ok(Some(Box::new(Conflict {
            key,
            name: name.clone(),
            editable: editor,
            deletions: copies.iter().enumerate().filter_map(|(i, p)| p.deleted().then_some(i)).collect(),
            local: local.is_some(),
            local_version: copies.iter().position(|p| Some(*p) == local),
            versions: versions.iter().map(|v| author(roster, me, v.revision.author).to_owned()).collect(),
            workspace,
            common,
            files,
            preview,
        })))
    }
}

// Publish the folder only once all copies are verified. Revisiting the same
// conflict after cancel or restart must not reset a user's unfinished merge.
fn prepare(folder: &Path, name: &str, local: Option<&Package>, common: bool, versions: &[&Package]) -> io::Result<()> {
    let temp = folder.with_file_name(format!(".merge-{:032x}", u128::from_le_bytes(noise::random_id()?)));
    DirBuilder::new().mode(0o700).recursive(true).create(&temp)?;
    let copy = |label: &str, package: &Package| {
        let destination = temp.join(label);
        DirBuilder::new().mode(0o700).create(&destination)?;
        package.install(&destination, name, None)
    };
    let publish = || -> io::Result<()> {
        if let Some(local) = local {
            copy("local", local)?;
            if common {
                copy("common", local)?;
            }
        }
        for (i, package) in versions.iter().enumerate() {
            copy(&format!("version-{}", i + 1), package)?;
        }
        let first = local.or_else(|| versions.iter().copied().find(|p| !p.deleted())).ok_or_else(changed)?;
        copy("merged", first)?;
        renameat_with(CWD, &temp, CWD, folder, RenameFlags::NOREPLACE)?;
        Ok(())
    };
    if let Err(error) = publish() {
        let _ = fs::remove_dir_all(temp);
        return Err(error);
    }
    Ok(())
}
