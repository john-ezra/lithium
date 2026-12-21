use super::rows::Row;
use super::{List, Spot, StandingWord, capitalized, cycle};
use crate::fit::{folder_as_shown, one_line, wrapped};
use crate::settings::{CheckoutHeld, HomeOffered, ProjectHeld};
use lithium_client::data::{Project, ProjectId, SendId, ThreadId, ThreadSummary};
use lithium_client::group::{self, Group, GroupKey, PickableProject};
use lithium_client::home::{self, Finding, LastProject};
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::search::Listing;
use lithium_client::thread_list::ThreadList;
use opentui::prelude::{App, Color, Theme};
use std::cmp::Ordering;
use std::sync::Arc;

pub const NO_START_ON_MACHINE: &str = "Choose a machine set to Both to start a conversation.";

/// Search reads the list as the projects column shows it.
impl Listing for OnMachine<'_> {
    fn machine(&self) -> Machine {
        self.machine
    }

    fn summary(&self, at: ThreadAt) -> Option<&ThreadSummary> {
        self.copy.threads.get(&at)
    }

    fn listed(&self) -> Vec<(ThreadAt, &ThreadSummary)> {
        self.list.row_threads(&self.copy).collect()
    }

    fn project_title(&self, at: ProjectAt) -> Option<String> {
        let key = self.list.grouping.key_of(at, &self.copy.projects.get(&at)?.folder);
        Some(self.list.group(&self.copy, key)?.title().to_owned())
    }

    fn pickable(&self) -> Vec<PickableProject> {
        self.list.pickable(self.machine, None)
    }

    fn name(&self, machine: Machine) -> String {
        self.list.machines.name(machine)
    }
}

/// The list as it stands, as seen from one machine; made to be read and let go, as the copy it holds is.
pub struct OnMachine<'a> {
    list: &'a List,
    copy: Arc<ThreadList>,
    machine: Machine,
}

impl OnMachine<'_> {
    pub fn at(&self, id: ThreadId) -> ThreadAt {
        ThreadAt::new(self.machine, id)
    }

    pub fn on(&self, machine: Machine) -> OnMachine<'_> {
        self.list.on(machine)
    }

    pub fn summary(&self, id: ThreadId) -> Option<&ThreadSummary> {
        self.copy.threads.get(&ThreadAt::new(self.machine, id))
    }

    pub fn project(&self, id: ProjectId) -> Option<&Project> {
        self.copy.projects.get(&ProjectAt::new(self.machine, id))
    }

    /// The name of the project the folder is or is a checkout of, as its home has it.
    pub fn project_title(&self, id: ProjectId) -> Option<String> {
        Listing::project_title(self, ProjectAt::new(self.machine, id))
    }

    /// Each eligible checkout on the chosen machine, including alternatives.
    pub fn projects(&self) -> Vec<Project> {
        let machine = self.machine;
        let own = self
            .copy
            .projects
            .iter()
            .filter(move |(at, _)| at.machine == machine && self.list.machines.hosts_projects(machine));
        let own = own.map(|(_, project)| project);
        projects_in_order(own).into_iter().cloned().collect()
    }

    pub fn row_word(&self, thread: &ThreadSummary, theme: &Theme) -> (&'static str, Color) {
        let activity = self.list.family().activity(&self.copy, self.at(thread.id));
        self.list.row_stands(&self.copy, activity, self.machine, thread).drawn(theme)
    }
}

impl List {
    pub fn on(&self, machine: Machine) -> OnMachine<'_> {
        OnMachine { list: self, copy: self.copy.read(), machine }
    }

    pub fn key_of(&self, id: ProjectAt) -> Option<GroupKey> {
        self.copy.read().projects.get(&id).map(|project| self.grouping.key_of(id, &project.folder))
    }

    pub(super) fn group<'a>(&self, list: &'a ThreadList, key: GroupKey) -> Option<Group<'a>> {
        group::group(&list.projects, |at, project| self.grouping.key_of(at, &project.folder), key)
    }

    /// Every machine's projects, as [`group::pickable`] offers them from `machine`, with `current`'s first.
    pub fn pickable(&self, machine: Machine, current: Option<ProjectAt>) -> Vec<PickableProject> {
        let current = current.and_then(|at| self.key_of(at));
        group::pickable(self.groups(&self.copy.read()), &self.machines.read(), machine, current)
    }

    pub(super) fn groups<'a>(&self, list: &'a ThreadList) -> Vec<Group<'a>> {
        group::groups(&list.projects, |at, project| self.grouping.key_of(at, &project.folder))
    }

    pub(super) fn placed(&self, group: &Group) -> String {
        group.placed(&self.machines.read())
    }

    /// The name of the project `id` is, or is a checkout of, and its machine by the rule of [`Self::placed`]: said
    /// unless it is this machine's project.
    pub fn project_named(&self, app: &App, id: ProjectAt) -> Option<(String, String)> {
        let list = self.copy.read();
        let (group, kept) = (self.group(&list, self.key_of(id)?)?, list.projects.get(&id)?);
        let on = match id.machine != Machine::HERE || kept.checkout {
            true => format!(" on {}", one_line(app, &self.machines.name(id.machine))),
            false => String::new(),
        };
        let title = match kept.checkout || group.key == GroupKey::NoProject {
            true => group.title(),
            false => &kept.title,
        };
        Some((one_line(app, title), on))
    }

    /// A matching repository can briefly have two preferred folders before registration settles.
    /// Keep its settings together throughout.
    pub fn in_settings(&self, app: &App, up: &dyn Fn(Machine) -> bool) -> Vec<ProjectHeld> {
        let list = self.copy.read();
        self.groups(&list)
            .into_iter()
            .map(|group| {
                let preferred = group.homes().first().map(|(at, _)| *at);
                let mut places = group.members().filter(|(at, _)| self.machines.hosts_projects(at.machine));
                let home = places.next().map(|(at, project)| (at, project.clone()));
                let name = one_line(app, group.title());
                let checkouts = group
                    .members()
                    .map(|(at, project)| CheckoutHeld {
                        at,
                        machine: one_line(app, &self.machines.name(at.machine)),
                        folder: one_line(app, &folder_as_shown(&project.folder, self.home.as_deref())),
                    })
                    .collect();
                let homes = self.homes_offered(app, &group, preferred, up);
                ProjectHeld { name, home, checkouts, homes }
            })
            .collect()
    }

    fn homes_offered(
        &self,
        app: &App,
        group: &Group,
        preferred: Option<ProjectAt>,
        up: &dyn Fn(Machine) -> bool,
    ) -> Vec<HomeOffered> {
        if group.key == GroupKey::NoProject {
            return Vec::new();
        }
        let places: Vec<_> = group.members().filter(|(at, _)| self.machines.hosts_projects(at.machine)).collect();
        if places.len() < 2 && preferred.is_some() {
            return Vec::new();
        }
        places
            .into_iter()
            .map(|(at, kept)| {
                let machine = one_line(app, &beginning(&self.machines.name(at.machine)));
                let folder = one_line(app, &folder_as_shown(&kept.folder, self.home.as_deref()));
                let is_home = Some(at) == preferred;
                let said = if up(at.machine) { folder } else { format!("{folder} · offline") };
                let refused = is_home.then(|| format!("{machine} is already preferred."));
                HomeOffered { at, machine, said, is_home, refused }
            })
            .collect()
    }

    pub fn available_for_settings(&self, at: ProjectAt, up: &dyn Fn(Machine) -> bool) -> ProjectAt {
        if up(at.machine) {
            return at;
        }
        let list = self.copy.read();
        let Some(group) = self.key_of(at).and_then(|key| self.group(&list, key)) else { return at };
        group
            .members()
            .find(|(other, _)| self.machines.hosts_projects(other.machine) && up(other.machine))
            .map_or(at, |(other, _)| other)
    }

    pub fn can_prefer(&self, of: ProjectAt, to: ProjectAt) -> bool {
        self.machines.hosts_projects(to.machine) && self.key_of(of).is_some_and(|key| self.key_of(to) == Some(key))
    }

    pub fn home_asked(&self, app: &App, of: ProjectAt, to: ProjectAt, inside: usize) -> Option<Vec<String>> {
        if !self.can_prefer(of, to) {
            return None;
        }
        let (title, _) = self.project_named(app, of)?;
        let machine = one_line(app, &self.machines.name(to.machine));
        let question = format!("Prefer {machine} for new threads in “{title}”? Existing threads stay where they are.");
        Some(wrapped(app, &question, inside))
    }

    /// Pick a destination only when making a fresh draft. Never retarget an existing draft
    /// when a delayed listing arrives or the preferred machine comes back.
    pub fn preferred(&self, machine: Machine, folder: &str) -> Option<(Machine, String)> {
        let list = self.copy.read();
        let current = list.project_in(machine, folder)?;
        let key = self.key_of(ProjectAt::new(machine, current.id))?;
        let group = self.group(&list, key)?;
        let (at, project) = group.starts_on(machine, &self.machines.avoided())?;
        Some((at.machine, project.folder.clone()))
    }

    /// Where a new thread goes by default, as [`home::home`] has it; never to `besides`, a project that is going.
    pub fn home(
        &self,
        last: Option<&LastProject>,
        besides: Option<ProjectAt>,
        avoided: &[Machine],
    ) -> Option<(Machine, String)> {
        let (list, roster) = (self.copy.read(), self.machines.read());
        home::home(&self.groups(&list), last.and_then(|last| last.at(&roster)), besides, avoided)
    }

    /// Where a new thread nothing placed goes now, as [`Finding::found`] has it.
    pub fn found(
        &self,
        last: Option<&LastProject>,
        avoided: &[Machine],
        unlisted: bool,
        alone: Option<(Machine, String)>,
        placed: bool,
    ) -> Option<(Machine, String)> {
        let (list, roster) = (self.copy.read(), self.machines.read());
        let groups = self.groups(&list);
        let last = last.and_then(|last| last.at(&roster));
        Finding { groups: &groups, last, avoided, unlisted, alone, placed }.found()
    }

    pub fn newest_in(&self, id: ProjectAt) -> Option<ThreadAt> {
        let (list, family) = (self.copy.read(), self.family());
        list.threads
            .iter()
            .filter(|(at, thread)| at.machine == id.machine && thread.project == id.id && family.lists(**at, thread))
            .map(|(at, _)| *at)
            .max_by_key(|at| at.id.0)
    }

    fn in_project<'a>(
        &self,
        list: &'a ThreadList,
        key: GroupKey,
    ) -> impl Iterator<Item = (ThreadAt, &'a ThreadSummary)> + use<'a> {
        let group = self.group(list, key);
        list.threads.iter().filter_map(move |(at, thread)| {
            let member =
                group.as_ref()?.members().any(|(project, _)| project == ProjectAt::new(at.machine, thread.project));
            member.then_some((*at, thread))
        })
    }

    pub fn project_starts(&self, at: ThreadAt) -> Option<Vec<SendId>> {
        let list = self.copy.read();
        let thread = list.threads.get(&at)?;
        let project = ProjectAt::new(at.machine, thread.project);
        if thread.place.settled.is_some() || !self.family().lists(at, thread) {
            return None;
        }
        let starts =
            self.in_project(&list, self.key_of(project)?).filter_map(|(_, t)| t.started_by).collect::<Vec<_>>();
        (!starts.is_empty()).then_some(starts)
    }

    pub fn project_threads(&self, key: GroupKey) -> Vec<(ThreadAt, Option<SendId>)> {
        let list = self.copy.read();
        let family = self.family();
        let mut threads: Vec<_> = self
            .in_project(&list, key)
            .filter(|(at, thread)| thread.place.settled.is_none() && family.lists(*at, thread))
            .collect();
        threads.sort_unstable_by_key(|(at, t)| std::cmp::Reverse((t.active, at.machine, at.id.0)));
        threads.into_iter().map(|(at, t)| (at, t.started_by)).collect()
    }

    pub fn adjacent_project(&self, current: Option<GroupKey>, previous: bool) -> Option<GroupKey> {
        let avoided = self.machines.avoided();
        let projects: Vec<_> = self
            .rows(&self.copy.read())
            .into_iter()
            .filter_map(|row| {
                let Row::Project(group) = row else { return None };
                let key = group.key;
                // A project with only workers can still have an existing thread to resume.
                (Some(key) == current
                    || group.starts_on(self.page.machine, &avoided).is_some()
                    || !self.project_threads(key).is_empty())
                .then_some(key)
            })
            .collect();
        let index = projects.iter().position(|key| Some(*key) == current);
        Some(projects[cycle(projects.len(), index, previous)?])
    }

    pub fn start_in_group(
        &self,
        key: GroupKey,
        on: Machine,
        avoided: &[Machine],
    ) -> Result<(Machine, String), &'static str> {
        let list = self.copy.read();
        let group = self.group(&list, key).ok_or("Project unavailable.")?;
        let (at, project) = group.starts_on(on, avoided).ok_or(NO_START_ON_MACHINE)?;
        Ok((at.machine, project.folder.clone()))
    }

    pub fn lists_projects(&self) -> bool {
        !self.copy.read().projects.is_empty()
    }

    pub(super) fn alone(&self, thread: ThreadAt) -> bool {
        let project = self.copy.read().threads.get(&thread).map(|held| ProjectAt::new(thread.machine, held.project));
        project.and_then(|project| self.key_of(project)) == Some(GroupKey::NoProject)
    }

    pub(super) fn turned(&mut self, app: &App, title: &str) {
        self.say(format!("Project created: {}", one_line(app, title)));
    }

    /// Use the chosen row to identify the project. Resolve its preferred checkout when the draft opens.
    pub(super) fn starts_in(
        &mut self,
        chosen: Option<Spot>,
        on: Machine,
        avoided: &[Machine],
    ) -> Option<(Machine, String)> {
        match chosen {
            Some(Spot::Draft(id)) if id != self.current_draft() => {
                let draft = self.draft(id)?;
                Some((draft.machine, draft.new.folder.clone()))
            }
            Some(Spot::Draft(_)) => Some((self.page.machine, self.page.folder.clone())),
            Some(Spot::Thread(id)) => {
                let list = self.copy.read();
                let thread = list.threads.get(&id)?;
                let project = list.projects.get(&ProjectAt::new(id.machine, thread.project));
                Some((id.machine, project.map_or(&thread.folder, |project| &project.folder).clone()))
            }
            Some(Spot::Project(key)) => match self.start_in_group(key, on, avoided) {
                Ok(home) => Some(home),
                Err(reason) => {
                    self.tell(reason.to_owned());
                    None
                }
            },
            Some(Spot::Settled) => None,
            None => Some((self.page.machine, self.page.folder.clone())),
        }
    }
}

/// A machine's name where it begins a row or a sentence: only this machine's is in words of Lithium's own.
fn beginning(name: &str) -> String {
    if name == "this machine" { capitalized(name) } else { name.to_owned() }
}

pub fn projects_in_order<'a>(projects: impl IntoIterator<Item = &'a Project>) -> Vec<&'a Project> {
    let mut projects: Vec<&Project> = projects.into_iter().collect();
    projects.sort_by(|one, other| comes_before(one, other));
    projects
}

fn comes_before(one: &Project, other: &Project) -> Ordering {
    let by_activity = other.activity().cmp(&one.activity());
    by_activity.then_with(|| one.title.cmp(&other.title)).then_with(|| one.id.cmp(&other.id))
}
