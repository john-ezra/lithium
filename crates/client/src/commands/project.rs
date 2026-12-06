//! Projects: adding, browsing for, renaming, and moving threads into one.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::ProjectAt;
use lithium_protocol::{ClientMessage, Defaults, ProjectAction};

impl Daemons {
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
