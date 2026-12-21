//! What a machine's threads used.

use super::{Client, Ticket};
use crate::machine::Machine;

/// The commands, each as [`crate::daemons::Daemons`]' own says.
impl Client {
    pub fn usage(&self, machine: Machine, starts: Vec<u64>) -> Ticket {
        self.ask(move |daemons| daemons.usage(machine, starts))
    }
}
