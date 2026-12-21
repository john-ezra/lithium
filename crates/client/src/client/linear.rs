//! Linear's issues, asked through the daemon.

use super::{Client, Ticket};
use crate::machine::Machine;
use lithium_protocol::LinearAsk;

/// The commands, each as [`crate::daemons::Daemons`]' own says.
impl Client {
    pub fn ask_linear(&self, machine: Machine, ask: LinearAsk) -> Ticket {
        self.ask(move |daemons| daemons.ask_linear(machine, ask))
    }
}
