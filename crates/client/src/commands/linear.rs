//! Linear's issues, asked through the daemon.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use lithium_protocol::{ClientMessage, LinearAsk};

impl Daemons {
    pub fn ask_linear(&self, machine: Machine, ask: LinearAsk) -> Result<Ticket, NotSent> {
        self.request(machine, ClientMessage::Linear { ask }).ok_or(NotSent::Down)
    }
}
