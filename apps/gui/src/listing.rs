//! The projects list as the app reads it, from the client library's snapshot: the threads that have a row of their
//! own, the projects grouped as the library groups them, and each machine's name, for the projects column and for
//! search. The rules are the library's; this only hands them what the snapshot holds.

use crate::daemons::Daemons;
use crate::look::one_line;
use crate::shown::Showing;
use gpui::App;
use lithium_client::client::Snapshot;
use lithium_client::data::{Project, ThreadSummary};
use lithium_client::family::Family;
use lithium_client::group::{self, Group, GroupKey, PickableProject};
use lithium_client::listing;
use lithium_client::local::{folder_as_shown, home};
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
    revision: Option<u64>,
}

impl Listed {
    pub fn new(snapshot: Snapshot, machine: Machine) -> Self {
        let (list, roster) = (snapshot.list(), snapshot.roster());
        let family = Family::of(&list.threads, &roster);
        Self { snapshot, list, roster, family, machine, revision: None }
    }

    /// As the window stands: the daemons' snapshot, seen from the page's machine.
    pub fn of(cx: &App) -> Self {
        let daemons = Daemons::global(cx);
        let mut listed = Self::new(daemons.snapshot().clone(), Showing::global(cx).machine());
        listed.revision = Some(daemons.list_revision());
        listed
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn list(&self) -> &ThreadList {
        &self.list
    }

    pub fn family(&self) -> &Family {
        &self.family
    }

    /// A project's group, as the daemons last said: one not listed then is a group of its own.
    pub fn group_of(&self, at: ProjectAt) -> GroupKey {
        self.snapshot.group_of(at).unwrap_or(GroupKey::Own(at))
    }

    pub fn key_of(&self) -> impl Fn(ProjectAt, &Project) -> GroupKey + '_ {
        |at, _| self.group_of(at)
    }

    pub fn groups(&self) -> Vec<Group<'_>> {
        group::groups(&self.list.projects, self.key_of())
    }

    pub fn group(&self, key: GroupKey) -> Option<Group<'_>> {
        group::group(&self.list.projects, self.key_of(), key)
    }

    /// The projects a new thread on the machine seen from could start in, the group of `current` first.
    pub fn pickable_from(&self, current: Option<ProjectAt>) -> Vec<PickableProject> {
        let current = current.map(|at| self.group_of(at));
        group::pickable(self.groups(), &self.roster, self.machine, current)
    }

    /// What removing the project at `at` asks, as the terminal asks it: of the project or checkout by name and machine,
    /// with its folder and what goes with it; and what it is called once removed.
    pub fn removal(&self, at: ProjectAt) -> Option<RemovalAsked> {
        let project = self.list.projects.get(&at)?;
        let name = |machine| one_line(&self.roster.name(machine));
        let (title, on) = listing::project_named(&self.list, self.key_of(), at, name)?;
        let title = one_line(&title);
        let asked = listing::removal_asked(&self.list, at, &on)?;
        let home = home().map(|home| home.to_string_lossy().into_owned());
        let path = format!("Path: {}", one_line(&folder_as_shown(&project.folder, home.as_deref())));
        let says = [path.as_str()].into_iter().chain(asked.says).collect::<Vec<_>>().join("\n\n");
        let named = listing::removed_named(&self.list, at, &title, &on);
        Some(RemovalAsked { question: format!("{}{title}{}", asked.before, asked.after), says, named })
    }
}

/// What [`Listed::removal`] asks.
pub struct RemovalAsked {
    pub question: String,
    pub says: String,
    pub named: String,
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
        self.pickable_from(None)
    }

    fn name(&self, machine: Machine) -> String {
        self.roster.name(machine)
    }

    fn revision(&self) -> Option<u64> {
        self.revision
    }
}
