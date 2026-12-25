use super::{PublicKey, Record, files::Working};
use crate::machines::library::{Clock, Package, Revision, SKILL, Version};
use lithium_protocol::ContentHash;
use std::io;
use std::path::Path;

impl Record {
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
