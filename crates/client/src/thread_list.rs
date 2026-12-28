//! The threads and projects each machine's daemon lists, as the library holds them from what the daemons say.

use crate::family::Family;
use crate::machine::{Machine, Machines, ProjectAt, ThreadAt};
use crate::revision::Revision;
use lithium_protocol::{
    CachedListing, Head, Project, ProjectId, ProjectRepository, ThreadId, ThreadNotLoaded, ThreadSummary,
};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// Every machine's list, as its daemon last told it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThreadList {
    pub threads: HashMap<ThreadAt, Arc<ThreadSummary>>,
    pub projects: HashMap<ProjectAt, Arc<Project>>,
    /// What each daemon has on disk and does not list, while it runs.
    pub not_loaded: HashMap<Machine, Vec<ThreadNotLoaded>>,
    /// The machines whose daemon has listed its threads on the current connection. A thread's number from an earlier
    /// connection may name another conversation on a daemon that came back on other state.
    pub listed: HashSet<Machine>,
    /// A live catalogue can report activity, but only an owner's workspace can authorize an action.
    via_hub: HashSet<Machine>,
    /// Last catalogue confirmation in milliseconds since the epoch, independent of a live listing.
    pub confirmed: HashMap<Machine, u64>,
    /// Unarchived side chats indexed by parent, newest first (`Reverse(at.id.0)`).
    side_chats_by_parent: Arc<HashMap<ThreadAt, Vec<ThreadAt>>>,
    /// Threads handed off from each source thread, newest first (`Reverse(at.id.0)`).
    handoffs_by_source: Arc<HashMap<ThreadAt, Vec<ThreadAt>>>,
}

fn side_chat_parent(machine: Machine, summary: &ThreadSummary) -> Option<ThreadAt> {
    (summary.side_chat && summary.place.archived.is_none())
        .then_some(summary.parent)
        .flatten()
        .map(|parent| ThreadAt::new(machine, parent))
}

fn handoff_source(machine: Machine, summary: &ThreadSummary) -> Option<ThreadAt> {
    summary.handed_off_from.map(|source| ThreadAt::new(machine, source))
}

fn index_insert(index: &mut Arc<HashMap<ThreadAt, Vec<ThreadAt>>>, key: ThreadAt, value: ThreadAt) {
    let entries = Arc::make_mut(index).entry(key).or_default();
    let at = entries.partition_point(|existing| existing.id.0 > value.id.0);
    if entries.get(at) != Some(&value) {
        entries.insert(at, value);
    }
}

fn index_remove(index: &mut Arc<HashMap<ThreadAt, Vec<ThreadAt>>>, key: ThreadAt, value: ThreadAt) {
    let map = Arc::make_mut(index);
    if let Some(entries) = map.get_mut(&key) {
        entries.retain(|existing| *existing != value);
        if entries.is_empty() {
            map.remove(&key);
        }
    }
}

impl ThreadList {
    pub fn activity_current(&self, machine: Machine) -> bool {
        self.listed.contains(&machine) || self.via_hub.contains(&machine)
    }

    pub(crate) fn reporting(&mut self, listings: &[CachedListing], machines: &Machines) {
        self.via_hub = listings.iter().filter(|l| l.current).filter_map(|l| machines.named(&l.machine)).collect();
    }

    /// The project on `machine` whose folder is `folder`.
    pub fn project_in(&self, machine: Machine, folder: &str) -> Option<&Project> {
        let mut projects = self.projects.iter().filter(|(at, _)| at.machine == machine);
        projects.find(|(_, project)| project.folder == folder).map(|(_, project)| project.as_ref())
    }

    /// The projects on `machine`, in the order every list shows them: [`projects_in_order`].
    pub fn projects_on(&self, machine: Machine) -> Vec<Project> {
        let own = self.projects.iter().filter(|(at, _)| at.machine == machine).map(|(_, project)| project.as_ref());
        projects_in_order(own).into_iter().cloned().collect()
    }

    /// The side chats beside `thread` that are not archived, newest first.
    pub fn side_chats(&self, thread: ThreadAt) -> Vec<(ThreadAt, &ThreadSummary)> {
        let Some(chats) = self.side_chats_by_parent.get(&thread) else { return Vec::new() };
        chats.iter().filter_map(|at| Some((*at, self.threads.get(at)?.as_ref()))).collect()
    }

    /// The threads handed off from `thread`, newest first.
    pub fn handoffs(&self, thread: ThreadAt) -> Vec<(ThreadAt, &ThreadSummary)> {
        let Some(handoffs) = self.handoffs_by_source.get(&thread) else { return Vec::new() };
        handoffs.iter().filter_map(|at| Some((*at, self.threads.get(at)?.as_ref()))).collect()
    }

    fn insert_thread(&mut self, machine: Machine, thread: Arc<ThreadSummary>) {
        let at = ThreadAt::new(machine, thread.id);
        let new_parent = side_chat_parent(machine, &thread);
        let new_source = handoff_source(machine, &thread);
        let prev = self.threads.insert(at, thread);
        let old_parent = prev.as_deref().and_then(|summary| side_chat_parent(machine, summary));
        if old_parent != new_parent {
            if let Some(old) = old_parent {
                index_remove(&mut self.side_chats_by_parent, old, at);
            }
            if let Some(new) = new_parent {
                index_insert(&mut self.side_chats_by_parent, new, at);
            }
        }
        let old_source = prev.as_deref().and_then(|summary| handoff_source(machine, summary));
        if old_source != new_source {
            if let Some(old) = old_source {
                index_remove(&mut self.handoffs_by_source, old, at);
            }
            if let Some(new) = new_source {
                index_insert(&mut self.handoffs_by_source, new, at);
            }
        }
    }

    fn remove_thread(&mut self, machine: Machine, thread: ThreadId) {
        let at = ThreadAt::new(machine, thread);
        let Some(prev) = self.threads.remove(&at) else { return };
        if let Some(old) = side_chat_parent(machine, &prev) {
            index_remove(&mut self.side_chats_by_parent, old, at);
        }
        if let Some(old) = handoff_source(machine, &prev) {
            index_remove(&mut self.handoffs_by_source, old, at);
        }
    }

    fn clear_machine(&mut self, machine: Machine) {
        self.projects.retain(|at, _| at.machine != machine);
        self.threads.retain(|at, _| at.machine != machine);
        if self.side_chats_by_parent.keys().any(|at| at.machine == machine) {
            Arc::make_mut(&mut self.side_chats_by_parent).retain(|at, _| at.machine != machine);
        }
        if self.handoffs_by_source.keys().any(|at| at.machine == machine) {
            Arc::make_mut(&mut self.handoffs_by_source).retain(|at, _| at.machine != machine);
        }
    }

    pub(crate) fn replace(&mut self, machine: Machine, projects: &[Project], threads: &[ThreadSummary]) {
        self.contents(machine, projects, threads);
        self.listed.insert(machine);
    }

    fn contents(&mut self, machine: Machine, projects: &[Project], threads: &[ThreadSummary]) {
        self.clear_machine(machine);
        self.projects
            .extend(projects.iter().map(|project| (ProjectAt::new(machine, project.id), Arc::new(project.clone()))));
        for thread in threads {
            self.insert_thread(machine, Arc::new(thread.clone()));
        }
    }

    fn contents_arcs(
        &mut self,
        machine: Machine,
        projects: HashMap<ProjectId, Arc<Project>>,
        threads: HashMap<ThreadId, Arc<ThreadSummary>>,
    ) {
        self.clear_machine(machine);
        self.projects.extend(projects.into_iter().map(|(id, project)| (ProjectAt::new(machine, id), project)));
        for (_, thread) in threads {
            self.insert_thread(machine, thread);
        }
    }

    #[cfg(test)]
    pub(crate) fn list(&mut self, machine: Machine, thread: &ThreadSummary) {
        self.insert_thread(machine, Arc::new(thread.clone()));
    }

    pub(crate) fn not_loaded(&mut self, machine: Machine, threads: &[ThreadNotLoaded]) {
        self.not_loaded.insert(machine, threads.to_vec());
    }

    pub(crate) fn dropped(&mut self, machine: Machine) {
        self.listed.remove(&machine);
        // The local daemon carries the catalogue independently of direct work connections.
        if machine == Machine::HERE {
            self.via_hub.clear();
        }
        self.not_loaded.remove(&machine);
    }

    pub(crate) fn forget(&mut self, machine: Machine) {
        self.dropped(machine);
        self.via_hub.remove(&machine);
        self.confirmed.remove(&machine);
        self.clear_machine(machine);
    }
}

/// Repository and scratch metadata carried by a pending catalogue listing when a direct connection drops.
pub(crate) struct PendingMeta {
    pub(crate) repositories: Vec<ProjectRepository>,
    pub(crate) scratch: Option<String>,
}

/// A full listing received while the direct workspace still has priority. Kept outside [`ThreadList`] so workspace
/// edits never clone it on copy-on-write and update its maps in O(1).
struct PendingListing {
    repositories: Vec<ProjectRepository>,
    scratch: Option<String>,
    projects: HashMap<ProjectId, Arc<Project>>,
    threads: HashMap<ThreadId, Arc<ThreadSummary>>,
}

impl PendingListing {
    fn from_cached(listing: &CachedListing) -> Self {
        Self {
            repositories: listing.repositories.clone(),
            scratch: listing.scratch.clone(),
            projects: listing.projects.iter().map(|project| (project.id, Arc::new(project.clone()))).collect(),
            threads: listing.threads.iter().map(|thread| (thread.id, Arc::new(thread.clone()))).collect(),
        }
    }
}

/// The list the library holds, shared with whoever reads it.
#[derive(Clone, Default)]
pub struct ListCopy(Rc<RefCell<Held>>);

#[derive(Default)]
struct Held {
    list: Arc<ThreadList>,
    revision: Revision,
    /// Rises only when `list.projects` changes, so views reading only projects skip thread updates.
    projects_revision: Revision,
    relisted: HashMap<Machine, Revision>,
    pending: HashMap<Machine, PendingListing>,
    /// Cached parent/child grouping keyed by `(list.revision, machines.revision)`.
    family: Option<(Revision, Revision, Arc<Family>)>,
}

impl ListCopy {
    /// The list as it stands, which nothing heard later changes.
    pub fn read(&self) -> Arc<ThreadList> {
        self.0.borrow().list.clone()
    }

    pub fn revision(&self) -> Revision {
        self.0.borrow().revision
    }

    /// Of changes that touched `projects`, excluding thread-only updates.
    pub(crate) fn projects_revision(&self) -> Revision {
        self.0.borrow().projects_revision
    }

    /// Of the times the machine's daemon listed its threads and projects anew, in place of all that was held of them.
    pub fn relisted(&self, machine: Machine) -> Revision {
        self.0.borrow().relisted.get(&machine).copied().unwrap_or_default()
    }

    /// Of every machine, as [`Self::relisted`] says.
    pub(crate) fn every_relisted(&self) -> HashMap<Machine, Revision> {
        self.0.borrow().relisted.clone()
    }

    /// The parent/child grouping of the listed threads, cached by `(list.revision(), machines.revision())`.
    pub fn family(&self, machines: &Machines) -> Arc<Family> {
        let machines_rev = machines.revision();
        let (list, list_rev) = {
            let held = self.0.borrow();
            if let Some((cached_list, cached_machines, family)) = &held.family
                && *cached_list == held.revision
                && *cached_machines == machines_rev
            {
                return family.clone();
            }
            (held.list.clone(), held.revision)
        };
        let family = Arc::new(Family::of(&list.threads, &machines.read()));
        let mut held = self.0.borrow_mut();
        if held.revision == list_rev {
            held.family = Some((list_rev, machines_rev, family.clone()));
        }
        family
    }

    pub(crate) fn relist(&self, machine: Machine, projects: &[Project], threads: &[ThreadSummary]) {
        let mut held = self.0.borrow_mut();
        held.pending.remove(&machine);
        Arc::make_mut(&mut held.list).replace(machine, projects, threads);
        held.revision.bump();
        held.projects_revision.bump();
        held.relisted.entry(machine).or_default().bump();
    }

    pub(crate) fn list(&self, machine: Machine, thread: ThreadSummary) {
        let mut held = self.0.borrow_mut();
        let thread = Arc::new(thread);
        if let Some(pending) = held.pending.get_mut(&machine) {
            pending.threads.insert(thread.id, thread.clone());
        }
        Arc::make_mut(&mut held.list).insert_thread(machine, thread);
        held.revision.bump();
    }

    pub(crate) fn unlist(&self, machine: Machine, thread: ThreadId) {
        let mut held = self.0.borrow_mut();
        if let Some(pending) = held.pending.get_mut(&machine) {
            pending.threads.remove(&thread);
        }
        Arc::make_mut(&mut held.list).remove_thread(machine, thread);
        held.revision.bump();
    }

    /// Inserts or replaces `project`, returning whether it is new or its folder changed.
    pub(crate) fn list_project(&self, machine: Machine, project: Project) -> bool {
        let mut held = self.0.borrow_mut();
        let at = ProjectAt::new(machine, project.id);
        let folder_changed = held.list.projects.get(&at).is_none_or(|before| before.folder != project.folder);
        let project = Arc::new(project);
        if let Some(pending) = held.pending.get_mut(&machine) {
            pending.projects.insert(project.id, project.clone());
        }
        Arc::make_mut(&mut held.list).projects.insert(at, project);
        held.revision.bump();
        held.projects_revision.bump();
        folder_changed
    }

    pub(crate) fn unlist_project(&self, machine: Machine, project: ProjectId) {
        let mut held = self.0.borrow_mut();
        if let Some(pending) = held.pending.get_mut(&machine) {
            pending.projects.remove(&project);
        }
        Arc::make_mut(&mut held.list).projects.remove(&ProjectAt::new(machine, project));
        held.revision.bump();
        held.projects_revision.bump();
    }

    pub(crate) fn not_loaded(&self, machine: Machine, threads: &[ThreadNotLoaded]) {
        let mut held = self.0.borrow_mut();
        Arc::make_mut(&mut held.list).not_loaded(machine, threads);
        held.revision.bump();
    }

    /// Folds a hub catalogue update, returning the `(machine, index)` entries whose repository and scratch metadata
    /// replaced what was held.
    pub(crate) fn catalogue(&self, listings: &[CachedListing], machines: &Machines) -> Vec<(Machine, usize)> {
        let mut held = self.0.borrow_mut();
        let Held { list, revision, projects_revision, pending, .. } = &mut *held;
        let list = Arc::make_mut(list);
        let mut remembered = Vec::new();
        let mut projects_changed = false;
        for (index, listing) in listings.iter().enumerate() {
            let Some(machine) = machines.named(&listing.machine) else { continue };
            let fresh = list.confirmed.insert(machine, listing.confirmed) != Some(listing.confirmed)
                || (listing.current && !list.via_hub.contains(&machine));
            if list.listed.contains(&machine) {
                if fresh && listing.current {
                    pending.insert(machine, PendingListing::from_cached(listing));
                }
                continue;
            }
            if fresh {
                list.contents(machine, &listing.projects, &listing.threads);
                projects_changed = true;
                remembered.push((machine, index));
                continue;
            }
            // A hub settings edit can change the projection of the same listing. Do not bring back a thread
            // or checkout whose deletion we have since seen directly.
            for project in &listing.projects {
                if let Some(existing) = list.projects.get_mut(&ProjectAt::new(machine, project.id))
                    && existing.folder == project.folder
                {
                    *existing = Arc::new(project.clone());
                    projects_changed = true;
                }
            }
        }
        list.reporting(listings, machines);
        revision.bump();
        if projects_changed {
            projects_revision.bump();
        }
        remembered
    }

    /// Keep the last view unless the hub has already supplied a newer one.
    pub(crate) fn dropped(&self, machine: Machine) -> Option<PendingMeta> {
        let mut held = self.0.borrow_mut();
        let Held { list, revision, projects_revision, pending, .. } = &mut *held;
        let list = Arc::make_mut(list);
        list.dropped(machine);
        revision.bump();
        let pending = pending.remove(&machine)?;
        list.contents_arcs(machine, pending.projects, pending.threads);
        projects_revision.bump();
        Some(PendingMeta { repositories: pending.repositories, scratch: pending.scratch })
    }

    pub(crate) fn forget(&self, machine: Machine) {
        let mut held = self.0.borrow_mut();
        held.pending.remove(&machine);
        Arc::make_mut(&mut held.list).forget(machine);
        held.revision.bump();
        held.projects_revision.bump();
    }
}

/// What a thread's row says of where it works: its branch, or the commit it is detached at, and whether that is in a
/// worktree of its own.
pub fn branch_named(head: Option<&Head>, worktree: bool) -> String {
    let at = match head {
        Some(Head::Branch(at) | Head::Detached(at)) => at.as_str(),
        None => "",
    };
    match (worktree, at.is_empty()) {
        (true, true) => "worktree".to_owned(),
        (true, false) => format!("worktree {at}"),
        (false, _) => at.to_owned(),
    }
}

/// The most lately active first, as the list shows them, and then by name.
pub fn projects_in_order<'a>(projects: impl IntoIterator<Item = &'a Project>) -> Vec<&'a Project> {
    let mut projects: Vec<&Project> = projects.into_iter().collect();
    projects.sort_by(|one, other| {
        let by_activity = other.activity().cmp(&one.activity());
        by_activity.then_with(|| one.title.cmp(&other.title)).then_with(|| one.id.cmp(&other.id))
    });
    projects
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::{ForkedFrom, Thread};

    fn side_chat(id: u64, parent: u64, archived: Option<u64>) -> ThreadSummary {
        let mut thread = Thread::new(ThreadId(id), "test", "/work");
        thread.forked_from =
            Some(ForkedFrom { thread: ThreadId(parent), turn: None, title: format!("side {id}"), side_chat: true });
        thread.place.archived = archived;
        thread.summary()
    }

    fn handoff(id: u64, source: u64) -> ThreadSummary {
        let mut thread = Thread::new(ThreadId(id), "test", "/work");
        thread.forked_from =
            Some(ForkedFrom { thread: ThreadId(source), turn: None, title: format!("handoff {id}"), side_chat: false });
        thread.summary()
    }

    #[test]
    fn side_chat_and_handoff_indices_stay_sorted_and_drop_archived_or_unlisted_entries() {
        let copy = ListCopy::default();
        let parent = ThreadAt::new(Machine::HERE, ThreadId(1));
        copy.relist(
            Machine::HERE,
            &[],
            &[
                Thread::new(ThreadId(1), "test", "/work").summary(),
                side_chat(2, 1, None),
                side_chat(5, 1, None),
                side_chat(4, 1, Some(999)),
                handoff(10, 1),
                handoff(12, 1),
            ],
        );

        let ids =
            |entries: Vec<(ThreadAt, &ThreadSummary)>| entries.into_iter().map(|(at, _)| at.id.0).collect::<Vec<_>>();
        assert_eq!(ids(copy.read().side_chats(parent)), [5, 2]);
        assert_eq!(ids(copy.read().handoffs(parent)), [12, 10]);

        // Unarchiving inserts mid-list in newest-first order; archiving and re-inserting at the head stay sorted.
        copy.list(Machine::HERE, side_chat(4, 1, None));
        assert_eq!(ids(copy.read().side_chats(parent)), [5, 4, 2]);
        copy.list(Machine::HERE, side_chat(5, 1, Some(1000)));
        assert_eq!(ids(copy.read().side_chats(parent)), [4, 2]);
        copy.list(Machine::HERE, side_chat(6, 1, None));
        assert_eq!(ids(copy.read().side_chats(parent)), [6, 4, 2]);

        // Unlisting removes from both indices cleanly.
        copy.unlist(Machine::HERE, ThreadId(6));
        copy.unlist(Machine::HERE, ThreadId(4));
        copy.unlist(Machine::HERE, ThreadId(12));
        assert_eq!(ids(copy.read().side_chats(parent)), [2]);
        assert_eq!(ids(copy.read().handoffs(parent)), [10]);
    }
}
