//! Local absence is a question, never a revision. An explicit group decision
//! uses the same causal history and live-file checks as conflict resolution.

use super::{Configuration, Machines, Partner, Record, Roster, Settings, files::Working, resolve::Dispute};
use crate::machines::library::Package;
use lithium_protocol::configuration::{ConflictKey, LibraryItem, LibraryItemState};
use lithium_protocol::{ContentHash, encode};
use sha2::{Digest, Sha256};
use std::io;
use std::path::Path;

pub(in crate::machines::configuration) enum Removal {
    Delete,
    Restore(Option<usize>),
}

impl Record {
    pub(super) fn item(
        &self,
        unit: &str,
        root: &Path,
        library: &str,
        working: Option<&Working>,
        editor: bool,
    ) -> Option<LibraryItem> {
        if working.is_some_and(Working::protected) || !editor && self.unpublished() {
            return None;
        }
        let versions = self.versions(editor);
        let version = versions.first();
        let state = match working {
            Some(w) if editor && version.is_some_and(|v| w.package == v.package) => LibraryItemState::Present,
            Some(_) => return None,
            None if version.is_none_or(|v| v.package.deleted()) => LibraryItemState::Deleted,
            None => LibraryItemState::Missing,
        };
        let recovery = if state == LibraryItemState::Deleted && editor { self.recovery() } else { vec![] };
        if state == LibraryItemState::Deleted && recovery.is_empty() {
            return None;
        }
        let revisions: Vec<_> = versions.iter().map(|v| &v.revision).collect();
        let identity = (root, library, &self.name, state, revisions, self.publication, self.recovery_ids());
        let revision = ContentHash(Sha256::digest(encode(&identity)).into());
        let key = ConflictKey { unit: unit.to_owned(), revision };
        Some(LibraryItem { key, state, name: self.name.clone(), recovery })
    }
}

impl Configuration {
    pub(in crate::machines::configuration) fn removal(
        &self,
        settings: &Settings,
        machines: &Machines,
        roster: &Roster,
        key: ConflictKey,
        action: Removal,
    ) -> io::Result<&'static str> {
        let changed = || io::Error::other("The library or the files changed. Refresh and review again.");
        let round = self.round(settings, machines, roster, Partner::Inspect, Some(&key.unit));
        let item = round.items.iter().find(|i| i.key == key).ok_or_else(changed)?;
        let Dispute { mut record, working, key: me, editor } = round.selected.ok_or_else(changed)?;
        let (root, library) = settings.approved_library()?;
        let archive = self.history(library);
        match (action, item.state) {
            (Removal::Restore(None), LibraryItemState::Missing) => {
                record.restore(root, &archive)?;
                Ok("Restored in this library.")
            }
            _ if !editor => Err(io::Error::other("Choose an editable machine to change the group library.")),
            (Removal::Delete, LibraryItemState::Present | LibraryItemState::Missing) => {
                record.publish(me, Package::default(), root, working.as_ref(), &archive)?;
                Ok("Deletion confirmed. Peer updates will share it.")
            }
            (Removal::Restore(Some(index)), LibraryItemState::Deleted) => {
                let package = record.recover(index).ok_or_else(changed)?.clone();
                record.publish(me, package, root, None, &archive)?;
                Ok("Skill recovered. Peer updates will share it.")
            }
            _ => Err(changed()),
        }
    }
}
