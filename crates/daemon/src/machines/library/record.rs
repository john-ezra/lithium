//! Each document or complete skill has one causal history. Keep incomparable revisions,
//! even when their bytes match. The next edit of those bytes descends from both.

use super::{Package, Publication, Revision, SKILL, Version};
#[cfg(unix)]
use crate::machines::noise;
use crate::store;
use lithium_protocol::{ContentHash, encode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const DAY: u64 = 24 * 60 * 60;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

#[derive(PartialEq, Serialize, Deserialize)]
struct Recovery {
    expires: u64,
    package: Package,
}

impl Revision {
    pub(in crate::machines) fn covers(&self, other: &Self) -> bool {
        other.clock.iter().all(|(actor, n)| self.clock.get(actor).is_some_and(|v| v >= n))
    }

    #[cfg(unix)]
    pub(in crate::machines) fn join(&mut self, other: &Self) {
        for (actor, n) in &other.clock {
            let v = self.clock.entry(actor.clone()).or_default();
            *v = (*v).max(*n);
        }
    }
}

#[derive(Default, PartialEq, Serialize, Deserialize)]
pub(in crate::machines) struct Record {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::machines) publication: Option<Publication>,
    // A new library on the same machine must not reuse an earlier library's counters.
    pub(in crate::machines) actor: String,
    pub(in crate::machines) applied: Option<Revision>,
    // The hub has no working copy here and holds only accepted versions.
    pub(in crate::machines) draft: Option<Version>,
    pub(in crate::machines) accepted: Vec<Version>,
    // Competing packages may span messages. A restart must not make the first
    // candidate look undisputed before all advertised versions have arrived.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) awaiting: Vec<Revision>,
    // Copies stay private. Only the causal deletion travels and it never expires.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    recovery: Vec<Recovery>,
}

fn add(versions: &mut Vec<Version>, incoming: Version) {
    if versions.iter().any(|held| held.revision.covers(&incoming.revision)) {
        return;
    }
    versions.retain(|held| !incoming.revision.covers(&held.revision));
    versions.push(incoming);
}

impl Record {
    pub(super) fn shared(name: String) -> Self {
        Self { name, ..Self::default() }
    }

    #[cfg(unix)]
    pub(in crate::machines) fn new_actor() -> io::Result<String> {
        Ok(format!("{:032x}", u128::from_le_bytes(noise::random_id()?)))
    }

    #[cfg(unix)]
    pub(in crate::machines) fn new(name: String, publication: Option<Publication>) -> io::Result<Self> {
        Ok(Self { name, publication, actor: Self::new_actor()?, ..Self::default() })
    }

    // A recovery copy belongs to this folder. The revisions that could publish it
    // belong only to the library the user approved at the time.
    #[cfg(unix)]
    pub(in crate::machines) fn local(
        folder: &Path,
        publication: Option<Publication>,
    ) -> io::Result<BTreeMap<String, Self>> {
        let mut records = BTreeMap::new();
        for (name, mut record) in Self::load(folder)? {
            if record.publication == publication {
                records.insert(name, record);
            } else if record.publication.is_none() && publication.is_some_and(|p| p.number == 0) {
                record.publication = publication;
                record.save(folder)?;
                records.insert(name, record);
            } else if !record.recovery.is_empty() && record.publication.map(|p| p.group) == publication.map(|p| p.group)
            {
                let mut fresh = Self::new(name.clone(), publication)?;
                fresh.recovery = record.recovery;
                records.insert(name, fresh);
            }
        }
        Ok(records)
    }

    pub(in crate::machines) fn load(folder: &Path) -> io::Result<BTreeMap<String, Self>> {
        let mut records = BTreeMap::new();
        if folder.try_exists()? {
            for entry in fs::read_dir(folder)? {
                let path = entry?.path();
                if path.extension().is_some_and(|ext| ext == "json") {
                    let mut item: Self = serde_json::from_slice(&fs::read(path)?)?;
                    let count = item.recovery.len();
                    item.recovery.retain(|copy| copy.expires > now());
                    if count != item.recovery.len() {
                        item.save(folder)?;
                    }
                    records.insert(item.name.clone(), item);
                }
            }
        }
        Ok(records)
    }

    pub(in crate::machines) fn save(&self, folder: &Path) -> io::Result<()> {
        fs::create_dir_all(folder)?;
        let path = folder.join(format!("{}.json", ContentHash(Sha256::digest(self.name.as_bytes()).into())));
        store::replace(&path, &encode(self))
    }

    pub(in crate::machines) fn keep(&mut self, package: Package) {
        if self.name.starts_with(SKILL) && !package.deleted() {
            self.recovery.retain(|copy| copy.package != package);
            self.recovery.insert(0, Recovery { expires: now() + 30 * DAY, package });
        }
    }

    #[cfg(unix)]
    pub(in crate::machines) fn recovery_ids(&self) -> Vec<ContentHash> {
        self.recovery.iter().map(|copy| copy.package.digest()).collect()
    }

    #[cfg(unix)]
    pub(in crate::machines) fn recovery(&self) -> Vec<u64> {
        self.recovery.iter().map(|copy| copy.expires.saturating_sub(now()).div_ceil(DAY)).collect()
    }

    #[cfg(unix)]
    pub(in crate::machines) fn recover(&self, index: usize) -> Option<&Package> {
        self.recovery.get(index).filter(|copy| copy.expires > now()).map(|copy| &copy.package)
    }

    pub(in crate::machines) fn versions(&self, editor: bool) -> Vec<&Version> {
        let draft = self.draft.as_ref().filter(|_| editor);
        self.accepted
            .iter()
            .filter(|copy| draft.is_none_or(|new| !new.revision.covers(&copy.revision)))
            .chain(draft)
            .collect()
    }

    pub(in crate::machines) fn incomplete(&self) -> bool {
        !self.awaiting.is_empty()
    }

    pub(in crate::machines) fn receive(&mut self, known: &[Revision], incoming: Vec<Version>) -> bool {
        let mut changed = false;
        if let Some(draft) = &self.draft
            && known.iter().any(|v| v.covers(&draft.revision))
        {
            let draft = self.draft.take().unwrap();
            self.applied = Some(draft.revision.clone());
            add(&mut self.accepted, draft);
            changed = true;
        }
        let delivered = !incoming.is_empty();
        for version in incoming {
            if !self.accepted.iter().any(|held| held.revision.covers(&version.revision)) {
                // The group archive has no working copy to restore. Keep backups only in local folders.
                if !self.actor.is_empty() && version.package.deleted() && self.name.starts_with(SKILL) {
                    let replaced: Vec<_> = self
                        .accepted
                        .iter()
                        .filter(|old| version.revision.covers(&old.revision))
                        .map(|old| old.package.clone())
                        .collect();
                    for copy in replaced {
                        self.keep(copy);
                    }
                }
                add(&mut self.accepted, version);
                changed = true;
            }
        }
        let held = |r: &Revision| self.accepted.iter().any(|v| v.revision.covers(r));
        self.awaiting.retain(|r| !held(r));
        if delivered {
            for revision in known {
                if !held(revision) && !self.awaiting.contains(revision) {
                    self.awaiting.push(revision.clone());
                    changed = true;
                }
            }
        }
        changed
    }
}
