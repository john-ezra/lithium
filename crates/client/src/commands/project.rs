//! Projects: adding, browsing for, renaming, setting up, and moving threads into one.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::{Machine, ProjectAt, ThreadAt};
use crate::response::project::ProjectResponse;
use crate::response::{self, Response};
use lithium_protocol::request::ProjectChange;
use lithium_protocol::{Call, Defaults, Ended, ProjectAction, ProjectId, Streamed, WorkflowAsk, request};

impl Daemons {
    /// `~` names the home directory on the daemon's machine; any other path is absolute. A missing folder is made with
    /// its parents. A folder a project has already adds nothing, and is answered with that project.
    pub fn add_project(&self, machine: Machine, folder: String) -> Result<Ticket, NotSent> {
        self.project_made(machine, request::AddProject { folder })
    }

    /// `title` is trimmed and must not be empty.
    pub fn rename_project(&self, at: ProjectAt, title: String) -> Result<Ticket, NotSent> {
        self.edit_project(at, ProjectChange::Rename(title))
    }

    /// Where the folder of a project went, once it was renamed or moved outside Lithium: named as for
    /// [`Self::add_project`], but it must be there. Refused while the project's own folder is, and while one of its
    /// threads runs a turn or has a message waiting.
    pub fn locate_project(&self, at: ProjectAt, folder: String) -> Result<Ticket, NotSent> {
        self.project_call(at.machine, request::LocateProject { project: at.id, folder })
    }

    /// The project that holds the threads without a project, made the first time it is asked for. Refused where the
    /// daemon offers no threads without a project.
    pub fn open_scratch_project(&self, machine: Machine) -> Result<Ticket, NotSent> {
        self.project_made(machine, request::NoProject {})
    }

    /// Of a thread without a project: the project of its folder, new or the one that has it, takes the thread and every
    /// other thread without a project in that folder. Refused while any of them runs a turn or has a message waiting.
    pub fn make_project_from(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.project_call(at.machine, request::ProjectFromThread { thread: at.id })
    }

    /// The folders `path` names on the machine. `~` names the home directory, a path from `.` or `..` starts from
    /// `from`, and any other is absolute. A path ending in `/`, or `~` alone, lists that folder; any other lists the
    /// names in its parent that begin with its last part, ignoring case. Names beginning with a dot appear only where
    /// the path ends in `/` or its last part begins with a dot.
    pub fn browse_folders(&self, machine: Machine, path: String, from: Option<String>) -> Result<Ticket, NotSent> {
        self.call(machine, request::Browse { path, from }, |_, _, listed| {
            Some(response::read(listed, |listed| Response::Project(ProjectResponse::Browsed(listed))))
        })
    }

    /// Adds a project of another machine's to `machine`. Answered with where that stands each time it moves, and then
    /// with how it ended. It runs on if the link drops, and asked again with the same folder, it is followed again.
    pub fn add_checkout(&self, machine: Machine, mut asked: request::AddCheckout) -> Result<Ticket, NotSent> {
        let route = if let Some(destination) = &asked.copy_to {
            let machines = self.machines();
            let roster = machines.read();
            if roster.member_id(machine) != Some(destination) || destination == &asked.from.member {
                return Err(NotSent::Down);
            }
            roster.child_owner("", Some(&asked.from.member)).ok_or(NotSent::Down)?
        } else if self.machines().is_limited(machine) && asked.files.is_some() {
            asked.assign_to = Some(self.machines().read().member_id(machine).cloned().ok_or(NotSent::Down)?);
            Machine::HERE
        } else {
            machine
        };
        self.subscribe(route, asked, |_, _, read| {
            let read = match read {
                Streamed::Item(step) => ProjectResponse::Adding(step),
                Streamed::End(Ended::Completed(added)) => ProjectResponse::Added(Ok(added)),
                Streamed::End(Ended::Failed(failure)) => ProjectResponse::Added(Err(failure.message)),
                Streamed::End(Ended::Left | Ended::Deleted) => return None,
            };
            Some(Response::Project(read))
        })
    }

    /// Ends the adding under way on `machine` for that folder, which [`Self::add_checkout`]'s ticket then hears.
    pub fn stop_checkout(&self, machine: Machine, asked: request::StopCheckout) -> bool {
        self.send(machine, asked)
    }

    /// The workflows the machine keeps of the project, and what is done with them.
    pub fn project_workflows(&self, at: ProjectAt, ask: WorkflowAsk) -> Result<Ticket, NotSent> {
        self.call(at.machine, request::ProjectWorkflows { project: at.id, ask }, |_, _, answered| {
            Some(response::read(answered, |answer| Response::Project(ProjectResponse::Workflows(answer))))
        })
    }

    /// Overrides, for the project's new threads, the daemon's defaults and what it remembers. Answered once the list
    /// holds them, or refused.
    pub fn set_project_defaults(&self, at: ProjectAt, defaults: Defaults) -> Result<Ticket, NotSent> {
        self.edit_project(at, ProjectChange::Defaults(defaults))
    }

    /// In place of the project's actions. Answered once the list holds them, or refused.
    pub fn set_project_actions(&self, at: ProjectAt, actions: Vec<ProjectAction>) -> Result<Ticket, NotSent> {
        self.edit_project(at, ProjectChange::Actions(actions))
    }

    pub fn prefer_checkout(&self, at: ProjectAt) -> Result<Ticket, NotSent> {
        self.edit_project(at, ProjectChange::Prefer)
    }

    /// The local daemon resolves the owner's identity, even when that owner is offline.
    fn edit_project(&self, at: ProjectAt, change: ProjectChange) -> Result<Ticket, NotSent> {
        let machines = self.machines();
        if !machines.has(at.machine) {
            return Err(NotSent::Down);
        }
        let machine = machines.paired_name(at.machine);
        self.project_call(Machine::HERE, request::EditProject { machine, project: at.id, change })
    }

    /// Replied to once the list holds the project.
    fn project_made<C: Call<Reply = ProjectId> + 'static>(
        &self,
        machine: Machine,
        asked: C,
    ) -> Result<Ticket, NotSent> {
        self.call(machine, asked, |_, _, made| {
            Some(response::read(made, |project| Response::Project(ProjectResponse::Made(project))))
        })
    }

    /// Replied to once the list holds the change.
    fn project_call<C: Call<Reply = ()> + 'static>(&self, machine: Machine, asked: C) -> Result<Ticket, NotSent> {
        self.call(machine, asked, |_, _, changed| {
            Some(response::read(changed, |()| Response::Project(ProjectResponse::Changed)))
        })
    }
}
