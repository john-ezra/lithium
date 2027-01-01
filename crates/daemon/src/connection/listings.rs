//! On a reconnect the reader names a previous snapshot and the changes it received after that snapshot.
//! Keep only the thread numbers and digests needed to compare it with the current listing. A missed cache
//! entry costs one full listing, as on a daemon restart.

use lithium_protocol::{ContentHash, HeldListing, ListingStart, ThreadId, ThreadSummary};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

/// About 4 MiB of entries shared by all connections. No titles, paths or activity are kept here.
const MAX_ROWS: usize = 100_000;

type Rows = Arc<[(ThreadId, ContentHash)]>;

#[derive(Default)]
pub(crate) struct RecentListings(Mutex<VecDeque<(ContentHash, Rows)>>);

impl RecentListings {
    /// Leaves in `threads` only the summaries to add or replace. The caller has already projected them
    /// for this reader, so even a change in what a linked machine may see changes the digest.
    pub(super) fn prepare(
        &self,
        threads: &mut Vec<ThreadSummary>,
        held: Option<HeldListing>,
    ) -> (ListingStart, Vec<ThreadId>) {
        let mut hash = Sha256::new();
        let rows: Rows = threads
            .iter()
            .map(|thread| {
                let digest = thread.digest();
                hash.update(digest.0);
                (thread.id, digest)
            })
            .collect();
        let digest = ContentHash(hash.finalize().into());
        let previous = self.record(digest, rows.clone(), held.as_ref().map(|h| h.base));
        let Some((previous, held)) = previous.zip(held) else {
            return (ListingStart { digest, resumed: false }, Vec::new());
        };
        let start = ListingStart { digest, resumed: true };
        if held.base == digest && held.changes.is_empty() {
            threads.clear();
            return (start, Vec::new());
        }
        let mut before: BTreeMap<_, _> = previous.iter().copied().collect();
        for (id, change) in held.changes {
            if let Some(hash) = change {
                before.insert(id, hash);
            } else {
                before.remove(&id);
            }
        }
        let mut now = rows.iter();
        threads.retain(|_| {
            let &(id, hash) = now.next().expect("one digest per thread");
            before.remove(&id) != Some(hash)
        });
        (start, before.into_keys().collect())
    }

    fn record(&self, digest: ContentHash, rows: Rows, base: Option<ContentHash>) -> Option<Rows> {
        let mut recent = self.0.lock().expect("consistent listing digests");
        let previous = base.and_then(|base| recent.iter().find(|(key, _)| *key == base).map(|(_, rows)| rows.clone()));
        if rows.len() <= MAX_ROWS {
            recent.retain(|(key, _)| *key != digest);
            let mut total = rows.len() + recent.iter().map(|(_, rows)| rows.len()).sum::<usize>();
            while total > MAX_ROWS {
                total -= recent.pop_front().unwrap().1.len();
            }
            recent.push_back((digest, rows));
        }
        previous
    }
}
