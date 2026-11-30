//! The groups the list shows its projects in, as T3 Code's sidebar groups the projects of every linked machine by a
//! logical key: the projects that share a key show as one, in one row, above the threads of them all. [`key_of`] is
//! the whole of the rule, and a project whose key no other shares is a group of one, which shows and acts as the
//! project alone does.

use crate::machine::{Machine, ProjectAt};
use lithium_protocol::Project;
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
    /// The project that holds its machine's threads without a project, which every machine's shares, as T3 Code's
    /// scratch projects share one scope.
    NoProject,
}

/// The key of `project`, `at` on its machine, where `scratch` holds the folder each machine's daemon keeps its threads
/// without a project in: a project with that folder is its machine's "No project", as T3 Code knows its own.
pub fn key_of(scratch: &HashMap<Machine, String>, at: ProjectAt, project: &Project) -> Key {
    match scratch.get(&at.machine) {
        Some(folder) if *folder == project.folder => Key::NoProject,
        _ => Key::Own(at),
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
            Key::Own(_) => &self.members[0].1.title,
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

/// `projects` in their groups, in the order the list shows them.
pub fn groups<'a>(projects: &'a HashMap<ProjectAt, Project>, scratch: &HashMap<Machine, String>) -> Vec<Group<'a>> {
    let mut members: HashMap<Key, Vec<(ProjectAt, &Project)>> = HashMap::new();
    for (at, project) in projects {
        members.entry(key_of(scratch, *at, project)).or_default().push((*at, project));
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
