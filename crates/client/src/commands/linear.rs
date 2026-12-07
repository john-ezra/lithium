//! Linear's issues, asked through the daemon.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use crate::response::Response;
use crate::response::linear::LinearResponse;
use lithium_protocol::{LinearAsk, request};

impl Daemons {
    /// Only this and an agent's own issue tools may make the daemon reach Linear.
    pub fn ask_linear(&self, machine: Machine, ask: LinearAsk) -> Result<Ticket, NotSent> {
        self.call(machine, request::Linear { ask }, |_, _, answered| {
            Some(Response::Linear(LinearResponse::Answered(answered.map_err(|failure| failure.message))))
        })
    }
}
