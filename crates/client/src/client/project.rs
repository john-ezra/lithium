//! Projects and the list of them: adding, browsing for, renaming, setting up, and removing one, and moving threads into
//! one. The list each daemon keeps is read with which of its projects are one and which are being removed.

use super::machines::MachineState;
use super::snapshot::Read;
use super::{Client, Part, Snapshot, Ticket};
use crate::daemons::{Daemons, Page, Shown};
use crate::family::Family;
use crate::group::{self, Group, GroupKey, PickableProject};
use crate::home::LastProject;
use crate::machine::{Machine, ProjectAt, ThreadAt};
use crate::revision::Revision;
use crate::thread_list::ThreadList;
use lithium_protocol::request::AddCheckout;
use lithium_protocol::{Defaults, ProjectAction, WorkflowAsk};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

/// The commands, each as [`Daemons`]' own says.
impl Client {
    pub fn add_project(&self, machine: Machine, folder: String) -> Ticket {
        self.ask(move |daemons| daemons.add_project(machine, folder))
    }

    pub fn locate_project(&self, at: ProjectAt, folder: String) -> Ticket {
        self.ask(move |daemons| daemons.locate_project(at, folder))
    }

    pub fn rename_project(&self, at: ProjectAt, title: String) -> Ticket {
        self.ask(move |daemons| daemons.rename_project(at, title))
    }

    pub fn open_scratch_project(&self, machine: Machine) -> Ticket {
        self.ask(move |daemons| daemons.open_scratch_project(machine))
    }

    pub fn make_project_from(&self, at: ThreadAt) -> Ticket {
        self.ask(move |daemons| daemons.make_project_from(at))
    }

    pub fn browse_folders(&self, machine: Machine, path: String, from: Option<String>) -> Ticket {
        self.ask(move |daemons| daemons.browse_folders(machine, path, from))
    }

    pub fn add_checkout(&self, machine: Machine, asked: AddCheckout) -> Ticket {
        self.ask(move |daemons| daemons.add_checkout(machine, asked))
    }

    pub fn stop_checkout(&self, machine: Machine, folder: String) {
        self.change(move |daemons| _ = daemons.stop_checkout(machine, folder));
    }

    pub fn project_workflows(&self, at: ProjectAt, ask: WorkflowAsk) -> Ticket {
        self.ask(move |daemons| daemons.project_workflows(at, ask))
    }

    pub fn set_project_defaults(&self, at: ProjectAt, defaults: Defaults) -> Ticket {
        self.ask(move |daemons| daemons.set_project_defaults(at, defaults))
    }

    pub fn set_project_actions(&self, at: ProjectAt, actions: Vec<ProjectAction>) -> Ticket {
        self.ask(move |daemons| daemons.set_project_actions(at, actions))
    }

    pub fn prefer_checkout(&self, at: ProjectAt) -> Ticket {
        self.ask(move |daemons| daemons.prefer_checkout(at))
    }

    /// The project shows as [`Snapshot::removing`] until the daemon answers.
    pub fn remove_project(&self, project: ProjectAt) -> Ticket {
        self.ask(move |daemons| daemons.remove_project(project))
    }
}

impl Snapshot {
    /// The projects and threads each machine's daemon lists.
    pub fn list(&self) -> Arc<ThreadList> {
        self.list.told.list.clone()
    }

    /// Which of the listed threads are whose children, worked out as it is first read.
    pub fn family(&self) -> Arc<Family> {
        let told = &self.list.told;
        told.family.get_or_init(|| Arc::new(Family::of(&told.list.threads, &self.roster()))).clone()
    }

    /// Of the times the machine's daemon listed its threads and projects anew, in place of all that was held of them.
    pub fn relisted(&self, machine: Machine) -> Revision {
        self.list.told.relisted.get(&machine).copied().unwrap_or_default()
    }

    /// Which projects the listed one is one with, as the daemons last said.
    pub fn group_of(&self, at: ProjectAt) -> Option<GroupKey> {
        self.list.told.groups.get(&at).copied()
    }

    /// The group the project is listed in: one the daemons have yet to say is one with others is a group of its own.
    pub fn key_of(&self, at: ProjectAt) -> GroupKey {
        self.group_of(at).unwrap_or(GroupKey::Own(at))
    }

    /// Every group of the projects in `list`, which is this snapshot's, in the list's order.
    pub fn groups<'a>(&self, list: &'a ThreadList) -> Vec<Group<'a>> {
        group::groups(&list.projects, |at, _| self.key_of(at))
    }

    /// The title of the project the listed one is one with others in, as its home has it; none where the daemons have yet
    /// to say which it is one with.
    pub fn project_title(&self, at: ProjectAt) -> Option<String> {
        let projects = &self.list.told.list.projects;
        Some(group::group(projects, |at, _| self.key_of(at), self.group_of(at)?)?.title().to_owned())
    }

    /// The project of the thread the page shows, or the one its new thread is in, as listed.
    pub fn page_project(&self, page: Page) -> Option<ProjectAt> {
        let list = &self.list.told.list;
        Some(match page {
            Page::Thread(at) => ProjectAt::new(at.machine, list.threads.get(&at)?.project),
            Page::New(on) => ProjectAt::new(on, list.project_in(on, &self.new_thread.choices.folder)?.id),
        })
    }

    /// The name of the project the page's new thread is in, as the list names its group.
    pub fn new_project_title(&self, on: Machine) -> Option<String> {
        let key = self.key_of(self.page_project(Page::New(on))?);
        Some(group::group(&self.list.told.list.projects, |at, _| self.key_of(at), key)?.title().to_owned())
    }

    /// The projects the page's picker offers, the page's own first.
    pub fn pickable(&self, page: Page) -> Vec<PickableProject> {
        let current = self.page_project(page).and_then(|at| self.group_of(at));
        group::pickable(self.groups(&self.list.told.list), &self.roster(), page.machine(), current)
    }

    /// The project last used once a message goes from the page: its own, and none for a thread without one, which is in
    /// none to come back to.
    pub fn used_project(&self, page: Page) -> Option<LastProject> {
        let machine = page.machine();
        let folder = match page {
            Page::New(_) => self.new_thread.choices.folder.clone(),
            Page::Thread(at) => {
                let project = ProjectAt::new(at.machine, self.thread(at)?.thread().project);
                self.list.told.list.projects.get(&project)?.folder.clone()
            }
        };
        let scratch = self.offer(machine).and_then(|offer| offer.scratch);
        let in_project = !folder.is_empty() && scratch.as_ref() != Some(&folder);
        in_project.then(|| LastProject { machine: self.roster().paired_name(machine), folder })
    }

    /// Whether a machine that is up has yet to list its projects.
    pub fn unlisted(&self) -> bool {
        let list = &self.list.told.list;
        let waits =
            |state: &MachineState| state.down.is_none() && !state.dormant && !list.listed.contains(&state.machine);
        self.machines.iter().any(waits)
    }

    /// Whether any machine has a project to choose.
    pub fn any_project(&self) -> bool {
        self.list.told.any_project
    }

    /// Whether this client asked to remove the project, and the daemon has yet to answer.
    pub fn removing(&self, project: ProjectAt) -> bool {
        self.list.removing.contains(&project)
    }

    /// Whether the thread held is in no project: its project is the folder its daemon keeps such threads in.
    pub fn without_project(&self, at: ThreadAt) -> bool {
        let Some(of) = self.thread(at) else { return false };
        let list = self.list();
        let Some(project) = list.projects.get(&ProjectAt::new(at.machine, of.thread().project)) else { return false };
        self.offer(at.machine).is_some_and(|offer| offer.scratch.as_deref() == Some(project.folder.as_str()))
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Listed {
    told: Arc<Told>,
    removing: HashSet<ProjectAt>,
}

/// What the daemons listed, and what follows from it, shared with the part before where none of it moved.
#[derive(Debug, Default)]
struct Told {
    /// Of the list, of which projects are one, and of the machines, which say where projects may be.
    revisions: (Revision, (Revision, Revision), Revision),
    list: Arc<ThreadList>,
    /// Every snapshot that shares this part has the same machines, whose revision is among those above.
    family: OnceLock<Arc<Family>>,
    relisted: HashMap<Machine, Revision>,
    groups: HashMap<ProjectAt, GroupKey>,
    any_project: bool,
}

/// What was listed by its revisions, and the projects being removed, which are few, by value.
impl Read for Listed {
    const PART: Part = Part::List;

    fn read(daemons: &Daemons, _: &Shown, before: &Self) -> Option<Self> {
        let list = daemons.thread_list();
        let (grouping, machines) = (daemons.grouping(), daemons.machines());
        let revisions = (list.revision(), grouping.revision(), machines.revision());
        let removing = daemons.every_removing();
        if (revisions, &removing) == (before.told.revisions, &before.removing) {
            return None;
        }
        let told = match revisions == before.told.revisions {
            true => before.told.clone(),
            false => {
                let (relisted, list) = (list.every_relisted(), list.read());
                let groups = list.projects.iter().map(|(at, project)| (*at, grouping.key_of(*at, &project.folder)));
                let groups = groups.collect();
                let any_project = daemons.any_project();
                Arc::new(Told { revisions, list, family: OnceLock::new(), relisted, groups, any_project })
            }
        };
        Some(Self { told, removing })
    }
}
