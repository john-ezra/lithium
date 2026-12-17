//! Each document or complete skill has one causal history. Keep incomparable revisions,
//! even when their bytes match. The next edit of those bytes descends from both.

use super::{
    PublicKey,
    files::{Package, SKILL, Working},
    noise,
};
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

type Clock = BTreeMap<String, u64>;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Revision {
    pub author: PublicKey,
    pub digest: ContentHash,
    clock: Clock,
}

impl Revision {
    pub(super) fn covers(&self, other: &Self) -> bool {
        other.clock.iter().all(|(actor, n)| self.clock.get(actor).is_some_and(|v| v >= n))
    }

    fn join(&mut self, other: &Self) {
        for (actor, n) in &other.clock {
            let v = self.clock.entry(actor.clone()).or_default();
            *v = (*v).max(*n);
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Version {
    pub revision: Revision,
    pub package: Package,
}

impl Version {
    // Compare histories without revealing the contents, their hashes or the authors.
    pub(super) fn stamp(versions: &[&Self], previous: Option<&ContentHash>) -> ContentHash {
        let clocks: std::collections::BTreeSet<_> = versions.iter().map(|v| &v.revision.clock).collect();
        ContentHash(Sha256::digest(encode(&(previous, clocks))).into())
    }
}

#[derive(Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Record {
    pub name: String,
    // A new library on the same machine must not reuse an earlier library's counters.
    actor: String,
    applied: Option<Revision>,
    // Only acknowledged edits enter the set a worker may forward.
    draft: Option<Version>,
    accepted: Vec<Version>,
    // Competing packages may span messages. A restart must not make the first
    // candidate look undisputed before all advertised versions have arrived.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    awaiting: Vec<Revision>,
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
    fn new_actor() -> io::Result<String> {
        Ok(format!("{:032x}", u128::from_le_bytes(noise::random_id()?)))
    }

    pub(super) fn new(name: String) -> io::Result<Self> {
        Ok(Self { name, actor: Self::new_actor()?, ..Self::default() })
    }

    pub(super) fn load(folder: &Path) -> io::Result<BTreeMap<String, Self>> {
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

    pub(super) fn save(&self, folder: &Path) -> io::Result<()> {
        fs::create_dir_all(folder)?;
        let path = folder.join(format!("{}.json", ContentHash(Sha256::digest(self.name.as_bytes()).into())));
        store::replace(&path, &encode(self))
    }

    fn keep(&mut self, package: Package) {
        if self.name.starts_with(SKILL) && !package.deleted() {
            self.recovery.retain(|copy| copy.package != package);
            self.recovery.insert(0, Recovery { expires: now() + 30 * DAY, package });
        }
    }

    pub(super) fn recovery(&self) -> Vec<u64> {
        self.recovery.iter().map(|copy| copy.expires.saturating_sub(now()).div_ceil(DAY)).collect()
    }

    pub(super) fn recover(&self, index: usize) -> Option<&Package> {
        self.recovery.get(index).filter(|copy| copy.expires > now()).map(|copy| &copy.package)
    }

    pub(super) fn restore(&mut self, root: &Path, archive: &Path) -> io::Result<()> {
        let version =
            self.draft.as_ref().or(self.accepted.first()).ok_or_else(|| io::Error::other("No copy to restore."))?;
        version.package.install(root, &self.name, None)?;
        if self.draft.is_none() {
            // Restoring a newer version that arrived during the absence is a
            // local install. It must not be announced as another edit.
            self.applied = self.matching(version.revision.digest);
            self.save(archive)?;
        }
        Ok(())
    }

    // Save recoverable versions before moving any live files. If an interrupted
    // command has not published the decision, a missing file still needs review.
    pub(super) fn publish(
        &mut self,
        author: PublicKey,
        package: Package,
        root: &Path,
        working: Option<&Working>,
        archive: &Path,
    ) -> io::Result<()> {
        if package.deleted() && self.name.starts_with(SKILL) {
            let versions: Vec<_> = self.versions(true).into_iter().map(|v| v.package.clone()).collect();
            for copy in versions {
                self.keep(copy);
            }
            if let Some(local) = working {
                self.keep(local.package.clone());
            }
            self.save(archive)?;
        }
        if working.is_none_or(|w| w.package != package) {
            package.install(root, &self.name, working)?;
        }
        // Confirming a missing file only deletes what disappeared. A newer
        // version received but never installed remains a competing edit.
        let mut revision = Revision { author, digest: package.digest(), clock: Clock::new() };
        if package.deleted() && working.is_none() && !self.conflict(true) {
            if let Some(previous) = self.previous() {
                revision.join(previous);
            }
        } else {
            // An explicit resolution descends from every reviewed branch.
            for version in self.versions(true) {
                revision.join(&version.revision);
            }
        }
        *revision.clock.entry(self.actor.clone()).or_default() += 1;
        self.draft = Some(Version { revision, package });
        self.save(archive)
    }

    pub(super) fn versions(&self, editor: bool) -> Vec<&Version> {
        let draft = self.draft.as_ref().filter(|_| editor);
        self.accepted
            .iter()
            .filter(|copy| draft.is_none_or(|new| !new.revision.covers(&copy.revision)))
            .chain(draft)
            .collect()
    }

    pub(super) fn conflict(&self, editor: bool) -> bool {
        let versions = self.versions(editor);
        versions.iter().any(|v| v.revision.digest != versions[0].revision.digest)
    }

    pub(super) fn common(&self, package: &Package) -> bool {
        self.applied.as_ref().is_some_and(|base| {
            package.digest() == base.digest && self.versions(true).iter().all(|v| v.revision.covers(base))
        })
    }

    fn previous(&self) -> Option<&Revision> {
        self.draft.as_ref().map(|v| &v.revision).or(self.applied.as_ref())
    }

    pub(super) fn incomplete(&self) -> bool {
        !self.awaiting.is_empty()
    }

    pub(super) fn deleting(&self) -> bool {
        self.draft.as_ref().is_some_and(|v| v.package.deleted())
    }

    pub(super) fn unpublished(&self) -> bool {
        self.draft.is_some()
    }

    pub(super) fn has_local_history(&self) -> bool {
        self.applied.is_some() || self.draft.is_some()
    }

    fn matching(&self, digest: ContentHash) -> Option<Revision> {
        let mut matching = self.accepted.iter().filter(|v| v.revision.digest == digest);
        let mut base = matching.next()?.revision.clone();
        for version in matching {
            base.join(&version.revision);
        }
        Some(base)
    }

    // Capture edits before looking at incoming data. A concurrent remote change must
    // never become the parent of a local edit made without seeing it.
    pub(super) fn observe(&mut self, working: &Working, author: PublicKey) -> bool {
        let digest = working.package.digest();
        let previous = self.previous();
        // A later local edit can supersede an unpublished draft, even if another
        // branch arrived while receive-only. Never choose between accepted branches.
        if previous.is_some_and(|v| v.digest == digest) || self.conflict(false) {
            return false;
        }
        let mut clock = previous.map(|v| v.clock.clone()).unwrap_or_default();
        *clock.entry(self.actor.clone()).or_default() += 1;
        let revision = Revision { author, digest, clock };
        self.draft = Some(Version { revision, package: working.package.clone() });
        true
    }

    pub(super) fn receive(&mut self, known: &[Revision], incoming: Vec<Version>) -> bool {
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
                if version.package.deleted() && self.name.starts_with(SKILL) {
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

    fn applied(&mut self, base: Revision, editor: bool) -> io::Result<bool> {
        let retired = !editor && self.draft.is_some();
        if retired {
            // The working copy now agrees with the accepted version. Retire the old
            // draft without reusing a counter a peer may have seen before disconnect.
            self.actor = Self::new_actor()?;
            self.draft = None;
        }
        let changed = self.applied.as_ref() != Some(&base);
        self.applied = Some(base);
        Ok(changed || retired)
    }

    pub(super) fn reconcile(
        &mut self,
        root: &Path,
        working: Option<&Working>,
        placeholder: bool,
        editor: bool,
    ) -> io::Result<bool> {
        let digest = working.map(|w| w.package.digest());
        if self.incomplete() {
            return Err(io::Error::other("Waiting for the remaining versions."));
        }
        if self.conflict(editor) {
            return Ok(false);
        }
        if digest.is_none() {
            // An absent file matches a confirmed deletion. Losing a file by
            // any other means must never announce one or trigger a reinstall.
            let deleted = Package::default().digest();
            if self.deleting() {
                return Ok(false);
            }
            if self.draft.is_none()
                && let Some(base) = self.matching(deleted)
            {
                return self.applied(base, editor);
            }
            if self.draft.is_some() || self.applied.as_ref().is_some_and(|v| v.digest != deleted) {
                return Err(io::Error::other("Missing locally. No deletion shared."));
            }
        }
        if let Some(digest) = digest {
            if let Some(base) = self.matching(digest) {
                return self.applied(base, editor);
            }
            // Edits made during a conflict were deliberately not published. Even if
            // the remote versions now agree, they cannot replace that newer work.
            if !placeholder
                && (!editor || self.draft.is_none())
                && self.applied.as_ref().is_none_or(|v| v.digest != digest)
            {
                return Err(io::Error::other(if editor {
                    "Local changes kept here."
                } else {
                    "Receive-only. Local edits kept here."
                }));
            }
        }
        if editor && self.draft.is_some() {
            return Ok(false);
        }
        let Some(next) = self.accepted.first() else { return Ok(false) };
        next.package.install(root, &self.name, working)?;
        let base = self.matching(next.revision.digest).expect("the installed revision is accepted");
        self.applied(base, editor)?;
        Ok(true)
    }
}
