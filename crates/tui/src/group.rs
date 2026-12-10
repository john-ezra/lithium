//! The groups the list shows, in its order, of the folders the client library's [`Grouping`] says are one: a project
//! and its checkouts. A project is the record its home keeps, and a checkout is a folder of the same repository on
//! another machine, which has nothing of the project but its place.

use lithium_client::data::Project;
use lithium_client::group::{GroupKey, Grouping};
use lithium_client::machine::{Machine, ProjectAt};
use std::cmp::Ordering;
use std::collections::HashMap;

pub const NO_PROJECT: &str = "No project";

/// This machine's folders first, then each paired machine's.
pub struct Group<'a> {
    pub key: GroupKey,
    /// The projects, which are one unless machines that are sat at each keep the repository as a project.
    homes: Vec<(ProjectAt, &'a Project)>,
    checkouts: Vec<(ProjectAt, &'a Project)>,
}

impl<'a> Group<'a> {
    /// The project's name, as its home has it. Checkouts with no project to be seen go by their folder's name, which
    /// is all their daemon titles them.
    pub fn title(&self) -> &'a str {
        match self.key {
            GroupKey::NoProject => NO_PROJECT,
            GroupKey::Own(_) | GroupKey::Repository(_) => &self.first().1.title,
        }
    }

    fn first(&self) -> (ProjectAt, &'a Project) {
        *self.homes.first().unwrap_or_else(|| &self.checkouts[0])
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

    /// The project a change to the group is made to, `machine` being that of the page shown. `None` for checkouts
    /// with no project to be seen.
    pub fn acts_on(&self, machine: Machine) -> Option<(ProjectAt, &'a Project)> {
        self.homes.iter().find(|(at, _)| at.machine == machine).or(self.homes.first()).copied()
    }

    /// Where a new thread in the group starts: as [`Self::acts_on`], but on a machine of `avoided` only where no other
    /// machine is the project's home. Never in a checkout.
    pub fn starts_on(&self, machine: Machine, avoided: &[Machine]) -> Option<(ProjectAt, &'a Project)> {
        let others = || self.homes.iter().filter(|(at, _)| !avoided.contains(&at.machine));
        others().find(|(at, _)| at.machine == machine).or_else(|| others().next()).or(self.homes.first()).copied()
    }

    pub fn spans_machines(&self) -> bool {
        let first = self.first().0.machine;
        self.members().any(|(at, _)| at.machine != first)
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

pub fn groups<'a>(projects: &'a HashMap<ProjectAt, Project>, grouping: &Grouping) -> Vec<Group<'a>> {
    let mut members: HashMap<GroupKey, Vec<(ProjectAt, &Project)>> = HashMap::new();
    for (at, project) in projects {
        members.entry(grouping.key_of(*at, &project.folder)).or_default().push((*at, project));
    }
    let mut groups: Vec<Group> = members.into_iter().map(|(key, members)| Group::of(key, members)).collect();
    groups.sort_unstable_by(Group::comes_before);
    groups
}

/// The group of that key, gathered alone, as [`groups`] would hold it.
pub fn group<'a>(projects: &'a HashMap<ProjectAt, Project>, grouping: &Grouping, key: GroupKey) -> Option<Group<'a>> {
    let of_it = projects.iter().filter(|(at, project)| grouping.key_of(**at, &project.folder) == key);
    let members: Vec<_> = of_it.map(|(at, project)| (*at, project)).collect();
    (!members.is_empty()).then(|| Group::of(key, members))
}
