//! The groups the list shows, in its order, of the projects the client library's [`Grouping`] says are one.

use lithium_client::data::Project;
use lithium_client::group::{GroupKey, Grouping};
use lithium_client::machine::{Machine, ProjectAt};
use std::cmp::Ordering;
use std::collections::HashMap;

pub const NO_PROJECT: &str = "No project";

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

    /// Where a new thread in the group starts: as [`Self::acts_on`], but on a machine of `avoided` only where no other
    /// machine has the project.
    pub fn starts_on(&self, machine: Machine, avoided: &[Machine]) -> (ProjectAt, &'a Project) {
        let others = || self.members.iter().filter(|(at, _)| !avoided.contains(&at.machine));
        *others().find(|(at, _)| at.machine == machine).or_else(|| others().next()).unwrap_or(&self.members[0])
    }

    /// The machines the project is said to live on: each that has it and is no worker, or, where only workers have
    /// it, those.
    pub fn lives_on(&self, is_worker: impl Fn(Machine) -> bool) -> Vec<Machine> {
        let all = || self.members.iter().map(|(at, _)| at.machine);
        let others: Vec<Machine> = all().filter(|machine| !is_worker(*machine)).collect();
        if others.is_empty() { all().collect() } else { others }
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
        members.entry(grouping.key_of(*at, &project.folder)).or_default().push((*at, project));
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
    let of_it = projects.iter().filter(|(at, project)| grouping.key_of(**at, &project.folder) == key);
    let mut members: Vec<_> = of_it.map(|(at, project)| (*at, project)).collect();
    members.sort_unstable_by_key(|(at, _)| *at);
    (!members.is_empty()).then_some(Group { key, members })
}
