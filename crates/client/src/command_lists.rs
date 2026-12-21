//! The commands and skills each agent offers in a folder, as the folder's daemon last listed them.

use crate::daemons::Ticket;
use crate::machine::{FolderAt, Machine};
use crate::revision::Revision;
use lithium_protocol::CommandList;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Not every agent's daemon says when a folder's commands change, so a listing this old is asked for again as it is
/// wanted.
const KEPT_FOR: Duration = Duration::from_secs(5 * 60);

/// Why a listing was refused is shown until it is asked again, this long after, as T3 Code retries a failed scan.
const REFUSED_FOR: Duration = Duration::from_secs(10);

type Key = (FolderAt, String);

#[derive(Debug, Default)]
pub(crate) struct CommandLists {
    /// Each with when it was last listed, whether or not it differs from the one before, or `None` once due again.
    lists: HashMap<Key, (CommandList, Option<Instant>)>,
    /// The last ask of each, which may have been answered since.
    asked: HashMap<Key, Ticket>,
    revision: Revision,
}

impl CommandLists {
    pub(crate) fn list(&self, at: &FolderAt, agent: &str) -> Option<&CommandList> {
        self.lists.get(&(at.clone(), agent.to_owned())).map(|(list, _)| list)
    }

    /// Unless it is held and fresh, or its last ask is still `awaited`.
    pub(crate) fn due(&self, at: &FolderAt, agent: &str, awaited: impl Fn(Ticket) -> bool) -> bool {
        let key = (at.clone(), agent.to_owned());
        let fresh = self.lists.get(&key).is_some_and(|(list, listed)| {
            let kept_for = if matches!(list, CommandList::Unavailable { .. }) { REFUSED_FOR } else { KEPT_FOR };
            listed.is_some_and(|listed| listed.elapsed() < kept_for)
        });
        !fresh && !self.asked.get(&key).is_some_and(|asked| awaited(*asked))
    }

    pub(crate) fn asked(&mut self, at: FolderAt, agent: String, ticket: Ticket) {
        self.asked.insert((at, agent), ticket);
    }

    pub(crate) fn listed(&mut self, at: FolderAt, agent: String, list: CommandList) {
        self.revision.bump();
        self.lists.insert((at, agent), (list, Some(Instant::now())));
    }

    /// Each of the agent's on the machine is asked for again as it is wanted, and shows until listed anew.
    pub(crate) fn stale(&mut self, machine: Machine, agent: &str) {
        let of = |(at, named): &Key| at.machine == machine && named == agent;
        self.lists.iter_mut().filter(|(key, _)| of(key)).for_each(|(_, (_, listed))| *listed = None);
    }

    pub(crate) fn forget(&mut self, machine: Machine) {
        self.revision.bump();
        self.lists.retain(|(at, _), _| at.machine != machine);
        self.asked.retain(|(at, _), _| at.machine != machine);
    }

    pub(crate) fn every(&self) -> HashMap<Key, CommandList> {
        self.lists.iter().map(|(key, (list, _))| (key.clone(), list.clone())).collect()
    }

    pub(crate) fn revision(&self) -> Revision {
        self.revision
    }
}
