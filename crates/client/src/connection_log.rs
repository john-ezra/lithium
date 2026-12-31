//! What became of a phone's connection to its machine, as its app can show it afterwards: each time it dialed, what
//! answered or why nothing did, and what ended the connection once it was up. A connection that ends says nothing of
//! why to the links it carried, which only find it closed, so this is where the reason is kept.
//!
//! It is held in memory for as long as the app runs, as everything else a phone shows is, and is written nowhere.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// As many entries as are kept, the oldest going first: more than a long outage in front of its user writes.
const KEPT: usize = 500;

/// Clones share the one log.
#[derive(Clone)]
pub struct ConnectionLog(Arc<Shared>);

struct Shared {
    entries: Mutex<VecDeque<Entry>>,
    told: Box<dyn Fn() + Send + Sync>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// When it happened, in milliseconds since the Unix epoch, for the app to say in the phone's own time.
    pub at: u64,
    pub said: String,
}

impl Default for ConnectionLog {
    /// One nobody is told of, as where a phone's connection is made with no app to show it.
    fn default() -> Self {
        Self::new(|| {})
    }
}

impl ConnectionLog {
    /// `told` is called after each entry, on whatever thread wrote it, holding nothing of the log's.
    pub fn new(told: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Arc::new(Shared { entries: Mutex::default(), told: Box::new(told) }))
    }

    pub fn note(&self, said: impl Into<String>) {
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis());
        let entry = Entry { at: u64::try_from(at).unwrap_or(u64::MAX), said: said.into() };
        let mut entries = self.0.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if entries.len() == KEPT {
            entries.pop_front();
        }
        entries.push_back(entry);
        drop(entries);
        (self.0.told)();
    }

    /// Oldest first.
    pub fn entries(&self) -> Vec<Entry> {
        self.0.entries.lock().unwrap_or_else(PoisonError::into_inner).iter().cloned().collect()
    }
}
