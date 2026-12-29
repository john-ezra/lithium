//! What a peer is sent of a listing it holds an earlier revision of: the entries that changed since, and none of the
//! rest. The peer makes the change to its copy and keeps the whole that comes of it, as if the whole had been sent.

use super::{Child, FORMAT, Record, Snapshot, VERSION};
use lithium_protocol::{
    ContentHash, Edits, Keyed, PeriodThreads, PeriodUsage, Project, ProjectId, ProjectRepository, ThreadId,
    ThreadSummary, encode,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Sent {
    Change(Change),
    /// To a peer that holds none of the listing or cannot take a change, and where what changed since the peer's
    /// revision is not known.
    Whole(Record),
}

#[derive(Serialize, Deserialize)]
pub(super) struct Change {
    /// The one revision it is made to.
    since: u64,
    revision: u64,
    confirmed: u64,
    /// Of the whole it comes to. A copy can differ from the owner's under the same revision, as where an earlier
    /// Lithium kept it without a field it did not know, and a change would leave it wrong with nothing to show it.
    digest: ContentHash,
    scratch: Option<String>,
    #[serde(default, skip_serializing_if = "Edits::is_empty")]
    threads: Edits<ThreadSummary>,
    #[serde(default, skip_serializing_if = "Edits::is_empty")]
    children: Edits<Child>,
    #[serde(default, skip_serializing_if = "Edits::is_empty")]
    projects: Edits<Project>,
    #[serde(default, skip_serializing_if = "Edits::is_empty")]
    repositories: Edits<ProjectRepository>,
    #[serde(default, skip_serializing_if = "Edits::is_empty")]
    used: Edits<PeriodUsage>,
    #[serde(default, skip_serializing_if = "Edits::is_empty")]
    counted: Edits<PeriodThreads>,
}

impl Change {
    /// `None` where that is not the owner's listing.
    fn make(self, held: &Record) -> Option<Record> {
        let mut snapshot = held.snapshot.clone();
        snapshot.scratch = self.scratch;
        self.threads.make(&mut snapshot.threads);
        self.children.make(&mut snapshot.children);
        self.projects.make(&mut snapshot.projects);
        self.repositories.make(&mut snapshot.repositories);
        self.used.make(&mut snapshot.hourly.used);
        self.counted.make(&mut snapshot.hourly.threads);
        (digest(&snapshot) == self.digest).then(|| Record {
            format: FORMAT.into(),
            version: VERSION,
            group: held.group,
            revision: self.revision,
            confirmed: self.confirmed,
            snapshot,
            requests: Vec::new(),
        })
    }
}

fn digest(snapshot: &Snapshot) -> ContentHash {
    ContentHash(Sha256::digest(encode(snapshot)).into())
}

/// An owner's listing, and the revision each of its entries last changed at since this daemon first held one. That
/// alone answers a peer at any revision since, so nothing is kept of what each peer was sent.
pub(super) struct Held {
    pub(super) record: Record,
    /// A change made to it did not come to the owner's listing, so that it counts as none until the whole comes.
    differs: bool,
    from: u64,
    threads: Marks<ThreadId>,
    children: Marks<Child>,
    projects: Marks<ProjectId>,
    repositories: Marks<ProjectId>,
    used: Marks<<PeriodUsage as Keyed>::Key>,
    counted: Marks<<PeriodThreads as Keyed>::Key>,
}

impl From<Record> for Held {
    fn from(record: Record) -> Self {
        Self {
            differs: false,
            from: record.revision,
            record,
            threads: Marks::default(),
            children: Marks::default(),
            projects: Marks::default(),
            repositories: Marks::default(),
            used: Marks::default(),
            counted: Marks::default(),
        }
    }
}

impl Deref for Held {
    type Target = Record;

    fn deref(&self) -> &Record {
        &self.record
    }
}

impl Held {
    /// The revision a peer is told this machine holds, 0 for none.
    pub(super) fn known(&self) -> u64 {
        if self.differs { 0 } else { self.record.revision }
    }

    /// The listing with the change made to it. `None` where it is at another revision, or was not the owner's.
    pub(super) fn changed(&mut self, change: Change) -> Option<Record> {
        if change.since != self.record.revision {
            return None;
        }
        let record = change.make(&self.record);
        self.differs = record.is_none();
        record
    }

    pub(super) fn replace(&mut self, record: Record) {
        let (revision, before, after) = (record.revision, &self.record.snapshot, &record.snapshot);
        self.threads.mark(revision, &before.threads, &after.threads);
        self.children.mark(revision, &before.children, &after.children);
        self.projects.mark(revision, &before.projects, &after.projects);
        self.repositories.mark(revision, &before.repositories, &after.repositories);
        self.used.mark(revision, &before.hourly.used, &after.hourly.used);
        self.counted.mark(revision, &before.hourly.threads, &after.hourly.threads);
        self.differs = false;
        self.record = record;
    }

    /// For a peer that holds `revision`, 0 for none.
    pub(super) fn sent_since(&self, revision: u64, takes_changes: bool) -> Sent {
        if !takes_changes || revision < self.from {
            return Sent::Whole(self.record.clone());
        }
        let snapshot = &self.record.snapshot;
        Sent::Change(Change {
            since: revision,
            revision: self.record.revision,
            confirmed: self.record.confirmed,
            digest: digest(snapshot),
            scratch: snapshot.scratch.clone(),
            threads: self.threads.since(revision, &snapshot.threads),
            children: self.children.since(revision, &snapshot.children),
            projects: self.projects.since(revision, &snapshot.projects),
            repositories: self.repositories.since(revision, &snapshot.repositories),
            used: self.used.since(revision, &snapshot.hourly.used),
            counted: self.counted.since(revision, &snapshot.hourly.threads),
        })
    }
}

/// Of each entry of one list that changed, or went from it, the revision it last did at.
struct Marks<K>(BTreeMap<K, u64>);

impl<K> Default for Marks<K> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<K: Clone + Ord> Marks<K> {
    fn mark<T: Keyed<Key = K> + Clone + PartialEq>(&mut self, revision: u64, before: &[T], after: &[T]) {
        let Edits { put, gone } = Edits::between(before, after);
        self.0.extend(put.iter().map(T::key).chain(gone).map(|key| (key, revision)));
    }

    /// `list` as it now stands.
    fn since<T: Keyed<Key = K> + Clone>(&self, revision: u64, list: &[T]) -> Edits<T> {
        let mut gone: BTreeSet<&K> = self.0.iter().filter(|(_, at)| **at > revision).map(|(key, _)| key).collect();
        let put = list.iter().filter(|entry| gone.remove(&entry.key())).cloned().collect();
        Edits { put, gone: gone.into_iter().cloned().collect() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::{Thread, Tokens, UsageReport, decode};

    fn listing(revision: u64, threads: &[(u64, &str)], output: u64) -> Record {
        let thread = |&(id, title): &(u64, &str)| ThreadSummary {
            title: title.into(),
            ..Thread::new(ThreadId(id), "test", "/work").summary()
        };
        let used = |period, output| PeriodUsage {
            period,
            provider: "test".into(),
            model: "first".into(),
            tokens: Tokens { output, ..Tokens::NONE },
            cost: None,
        };
        let hourly = UsageReport { used: vec![used(7, 5), used(8, output)], ..UsageReport::default() };
        let snapshot = Snapshot {
            threads: threads.iter().map(thread).collect(),
            children: vec![],
            projects: vec![],
            repositories: vec![],
            scratch: None,
            hourly,
        };
        Record {
            format: FORMAT.into(),
            version: VERSION,
            group: [1; 16],
            revision,
            confirmed: 1,
            snapshot,
            requests: vec![],
        }
    }

    /// One exchange of the listing. Whether the whole crossed.
    fn send(owner: &Held, copy: &mut Held) -> bool {
        let line = encode(&owner.sent_since(copy.known(), true));
        let (whole, record) = match decode(std::str::from_utf8(&line).unwrap()).unwrap() {
            Sent::Whole(record) => (true, Some(record)),
            Sent::Change(change) => (false, copy.changed(change)),
        };
        if let Some(record) = record {
            copy.replace(record);
        }
        whole
    }

    #[test]
    fn a_copy_kept_by_changes_stays_the_owners_listing_and_one_that_differs_is_replaced_whole() {
        let mut owner = Held::from(listing(1, &[(1, "kept"), (2, "edited"), (3, "deleted")], 10));
        let mut copy = Held::from(owner.record.clone());
        // The copy hears of neither until the second.
        owner.replace(listing(2, &[(1, "kept"), (2, "once"), (4, "added")], 20));
        owner.replace(listing(3, &[(1, "kept"), (2, "twice"), (4, "added"), (5, "added")], 30));
        assert!(!send(&owner, &mut copy));
        assert!(copy.snapshot == owner.snapshot && copy.known() == 3);

        // As an earlier Lithium could have kept it.
        copy.record.snapshot.threads[0].title = "older".into();
        owner.replace(listing(4, &[(1, "kept"), (2, "twice"), (5, "added")], 40));
        assert!(!send(&owner, &mut copy));
        assert_eq!((copy.known(), copy.revision), (0, 3));
        assert!(send(&owner, &mut copy));
        assert!(copy.snapshot == owner.snapshot && copy.known() == 4);
    }
}
