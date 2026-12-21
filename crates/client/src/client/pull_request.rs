//! A pull request a thread links: reading it, reading what it changes, and acting on it.

use super::{Client, Ticket};
use crate::commands::pull_request::PullRequestAt;
use lithium_protocol::PullRequestAct;

/// The commands, each as [`crate::daemons::Daemons`]' own says.
impl Client {
    pub fn read_pull_request(&self, at: PullRequestAt) -> Ticket {
        self.ask(move |daemons| daemons.read_pull_request(at))
    }

    pub fn read_pull_request_diff(&self, at: PullRequestAt, page: Option<u32>) -> Ticket {
        self.ask(move |daemons| daemons.read_pull_request_diff(at, page))
    }

    pub fn act_on_pull_request(&self, at: PullRequestAt, act: PullRequestAct) -> Ticket {
        self.ask(move |daemons| daemons.act_on_pull_request(at, act))
    }
}
