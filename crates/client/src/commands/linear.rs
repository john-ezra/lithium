//! Linear's issues, asked through the daemon.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use lithium_protocol::{ClientMessage, LinearAsk};

impl Daemons {
    /// Only this and an agent's own issue tools may make the daemon reach Linear.
    pub fn ask_linear(&self, machine: Machine, ask: LinearAsk) -> Result<Ticket, NotSent> {
        self.command_read(machine, ClientMessage::Linear { ask })
    }
}
