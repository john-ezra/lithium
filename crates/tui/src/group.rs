//! The groups the list shows its projects in, as T3 Code's sidebar groups the projects of every linked machine by a
//! logical key: the projects that share a key show as one, in one row, above the threads of them all. [`Grouping`]
//! holds the whole of the rule, which is T3 Code's default, grouping by repository: every machine's project that holds
//! its threads without a project shares one key; any other project whose folder is a clone of a repository, as its
//! primary remote names it, shares the key of that repository with every project of it, on whichever machine and on
//! the same machine alike; and a project with no such remote, or whose remote is a path on its machine, has a key of
//! its own. A project whose key no other shares is a group of one, which shows and acts as the project alone does.
//!
//! A project's repository is what its daemon last said of it, as asked when the machine's projects are listed and
//! again when one of them is added or changes; until it says, the project is a group of its own.

use crate::machine::{At, Machine, ProjectAt};
use lithium_protocol::{Project, ProjectRepository};
use std::cmp::Ordering;
use std::collections::HashMap;

/// What the group of the threads without a project is titled, whatever each machine's project is, as T3 Code titles
/// it in its sidebar and its header.
pub const NO_PROJECT: &str = "No project";

/// What the projects of a group share.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// The project alone, as its daemon numbers it.
    Own(ProjectAt),
    /// The repository the folders of its projects are clones of.
    Repository(Repository),
    /// The project that holds its machine's threads without a project, which every machine's shares, as T3 Code's
    /// scratch projects share one scope.
    NoProject,
}

/// A repository a daemon named, by the number [`Grouping`] gave it as it first heard the name, so that a key stays a
/// value the list's cursor can copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Repository(usize);

/// What the key of each project is made of besides the project itself, as the daemons have said it.
#[derive(Default)]
pub struct Grouping {
    /// The folder each machine's daemon keeps its threads without a project in: a project with that folder is its
    /// machine's "No project", as T3 Code knows its own.
    scratch: HashMap<Machine, String>,
    repositories: HashMap<ProjectAt, Repository>,
    /// Each repository named so far, by its name, which only grows, so that a number names one repository for as long
    /// as the interface runs.
    named: HashMap<String, Repository>,
    /// The number of the request of each machine's repositories that is still to be answered, the last asked of it,
    /// since an answer to an earlier one may come after it.
    asked: HashMap<Machine, u64>,
}

impl Grouping {
    /// The key of `project`, `at` on its machine.
    pub fn key_of(&self, at: ProjectAt, project: &Project) -> Key {
        if self.scratch.get(&at.machine) == Some(&project.folder) {
            return Key::NoProject;
        }
        self.repositories.get(&at).map_or(Key::Own(at), |repository| Key::Repository(*repository))
    }

    /// Takes it that `machine`'s daemon keeps its threads without a project in `folder`, or offers none.
    pub fn scratch(&mut self, machine: Machine, folder: Option<String>) {
        match folder {
            Some(folder) => self.scratch.insert(machine, folder),
            None => self.scratch.remove(&machine),
        };
    }

    /// Takes it that `machine`'s daemon was asked for its projects' repositories by the request `request`, which
    /// stands in place of any asked of it before.
    pub fn asking(&mut self, machine: Machine, request: u64) {
        self.asked.insert(machine, request);
    }

    /// Takes `projects`, the repository of each project of `machine`, in place of what it said before, if they answer
    /// the request last asked of it; and says whether they did.
    pub fn answered(&mut self, machine: Machine, request: u64, projects: Vec<ProjectRepository>) -> bool {
        if self.asked.get(&machine) != Some(&request) {
            return false;
        }
        self.asked.remove(&machine);
        self.repositories.retain(|at, _| at.machine != machine);
        for ProjectRepository { project, repository } in projects {
            let Some(repository) = repository else { continue };
            let next = Repository(self.named.len());
            let repository = *self.named.entry(repository).or_insert(next);
            self.repositories.insert(At::new(machine, project), repository);
        }
        true
    }

    /// Forgets everything `machine`'s daemon said.
    pub fn forget(&mut self, machine: Machine) {
        self.scratch.remove(&machine);
        self.repositories.retain(|at, _| at.machine != machine);
        self.asked.remove(&machine);
    }
}

/// The projects that share `key`, this machine's first and then each paired machine's, as T3 Code's group has the
/// primary environment's project stand for it.
pub struct Group<'a> {
    pub key: Key,
    members: Vec<(ProjectAt, &'a Project)>,
}

impl<'a> Group<'a> {
    /// What its row is titled.
    pub fn title(&self) -> &'a str {
        match self.key {
            Key::NoProject => NO_PROJECT,
            Key::Own(_) | Key::Repository(_) => &self.members[0].1.title,
        }
    }

    pub fn members(&self) -> &[(ProjectAt, &'a Project)] {
        &self.members
    }

    /// The project a key pressed on its row acts on, `machine` being that of the page shown: the one on that machine,
    /// or else the first, as T3 Code starts a group's new thread on the machine of the thread open, and else in the
    /// project that stands for the group.
    pub fn acts_on(&self, machine: Machine) -> (ProjectAt, &'a Project) {
        *self.members.iter().find(|(at, _)| at.machine == machine).unwrap_or(&self.members[0])
    }

    /// Whether its projects are on more than one machine, so that nothing but a thread's own row says which machine
    /// the thread is on.
    pub fn spans_machines(&self) -> bool {
        self.members.iter().any(|(at, _)| at.machine != self.members[0].0.machine)
    }

    /// When any of its projects was last at work, as [`Project::activity`] says of one.
    fn activity(&self) -> Option<u64> {
        self.members.iter().filter_map(|(_, project)| project.activity()).max()
    }

    /// Which of it and `other` shows first, as T3 Code orders its groups: the one last at work, then by title.
    fn comes_before(&self, other: &Self) -> Ordering {
        let (at, other_at) = (self.members[0].0, other.members[0].0);
        let by_activity = other.activity().cmp(&self.activity());
        let by_title = by_activity.then_with(|| self.title().cmp(other.title()));
        by_title.then_with(|| at.id.cmp(&other_at.id)).then_with(|| at.machine.cmp(&other_at.machine))
    }
}

/// `projects` in their groups, as `grouping` keys them, in the order the list shows them.
pub fn groups<'a>(projects: &'a HashMap<ProjectAt, Project>, grouping: &Grouping) -> Vec<Group<'a>> {
    let mut members: HashMap<Key, Vec<(ProjectAt, &Project)>> = HashMap::new();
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
