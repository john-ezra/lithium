//! Projects: adding, browsing for, renaming, and moving threads into one.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use lithium_protocol::ClientMessage;

impl Daemons {
    /// The folders `path` names on the machine. `~` names the home directory, a path from `.` or `..` starts from
    /// `from`, and any other is absolute. A path ending in `/`, or `~` alone, lists that folder; any other lists the
    /// names in its parent that begin with its last part, ignoring case. Names beginning with a dot appear only where
    /// the path ends in `/` or its last part begins with a dot.
    pub fn browse_folders(&self, machine: Machine, path: String, from: Option<String>) -> Result<Ticket, NotSent> {
        self.command(machine, ClientMessage::Browse { path, from })
    }
}
