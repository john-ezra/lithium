//! Projects: adding, browsing for, renaming, setting up, and moving threads into one.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::{Machine, ProjectAt, ThreadAt};
use crate::response::project::ProjectResponse;
use crate::response::{self, Response};
use lithium_protocol::request::CarriedProject;
use lithium_protocol::{Call, Defaults, ProjectAction, ProjectId, request};

impl Daemons {
    /// `~` names the home directory on the daemon's machine; any other path is absolute. A missing folder is made with
    /// its parents. A folder a project has already adds nothing, and is answered with that project.
    pub fn add_project(&self, machine: Machine, folder: String) -> Result<Ticket, NotSent> {
        self.project_made(machine, request::AddProject { folder })
    }

    /// `title` is trimmed and must not be empty.
    pub fn rename_project(&self, at: ProjectAt, title: String) -> Result<Ticket, NotSent> {
        self.project_call(at.machine, request::RenameProject { project: at.id, title })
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

    /// Overrides, for the project's new threads, the daemon's defaults and what it remembers. Answered once the list
    /// holds them, or refused.
    pub fn set_project_defaults(&self, at: ProjectAt, defaults: Defaults) -> Result<Ticket, NotSent> {
        self.project_call(at.machine, request::SetProjectDefaults { project: at.id, defaults })
    }

    /// In place of the project's actions. Answered once the list holds them, or refused.
    pub fn set_project_actions(&self, at: ProjectAt, actions: Vec<ProjectAction>) -> Result<Ticket, NotSent> {
        self.project_call(at.machine, request::SetProjectActions { project: at.id, actions })
    }

    /// The folder is kept as a project, which makes its machine the project's home, with `carried` in place of its own
    /// name, defaults, and actions where a home moved from another machine brings them. Refused on a worker.
    pub fn make_project_home(&self, at: ProjectAt, carried: Option<CarriedProject>) -> Result<Ticket, NotSent> {
        self.project_call(at.machine, request::MakeProjectHome { project: at.id, carried })
    }

    /// The folder is kept as a checkout of a project another machine keeps, with what it held as a project unshown.
    pub fn make_project_checkout(&self, at: ProjectAt) -> Result<Ticket, NotSent> {
        self.project_call(at.machine, request::MakeProjectCheckout { project: at.id })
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
