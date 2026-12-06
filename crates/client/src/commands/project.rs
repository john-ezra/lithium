//! Projects: adding, browsing for, renaming, and making one of a thread's folder.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::{Machine, ProjectAt, ThreadAt};
use lithium_protocol::ClientMessage;

impl Daemons {
    /// `~` names the home directory on the daemon's machine; any other path is absolute. A missing folder is made with
    /// its parents. A folder a project has already adds nothing, and is answered with that project.
    pub fn add_project(&self, machine: Machine, folder: String) -> Result<Ticket, NotSent> {
        self.command(machine, ClientMessage::AddProject { folder })
    }

    /// `title` is trimmed and must not be empty.
    pub fn rename_project(&self, at: ProjectAt, title: String) -> Result<Ticket, NotSent> {
        self.command(at.machine, ClientMessage::RenameProject { project: at.id, title })
    }

    /// The project that holds the threads without a project, made the first time it is asked for. Refused where the
    /// daemon offers no threads without a project.
    pub fn open_scratch_project(&self, machine: Machine) -> Result<Ticket, NotSent> {
        self.command(machine, ClientMessage::NoProject)
    }

    /// Of a thread without a project: the project of its folder, new or the one that has it, takes the thread and every
    /// other thread without a project in that folder. Refused while any of them runs a turn or has a message waiting.
    pub fn make_project_from(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.command(at.machine, ClientMessage::ProjectFromThread { thread: at.id })
    }

    /// The folders `path` names on the machine. `~` names the home directory, a path from `.` or `..` starts from
    /// `from`, and any other is absolute. A path ending in `/`, or `~` alone, lists that folder; any other lists the
    /// names in its parent that begin with its last part, ignoring case. Names beginning with a dot appear only where
    /// the path ends in `/` or its last part begins with a dot.
    pub fn browse_folders(&self, machine: Machine, path: String, from: Option<String>) -> Result<Ticket, NotSent> {
        self.command(machine, ClientMessage::Browse { path, from })
    }
}
