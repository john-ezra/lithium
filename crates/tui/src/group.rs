//! [`Grouping`] holds the whole of the rule. A project's repository is what its daemon last said of it; until it says,
//! the project is a group of its own.

use lithium_client::daemons::Ticket;
use lithium_client::machine::{Machine, ProjectAt};
use lithium_protocol::{Project, ProjectRepository};
use std::cmp::Ordering;
use std::collections::HashMap;

pub const NO_PROJECT: &str = "No project";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupKey {
    Own(ProjectAt),
    Repository(Repository),
    /// The project that holds its machine's threads without a project; every machine's shares this key.
    NoProject,
}

/// By the number [`Grouping`] gave it as it first heard the name, so that a key stays a value the list's cursor can
/// copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Repository(usize);

#[derive(Default)]
pub struct Grouping {
    /// A project with that folder is its machine's "No project".
    scratch: HashMap<Machine, String>,
    repositories: HashMap<ProjectAt, Repository>,
    /// Only grows, so that a number names one repository for as long as the interface runs.
    named: HashMap<String, Repository>,
    /// The request last asked of each machine, since an answer to an earlier one may come after it.
    asked: HashMap<Machine, Ticket>,
}

impl Grouping {
    pub fn key_of(&self, at: ProjectAt, project: &Project) -> GroupKey {
        if self.scratch.get(&at.machine) == Some(&project.folder) {
            return GroupKey::NoProject;
        }
        self.repositories.get(&at).map_or(GroupKey::Own(at), |repository| GroupKey::Repository(*repository))
    }

    pub fn scratch(&mut self, machine: Machine, folder: Option<String>) {
        match folder {
            Some(folder) => self.scratch.insert(machine, folder),
            None => self.scratch.remove(&machine),
        };
    }

    /// `None` where the daemon could not be asked.
    pub fn asking(&mut self, machine: Machine, ticket: Option<Ticket>) {
        match ticket {
            Some(ticket) => self.asked.insert(machine, ticket),
            None => self.asked.remove(&machine),
        };
    }

    /// Taken only if they answer the request last asked of it. Says whether they did.
    pub fn answered(&mut self, machine: Machine, ticket: Ticket, projects: Vec<ProjectRepository>) -> bool {
        if self.asked.get(&machine) != Some(&ticket) {
            return false;
        }
        self.asked.remove(&machine);
        self.repositories.retain(|at, _| at.machine != machine);
        for ProjectRepository { project, repository } in projects {
            let Some(repository) = repository else { continue };
            let next = Repository(self.named.len());
            let repository = *self.named.entry(repository).or_insert(next);
            self.repositories.insert(ProjectAt::new(machine, project), repository);
        }
        true
    }

    pub fn forget(&mut self, machine: Machine) {
        self.scratch.remove(&machine);
        self.repositories.retain(|at, _| at.machine != machine);
        self.asked.remove(&machine);
    }
}

/// This machine's projects first, then each paired machine's.
pub struct Group<'a> {
    pub key: GroupKey,
    members: Vec<(ProjectAt, &'a Project)>,
}

impl<'a> Group<'a> {
    pub fn title(&self) -> &'a str {
        match self.key {
            GroupKey::NoProject => NO_PROJECT,
            GroupKey::Own(_) | GroupKey::Repository(_) => &self.members[0].1.title,
        }
    }

    pub fn members(&self) -> &[(ProjectAt, &'a Project)] {
        &self.members
    }

    /// `machine` is that of the page shown.
    pub fn acts_on(&self, machine: Machine) -> (ProjectAt, &'a Project) {
        *self.members.iter().find(|(at, _)| at.machine == machine).unwrap_or(&self.members[0])
    }

    pub fn spans_machines(&self) -> bool {
        self.members.iter().any(|(at, _)| at.machine != self.members[0].0.machine)
    }

    fn activity(&self) -> Option<u64> {
        self.members.iter().filter_map(|(_, project)| project.activity()).max()
    }

    fn comes_before(&self, other: &Self) -> Ordering {
        let (at, other_at) = (self.members[0].0, other.members[0].0);
        let by_activity = other.activity().cmp(&self.activity());
        let by_title = by_activity.then_with(|| self.title().cmp(other.title()));
        by_title.then_with(|| at.id.cmp(&other_at.id)).then_with(|| at.machine.cmp(&other_at.machine))
    }
}

pub fn groups<'a>(projects: &'a HashMap<ProjectAt, Project>, grouping: &Grouping) -> Vec<Group<'a>> {
    let mut members: HashMap<GroupKey, Vec<(ProjectAt, &Project)>> = HashMap::new();
    for (at, project) in projects {
        members.entry(grouping.key_of(*at, project)).or_default().push((*at, project));
    }
    let mut groups: Vec<Group> = members
        .into_iter()
        .map(|(key, mut members)| {
            members.sort_unstable_by_key(|(at, _)| *at);
            Group { key, members }
        })
        .collect();
    groups.sort_unstable_by(Group::comes_before);
    groups
}

/// The group of that key, gathered alone, as [`groups`] would hold it.
pub fn group<'a>(projects: &'a HashMap<ProjectAt, Project>, grouping: &Grouping, key: GroupKey) -> Option<Group<'a>> {
    let of_it = projects.iter().filter(|(at, project)| grouping.key_of(**at, project) == key);
    let mut members: Vec<_> = of_it.map(|(at, project)| (*at, project)).collect();
    members.sort_unstable_by_key(|(at, _)| *at);
    (!members.is_empty()).then_some(Group { key, members })
}
