//! The projects list as search reads it, from the client library's snapshot: the threads that have a row of their own,
//! the projects grouped as the library groups them, and each machine's name. The rules are the library's; this only
//! hands them what the snapshot holds.

use lithium_client::client::Snapshot;
use lithium_client::data::{Project, ThreadSummary};
use lithium_client::family::Family;
use lithium_client::group::{self, GroupKey, PickableProject};
use lithium_client::machine::{Machine, ProjectAt, Roster, ThreadAt};
use lithium_client::search::Listing;
use lithium_client::thread_list::ThreadList;
use std::sync::Arc;

/// Read from one snapshot, seen from one machine; made to be read and let go. The snapshot's parts are shared, so
/// holding it copies nothing.
pub struct Listed {
    snapshot: Snapshot,
    list: Arc<ThreadList>,
    roster: Arc<Roster>,
    family: Family,
    machine: Machine,
}

impl Listed {
    pub fn new(snapshot: Snapshot, machine: Machine) -> Self {
        let (list, roster) = (snapshot.list(), snapshot.roster());
        let family = Family::of(&list.threads, &roster);
        Self { snapshot, list, roster, family, machine }
    }

    fn key_of(&self) -> impl Fn(ProjectAt, &Project) -> GroupKey + '_ {
        |at, _| self.snapshot.group_of(at).unwrap_or(GroupKey::Own(at))
    }
}

impl Listing for Listed {
    fn machine(&self) -> Machine {
        self.machine
    }

    fn summary(&self, at: ThreadAt) -> Option<&ThreadSummary> {
        self.list.threads.get(&at)
    }

    fn listed(&self) -> Vec<(ThreadAt, &ThreadSummary)> {
        let threads = self.list.threads.iter().filter(|(at, thread)| self.family.lists(**at, thread));
        threads.map(|(at, thread)| (*at, thread)).collect()
    }

    fn project_title(&self, at: ProjectAt) -> Option<String> {
        let key = self.snapshot.group_of(at)?;
        Some(group::group(&self.list.projects, self.key_of(), key)?.title().to_owned())
    }

    fn pickable(&self) -> Vec<PickableProject> {
        let groups = group::groups(&self.list.projects, self.key_of());
        group::pickable(groups, &self.roster, self.machine, None)
    }

    fn name(&self, machine: Machine) -> String {
        self.roster.name(machine)
    }
}
