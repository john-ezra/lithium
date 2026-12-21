//! What matches across a machine's threads.

use super::{Client, Ticket};
use crate::machine::Machine;

/// The commands, each as [`crate::daemons::Daemons`]' own says.
impl Client {
    /// A newer search of the machine overtakes one still unanswered, which is then answered
    /// [`super::Outcome::Ended`].
    pub fn search(&self, machine: Machine, query: String) -> Ticket {
        self.ask(move |daemons| daemons.search(machine, query))
    }
}
