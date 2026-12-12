//! What matches across a machine's threads.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use crate::response::search::SearchResponse;
use crate::response::{self, Response};
use lithium_protocol::{FailureKind, Found, request};

impl Daemons {
    /// Matches titles, branches, projects, and message text, leaving out delegated threads. A newer one overtakes
    /// any earlier one still unanswered on the link, of which nothing is then told.
    pub fn search(&self, machine: Machine, query: String) -> Result<Ticket, NotSent> {
        self.call(machine, request::Search { query }, |_, _, found| match found {
            Err(failure) if failure.kind == FailureKind::Overtaken => None,
            found => Some(response::read(found, |Found { threads, messages }| {
                Response::Search(SearchResponse::Found { threads, messages })
            })),
        })
    }
}
