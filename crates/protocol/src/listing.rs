//! What a machine lists, as the rest of its group last heard it, and what changes a copy of that: only the entries
//! added, edited and removed, so that a change costs the same however much a machine lists.

use crate::{PeriodThreads, PeriodUsage, Project, ProjectId, ProjectRepository, ThreadId, ThreadSummary};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::borrow::Borrow;
use std::collections::BTreeMap;

/// An entry of a list that holds one for each key, in the order of their keys.
pub trait Keyed {
    type Key: Clone + Ord + Serialize + DeserializeOwned;

    fn key(&self) -> Self::Key;
}

impl Keyed for ThreadSummary {
    type Key = ThreadId;

    fn key(&self) -> ThreadId {
        self.id
    }
}

impl Keyed for Project {
    type Key = ProjectId;

    fn key(&self) -> ProjectId {
        self.id
    }
}

impl Keyed for ProjectRepository {
    type Key = ProjectId;

    fn key(&self) -> ProjectId {
        self.project
    }
}

impl Keyed for PeriodUsage {
    type Key = (usize, String, String);

    fn key(&self) -> Self::Key {
        (self.period, self.provider.clone(), self.model.clone())
    }
}

impl Keyed for PeriodThreads {
    type Key = (usize, String);

    fn key(&self) -> Self::Key {
        (self.period, self.provider.clone())
    }
}

/// What makes one list into another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edits<T: Keyed> {
    /// Added, or in place of the entry of the same key.
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub put: Vec<T>,
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub gone: Vec<T::Key>,
}

impl<T: Keyed> Default for Edits<T> {
    fn default() -> Self {
        Self { put: Vec::new(), gone: Vec::new() }
    }
}

impl<T: Keyed> Edits<T> {
    pub fn between(before: &[T], after: &[T]) -> Self
    where
        T: Clone + PartialEq,
    {
        let mut held: BTreeMap<T::Key, &T> = before.iter().map(|entry| (entry.key(), entry)).collect();
        let put = after.iter().filter(|entry| held.remove(&entry.key()) != Some(*entry)).cloned().collect();
        Self { put, gone: held.into_keys().collect() }
    }

    pub fn is_empty(&self) -> bool {
        self.put.is_empty() && self.gone.is_empty()
    }

    /// Of a copy of the list they were worked out from, whose entries may be shared with another.
    pub fn make<E: Borrow<T> + From<T>>(self, list: &mut Vec<E>) {
        let find = |list: &[E], key: &T::Key| list.binary_search_by(|held| held.borrow().key().cmp(key));
        for entry in self.put {
            match find(list, &entry.key()) {
                Ok(at) => list[at] = entry.into(),
                Err(at) => list.insert(at, entry.into()),
            }
        }
        for key in self.gone {
            if let Ok(at) = find(list, &key) {
                list.remove(at);
            }
        }
    }
}

/// A member's last listing. It can identify an open request but carries no request text or authority to act.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedListing {
    pub machine: String,
    pub confirmed: u64,
    /// The owner has confirmed this listing over the current hub subscription. Older daemons
    /// provide only cached contents. Even a current listing cannot authorize a thread action.
    #[serde(default)]
    pub current: bool,
    pub projects: Vec<Project>,
    pub repositories: Vec<ProjectRepository>,
    pub scratch: Option<String>,
    pub threads: Vec<ThreadSummary>,
}

/// What brings a copy of a machine's [`CachedListing`] up to date, or makes one where there is none. Whatever is not a
/// list is given as it now stands, so a listing the owner confirms unchanged still says so.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingChange {
    pub machine: String,
    pub confirmed: u64,
    pub current: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scratch: Option<String>,
    #[serde(default, skip_serializing_if = "Edits::is_empty")]
    pub projects: Edits<Project>,
    #[serde(default, skip_serializing_if = "Edits::is_empty")]
    pub repositories: Edits<ProjectRepository>,
    #[serde(default, skip_serializing_if = "Edits::is_empty")]
    pub threads: Edits<ThreadSummary>,
}

impl CachedListing {
    /// What makes the listing out of what it was `before`, or out of nothing. `None` where nothing changed.
    pub fn since(&self, before: Option<&Self>) -> Option<ListingChange> {
        if before == Some(self) {
            return None;
        }
        let (projects, repositories, threads) =
            before.map_or((&[][..], &[][..], &[][..]), |held| (&held.projects, &held.repositories, &held.threads));
        Some(ListingChange {
            machine: self.machine.clone(),
            confirmed: self.confirmed,
            current: self.current,
            scratch: self.scratch.clone(),
            projects: Edits::between(projects, &self.projects),
            repositories: Edits::between(repositories, &self.repositories),
            threads: Edits::between(threads, &self.threads),
        })
    }
}
