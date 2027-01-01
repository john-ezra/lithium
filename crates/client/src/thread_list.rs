//! The threads and projects each machine's daemon lists, as the library holds them from what the daemons say.

use crate::family::Family;
use crate::machine::{Machine, Machines, ProjectAt, ThreadAt};
use crate::revision::Revision;
use lithium_protocol::{
    Head, HeldListing, ListingChange, Project, ProjectId, ProjectRepository, ThreadId, ThreadNotLoaded, ThreadSummary,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// Every machine's list, as its daemon last told it. Each entry is shared by the copies of the list, so that a change to
/// a list still being read copies only what changed.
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
    /// A full listing received while the direct workspace still has priority. It can
    /// retire threads as well as add them. Later workspace edits apply to both.
    pending: HashMap<Machine, Contents>,
    /// Last catalogue confirmation in milliseconds since the epoch, independent of a live listing.
    pub confirmed: HashMap<Machine, u64>,
}

/// What the group's stream has said the other machines list, each by its name, kept so that the stream need say only
/// what changed. What each lists is shared with the lists made of it.
#[derive(Default)]
pub(crate) struct Listings(BTreeMap<String, Listing>);

#[derive(Default)]
pub(crate) struct Listing {
    held: Option<HeldListing>,
    confirmed: u64,
    current: bool,
    contents: Contents,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Contents {
    projects: Vec<Arc<Project>>,
    threads: Vec<Arc<ThreadSummary>>,
    places: Arc<Places>,
}

/// What a catalogue says of a machine's projects besides listing them.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Places {
    pub(crate) repositories: Vec<ProjectRepository>,
    pub(crate) scratch: Option<String>,
}

impl Listings {
    pub(crate) fn held(&self) -> BTreeMap<String, HeldListing> {
        self.iter().filter_map(|(name, listing)| Some((name.clone(), listing.held.clone()?))).collect()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &Listing)> {
        self.0.iter()
    }

    pub(crate) fn change(&mut self, changed: impl IntoIterator<Item = ListingChange>, gone: &[String], first: bool) {
        let mut before = if first { std::mem::take(&mut self.0) } else { BTreeMap::new() };
        for ListingChange { machine, start, confirmed, current, scratch, projects, repositories, threads } in changed {
            let previous = start.filter(|s| s.resumed).and_then(|_| before.remove(&machine));
            let listing = self.0.entry(machine).or_default();
            if let Some(start) = start {
                if let Some(previous) = previous {
                    listing.contents.threads = previous.contents.threads;
                }
                listing.held = Some(HeldListing::new(start));
            } else if let Some(held) = &mut listing.held {
                for thread in &threads.put {
                    held.listed(thread);
                }
                for &id in &threads.gone {
                    held.unlisted(id);
                }
            }
            (listing.confirmed, listing.current) = (confirmed, current);
            projects.make(&mut listing.contents.projects);
            threads.make(&mut listing.contents.threads);
            let places = Arc::make_mut(&mut listing.contents.places);
            places.scratch = scratch;
            repositories.make(&mut places.repositories);
        }
        self.0.retain(|machine, _| !gone.contains(machine));
    }
}

fn shared<T: Clone>(listed: &[T]) -> Vec<Arc<T>> {
    listed.iter().cloned().map(Arc::new).collect()
}

impl ThreadList {
    pub fn activity_current(&self, machine: Machine) -> bool {
        self.listed.contains(&machine) || self.via_hub.contains(&machine)
    }

    pub(crate) fn reporting(&mut self, listings: &[(Machine, &Listing)]) {
        self.via_hub = listings.iter().filter(|(_, listing)| listing.current).map(|(machine, _)| *machine).collect();
    }

    /// The project on `machine` whose folder is `folder`.
    pub fn project_in(&self, machine: Machine, folder: &str) -> Option<&Project> {
        let mut projects = self.projects.iter().filter(|(at, _)| at.machine == machine);
        projects.find(|(_, project)| project.folder == folder).map(|(_, project)| &**project)
    }

    /// The projects on `machine`, in the order every list shows them: [`projects_in_order`].
    pub fn projects_on(&self, machine: Machine) -> Vec<Project> {
        let own = self.projects.iter().filter(|(at, _)| at.machine == machine).map(|(_, project)| &**project);
        projects_in_order(own).into_iter().cloned().collect()
    }

    /// The side chats beside `thread` that are not archived, newest first.
    pub fn side_chats(&self, thread: ThreadAt) -> Vec<(ThreadAt, &ThreadSummary)> {
        let beside = |(at, summary): &(&ThreadAt, &Arc<ThreadSummary>)| {
            at.machine == thread.machine
                && summary.side_chat
                && summary.parent == Some(thread.id)
                && summary.place.archived.is_none()
        };
        let mut chats: Vec<(ThreadAt, &ThreadSummary)> =
            self.threads.iter().filter(beside).map(|(at, summary)| (*at, &**summary)).collect();
        chats.sort_by_key(|(at, _)| std::cmp::Reverse(at.id.0));
        chats
    }

    pub(crate) fn replace(&mut self, machine: Machine, projects: &[Project], threads: Vec<Arc<ThreadSummary>>) {
        self.pending.remove(&machine);
        self.contents(machine, shared(projects), threads);
        self.listed.insert(machine);
    }

    /// Returns where its projects are, if the catalogue replaces that too.
    pub(crate) fn remember(&mut self, machine: Machine, listing: &Listing) -> Option<Arc<Places>> {
        let fresh = self.confirmed.insert(machine, listing.confirmed) != Some(listing.confirmed)
            || (listing.current && !self.via_hub.contains(&machine));
        if self.listed.contains(&machine) {
            if fresh && listing.current {
                self.pending.insert(machine, listing.contents.clone());
            }
            return None;
        }
        if fresh {
            let Contents { projects, threads, places } = listing.contents.clone();
            self.contents(machine, projects, threads);
            return Some(places);
        }
        // A hub settings edit can change the projection of the same listing. Do not bring back a thread
        // or checkout whose deletion we have since seen directly.
        for project in &listing.contents.projects {
            if let Some(held) = self.projects.get_mut(&ProjectAt::new(machine, project.id))
                && held.folder == project.folder
            {
                *held = project.clone();
            }
        }
        None
    }

    fn contents(&mut self, machine: Machine, projects: Vec<Arc<Project>>, threads: Vec<Arc<ThreadSummary>>) {
        self.projects.retain(|at, _| at.machine != machine);
        self.threads.retain(|at, _| at.machine != machine);
        self.projects.extend(projects.into_iter().map(|project| (ProjectAt::new(machine, project.id), project)));
        self.threads.extend(threads.into_iter().map(|thread| (ThreadAt::new(machine, thread.id), thread)));
    }

    pub(crate) fn list(&mut self, machine: Machine, thread: &ThreadSummary) {
        let thread = Arc::new(thread.clone());
        if let Some(listing) = self.pending.get_mut(&machine) {
            listing.threads.retain(|t| t.id != thread.id);
            listing.threads.push(thread.clone());
        }
        self.threads.insert(ThreadAt::new(machine, thread.id), thread);
    }

    pub(crate) fn unlist(&mut self, machine: Machine, thread: ThreadId) {
        if let Some(listing) = self.pending.get_mut(&machine) {
            listing.threads.retain(|t| t.id != thread);
        }
        self.threads.remove(&ThreadAt::new(machine, thread));
    }

    pub(crate) fn list_project(&mut self, machine: Machine, project: &Project) {
        let project = Arc::new(project.clone());
        if let Some(listing) = self.pending.get_mut(&machine) {
            listing.projects.retain(|p| p.id != project.id);
            listing.projects.push(project.clone());
        }
        self.projects.insert(ProjectAt::new(machine, project.id), project);
    }

    pub(crate) fn unlist_project(&mut self, machine: Machine, project: ProjectId) {
        if let Some(listing) = self.pending.get_mut(&machine) {
            listing.projects.retain(|p| p.id != project);
        }
        self.projects.remove(&ProjectAt::new(machine, project));
    }

    pub(crate) fn not_loaded(&mut self, machine: Machine, threads: &[ThreadNotLoaded]) {
        self.not_loaded.insert(machine, threads.to_vec());
    }

    /// Keep the last view unless the hub has already supplied a newer one, whose places are then returned.
    pub(crate) fn dropped(&mut self, machine: Machine) -> Option<Arc<Places>> {
        self.listed.remove(&machine);
        // The local daemon carries the catalogue independently of direct work connections.
        if machine == Machine::HERE {
            self.via_hub.clear();
        }
        self.not_loaded.remove(&machine);
        let Contents { projects, threads, places } = self.pending.remove(&machine)?;
        self.contents(machine, projects, threads);
        Some(places)
    }

    pub(crate) fn forget(&mut self, machine: Machine) {
        self.dropped(machine);
        self.via_hub.remove(&machine);
        self.confirmed.remove(&machine);
        self.projects.retain(|at, _| at.machine != machine);
        self.threads.retain(|at, _| at.machine != machine);
    }
}

/// The list the library holds, shared with whoever reads it.
#[derive(Clone, Default)]
pub struct ListCopy(Rc<RefCell<Held>>);

#[derive(Default)]
struct Held {
    list: Arc<ThreadList>,
    revision: Revision,
    relisted: HashMap<Machine, Revision>,
    /// Of the list and the machines at these revisions.
    family: Option<(Revision, Revision, Arc<Family>)>,
}

impl ListCopy {
    /// The list as it stands, which nothing heard later changes. A change folded in while a snapshot is still held
    /// copies the maps, though not what they list, so one is read and let go rather than kept.
    pub fn read(&self) -> Arc<ThreadList> {
        self.0.borrow().list.clone()
    }

    pub fn revision(&self) -> Revision {
        self.0.borrow().revision
    }

    /// Which of the listed threads are whose children, worked out once for each change of the list or the machines.
    pub fn family(&self, machines: &Machines) -> Arc<Family> {
        let mut held = self.0.borrow_mut();
        let (list, roster) = (held.revision, machines.revision());
        if let Some((of_list, of_roster, family)) = &held.family
            && (*of_list, *of_roster) == (list, roster)
        {
            return family.clone();
        }
        let family = Arc::new(Family::of(&held.list.threads, &machines.read()));
        held.family = Some((list, roster, family.clone()));
        family
    }

    /// Of the times the machine's daemon listed its threads and projects anew, in place of all that was held of them.
    pub fn relisted(&self, machine: Machine) -> Revision {
        self.0.borrow().relisted.get(&machine).copied().unwrap_or_default()
    }

    /// Of every machine, as [`Self::relisted`] says.
    pub(crate) fn every_relisted(&self) -> HashMap<Machine, Revision> {
        self.0.borrow().relisted.clone()
    }

    pub(crate) fn change<R>(&self, change: impl FnOnce(&mut ThreadList) -> R) -> R {
        let mut held = self.0.borrow_mut();
        held.revision.bump();
        change(Arc::make_mut(&mut held.list))
    }

    pub(crate) fn relist(&self, machine: Machine, projects: &[Project], threads: Vec<Arc<ThreadSummary>>) {
        self.change(|list| list.replace(machine, projects, threads));
        self.0.borrow_mut().relisted.entry(machine).or_default().bump();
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
