//! Projects: adding, browsing for, renaming, and moving threads into one.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::{Machine, ProjectAt};
use lithium_protocol::{ClientMessage, Defaults, ProjectAction};

impl Daemons {
    /// The folders `path` names on the machine. `~` names the home directory, a path from `.` or `..` starts from
    /// `from`, and any other is absolute. A path ending in `/`, or `~` alone, lists that folder; any other lists the
    /// names in its parent that begin with its last part, ignoring case. Names beginning with a dot appear only where
    /// the path ends in `/` or its last part begins with a dot.
    pub fn browse_folders(&self, machine: Machine, path: String, from: Option<String>) -> Result<Ticket, NotSent> {
        self.command(machine, ClientMessage::Browse { path, from })
    }

    /// Overrides, for the project's new threads, the daemon's defaults and what it remembers. Answered once the project
    /// holds them, as [`Daemons::project`] then reads it, or refused.
    pub fn set_project_defaults(&self, at: ProjectAt, defaults: Defaults) -> Result<Ticket, NotSent> {
        self.command(at.machine, ClientMessage::SetProjectDefaults { project: at.id, defaults })
    }

    /// In place of the project's actions. Answered once the project holds them, as [`Daemons::project`] then reads it,
    /// or refused.
    pub fn set_project_actions(&self, at: ProjectAt, actions: Vec<ProjectAction>) -> Result<Ticket, NotSent> {
        self.command(at.machine, ClientMessage::SetProjectActions { project: at.id, actions })
    }
}
