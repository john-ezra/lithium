//! Group by project identity across machines. Only older listings need a repository lookup.

use crate::daemons::{Offers, Ticket};
use crate::machine::{Machine, ProjectAt, Roster};
use crate::revision::Revision;
use lithium_protocol::{Project, ProjectRepository};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// What the group of threads without a project is called.
pub const NO_PROJECT: &str = "No project";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupKey {
    Own(ProjectAt),
    Project(lithium_protocol::SendId),
    Repository(Repository),
    /// The project that holds its machine's threads without a project; every machine's shares this key.
    NoProject,
}

/// By the number [`Grouping`] gave it as it first heard the name, so that a key stays a value an app can copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Repository(u64);

/// Clones share the one record, so that a view reading the grouping reads it as the daemons last said.
#[derive(Clone)]
pub struct Grouping {
    record: Rc<RefCell<Record>>,
    offers: Offers,
}

#[derive(Default)]
struct Record {
    repositories: HashMap<ProjectAt, Repository>,
    /// Only grows, so that a number names one repository for as long as the app runs.
    named: HashMap<String, Repository>,
    /// The request last asked of each machine, since an answer to an earlier one may come after it.
    asked: HashMap<Machine, Asked>,
    revision: Revision,
}

struct Asked {
    ticket: Ticket,
    /// Its projects changed since, so that what it answers may already be out of date.
    again: bool,
}

impl Grouping {
    /// `offers` says each machine's folder for threads without a project.
    pub(crate) fn new(offers: Offers) -> Self {
        Self { record: Rc::default(), offers }
    }

    pub fn project_key(&self, at: ProjectAt, project: &Project) -> GroupKey {
        if self.offers.scratch_is(at.machine, &project.folder) {
            return GroupKey::NoProject;
        }
        project.identity.map_or_else(|| self.key_of(at, &project.folder), GroupKey::Project)
    }

    /// Of the project at `at`, whose folder is `folder`.
    pub fn key_of(&self, at: ProjectAt, folder: &str) -> GroupKey {
        if self.offers.scratch_is(at.machine, folder) {
            return GroupKey::NoProject;
        }
        let record = self.record.borrow();
        record.repositories.get(&at).map_or(GroupKey::Own(at), |repository| GroupKey::Repository(*repository))
    }

    /// `None` where the daemon could not be asked.
    pub(crate) fn asking(&self, machine: Machine, ticket: Option<Ticket>) {
        let mut record = self.record.borrow_mut();
        match ticket {
            Some(ticket) => record.asked.insert(machine, Asked { ticket, again: false }),
            None => record.asked.remove(&machine),
        };
    }

    /// Whether the machine still owes an answer, by `awaits`, and is then to be asked again once it comes.
    pub(crate) fn ask_after(&self, machine: Machine, awaits: impl FnOnce(Ticket) -> bool) -> bool {
        let mut record = self.record.borrow_mut();
        let Some(asked) = record.asked.get_mut(&machine).filter(|asked| awaits(asked.ticket)) else { return false };
        asked.again = true;
        true
    }

    /// Taken only if they answer the request last asked of it. Returns whether to ask it again.
    pub(crate) fn answered(&self, machine: Machine, ticket: Ticket, projects: &[ProjectRepository]) -> bool {
        let last =
            self.record.borrow().asked.get(&machine).filter(|asked| asked.ticket == ticket).map(|asked| asked.again);
        let Some(again) = last else { return false };
        self.remember(machine, projects);
        again
    }

    pub(crate) fn remember(&self, machine: Machine, projects: &[ProjectRepository]) {
        let mut record = self.record.borrow_mut();
        record.asked.remove(&machine);
        record.revision.bump();
        record.repositories.retain(|at, _| at.machine != machine);
        for ProjectRepository { project, repository } in projects {
            let Some(repository) = repository else { continue };
            let next = Repository(record.named.len() as u64);
            let repository = *record.named.entry(repository.clone()).or_insert(next);
            record.repositories.insert(ProjectAt::new(machine, *project), repository);
        }
    }

    pub(crate) fn forget(&self, machine: Machine) {
        let mut record = self.record.borrow_mut();
        record.repositories.retain(|at, _| at.machine != machine);
        record.asked.remove(&machine);
        record.revision.bump();
    }

    /// Of which projects are of one repository, and of the folder each machine keeps threads without one in.
    pub fn revision(&self) -> (Revision, Revision) {
        (self.record.borrow().revision, self.offers.revision())
    }
}

/// A project as the projects list shows it: the folders of one group, this machine's first, then each paired machine's.
/// Every checkout contributes its owner's threads, including when that owner is offline, and the preferred one seeds a
/// new thread.
pub struct Group<'a> {
    pub key: GroupKey,
    /// A preference can be unsettled while a folder awaits registration.
    homes: Vec<(ProjectAt, &'a Project)>,
    checkouts: Vec<(ProjectAt, &'a Project)>,
}

impl<'a> Group<'a> {
    pub fn title(&self) -> &'a str {
        match self.key {
            GroupKey::NoProject => NO_PROJECT,
            GroupKey::Own(_) | GroupKey::Repository(_) | GroupKey::Project(_) => &self.first().1.title,
        }
    }

    fn first(&self) -> (ProjectAt, &'a Project) {
        *self.homes.first().unwrap_or_else(|| &self.checkouts[0])
    }

    /// Whether a folder of it is not there.
    pub fn missing(&self) -> bool {
        self.lost(Machine::HERE).is_some()
    }

    /// The folder of it that is not there, `machine`'s before another's: the one that locating its folder acts on. The
    /// folder of threads without a project is made again as one starts, so its absence is never said.
    pub fn lost(&self, machine: Machine) -> Option<(ProjectAt, &'a Project)> {
        let lost = || self.members().filter(|(_, project)| project.missing && self.key != GroupKey::NoProject);
        lost().find(|(at, _)| at.machine == machine).or_else(|| lost().next())
    }

    /// Every folder of the group, whose threads are its threads.
    pub fn members(&self) -> impl Iterator<Item = (ProjectAt, &'a Project)> + '_ {
        self.homes.iter().chain(&self.checkouts).copied()
    }

    pub fn homes(&self) -> &[(ProjectAt, &'a Project)] {
        &self.homes
    }

    pub fn checkouts(&self) -> &[(ProjectAt, &'a Project)] {
        &self.checkouts
    }

    pub fn acts_on(&self, machine: Machine) -> (ProjectAt, &'a Project) {
        self.homes.iter().find(|(at, _)| at.machine == machine).copied().unwrap_or_else(|| self.first())
    }

    pub fn starts_on(&self, machine: Machine, avoided: &[Machine]) -> Option<(ProjectAt, &'a Project)> {
        let eligible = |(at, _): &&(ProjectAt, &Project)| !avoided.contains(&at.machine);
        self.homes
            .iter()
            .filter(eligible)
            .find(|(at, _)| at.machine == machine)
            .or_else(|| self.homes.iter().find(eligible))
            .or_else(|| self.checkouts.iter().find(eligible))
            .copied()
    }

    /// Which machine it is on, by the one rule that says it wherever a project is named: nothing where its home is
    /// this machine, `on` its home where that is another, and `also on` where this machine and another each keep it as
    /// a project. Checkouts with no project to be seen always say theirs.
    pub fn placed(&self, machines: &Roster) -> String {
        let named = |folders: &[(ProjectAt, &Project)], this_too: bool| {
            let elsewhere = folders.iter().filter(|(at, _)| this_too || at.machine != Machine::HERE);
            let mut names: Vec<String> = elsewhere.map(|(at, _)| machines.name(at.machine)).collect();
            names.sort_by_cached_key(|name| name.to_lowercase());
            names.dedup();
            names.join(", ")
        };
        let here = self.homes.iter().any(|(at, _)| at.machine == Machine::HERE);
        match named(&self.homes, false) {
            _ if self.homes.is_empty() && self.key != GroupKey::NoProject => {
                format!("checkout on {}", named(&self.checkouts, true))
            }
            elsewhere if elsewhere.is_empty() => String::new(),
            elsewhere if here => format!("also on {elsewhere}"),
            elsewhere => format!("on {elsewhere}"),
        }
    }

    fn activity(&self) -> Option<u64> {
        self.members().filter_map(|(_, project)| project.activity()).max()
    }

    fn comes_before(&self, other: &Self) -> Ordering {
        let (at, other_at) = (self.first().0, other.first().0);
        let by_activity = other.activity().cmp(&self.activity());
        let by_title = by_activity.then_with(|| self.title().cmp(other.title()));
        by_title.then_with(|| at.id.cmp(&other_at.id)).then_with(|| at.machine.cmp(&other_at.machine))
    }

    fn of(key: GroupKey, mut members: Vec<(ProjectAt, &'a Project)>) -> Self {
        members.sort_unstable_by_key(|(at, _)| *at);
        let (checkouts, homes) = members.into_iter().partition(|(_, project)| project.checkout);
        Group { key, homes, checkouts }
    }
}

/// Every group of the projects, in the list's order, each project's key given by `key_of`.
pub fn groups<'a>(
    projects: &'a HashMap<ProjectAt, Arc<Project>>,
    key_of: impl Fn(ProjectAt, &Project) -> GroupKey,
) -> Vec<Group<'a>> {
    let mut members: HashMap<GroupKey, Vec<(ProjectAt, &Project)>> = HashMap::new();
    for (at, project) in projects {
        members.entry(key_of(*at, project)).or_default().push((*at, &**project));
    }
    let mut groups: Vec<Group> = members.into_iter().map(|(key, members)| Group::of(key, members)).collect();
    groups.sort_unstable_by(Group::comes_before);
    groups
}

/// The group of that key, gathered alone, as [`groups`] would hold it.
pub fn group<'a>(
    projects: &'a HashMap<ProjectAt, Arc<Project>>,
    key_of: impl Fn(ProjectAt, &Project) -> GroupKey,
    key: GroupKey,
) -> Option<Group<'a>> {
    let of_it = projects.iter().filter(|(at, project)| key_of(**at, project) == key);
    let members: Vec<_> = of_it.map(|(at, project)| (*at, &**project)).collect();
    (!members.is_empty()).then(|| Group::of(key, members))
}

/// A group of projects as search and a new thread's project picker offer it, by the project it acts on.
#[derive(Clone, Debug, PartialEq)]
pub struct PickableProject {
    pub key: GroupKey,
    pub at: ProjectAt,
    pub title: String,
    pub folder: String,
    /// The other machines its projects are on, or empty where all are on this one.
    pub on: String,
    /// Each of its projects' titles and folders, which search finds it by.
    pub names: Vec<String>,
}

/// A row for each group, in the order given but with `current`'s first: every machine's projects, whether or not the
/// list shows their folder. Each acts on its project where a new thread of it starts from `machine`, as
/// [`Group::starts_on`] has it, so checkouts with no project to be seen are not among them.
pub fn pickable(
    groups: Vec<Group>,
    machines: &Roster,
    machine: Machine,
    current: Option<GroupKey>,
) -> Vec<PickableProject> {
    let avoided = machines.avoided();
    let pick = |group: Group| {
        let (at, project) = group.starts_on(machine, &avoided)?;
        let (title, folder, on) = (group.title().to_owned(), project.folder.clone(), group.placed(machines));
        let names = group.members().flat_map(|(_, member)| [member.title.clone(), member.folder.clone()]);
        Some(PickableProject { key: group.key, at, title, folder, on, names: names.collect() })
    };
    let mut pickable: Vec<PickableProject> = groups.into_iter().filter_map(pick).collect();
    if let Some(at) = pickable.iter().position(|pickable| Some(pickable.key) == current) {
        let current = pickable.remove(at);
        pickable.insert(0, current);
    }
    pickable
}
