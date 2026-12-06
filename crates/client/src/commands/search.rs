//! What matches across a machine's threads.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use lithium_protocol::ClientMessage;

impl Daemons {
    /// Matches titles, branches, projects, and message text, leaving out delegated threads.
    pub fn search(&self, machine: Machine, query: String) -> Result<Ticket, NotSent> {
        self.command_read(machine, ClientMessage::Search { query })
    }
}
