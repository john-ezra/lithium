//! What a machine's threads used.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use crate::response::usage::UsageResponse;
use crate::response::{self, Response};
use lithium_protocol::request;

impl Daemons {
    /// In each of the periods that begin at `starts`, in milliseconds since the Unix epoch, the earliest first. Each
    /// lasts until the next, and the last until now. Threads deleted since are included.
    pub fn usage(&self, machine: Machine, starts: Vec<u64>) -> Result<Ticket, NotSent> {
        self.call(machine, request::Usage { starts }, |_, _, report| {
            Some(response::read(report, |report| Response::Usage(UsageResponse::Reported(report))))
        })
    }
}
