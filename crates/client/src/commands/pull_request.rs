//! A pull request a thread links: reading it, reading what it changes, and acting on it, each done by the daemon
//! through the user's own `gh` in the thread's folder.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::ThreadAt;
use crate::response::Response;
use crate::response::pull_request::PullRequestResponse;
use lithium_protocol::{PullRequestAct, request};

/// A pull request as a thread reaches it: by its host, repository, and number, since two repositories may each have
/// one of the same number.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PullRequestAt {
    pub thread: ThreadAt,
    pub host: String,
    pub repository: String,
    pub number: u64,
}

impl Daemons {
    /// Answered once, with the pull request or why GitHub did not give it.
    pub fn read_pull_request(&self, at: PullRequestAt) -> Result<Ticket, NotSent> {
        let PullRequestAt { thread, host, repository, number } = at;
        self.call(thread.machine, request::PullRequest { thread: thread.id, host, repository, number }, |_, _, read| {
            let read = read.map(Box::new).map_err(|failure| failure.message);
            Some(Response::PullRequest(PullRequestResponse::Detail(read)))
        })
    }

    /// GitHub's own patch, which needs no branch checked out, answered once. One too large for GitHub to give whole
    /// comes as its files, a page of them to an answer: with no `page` the first, and with the page an answer names as
    /// holding more, those that follow it.
    pub fn read_pull_request_diff(&self, at: PullRequestAt, page: Option<u32>) -> Result<Ticket, NotSent> {
        let PullRequestAt { thread, host, repository, number } = at;
        let asked = request::PullRequestDiff { thread: thread.id, host, repository, number, page };
        self.call(thread.machine, asked, |_, _, read| {
            Some(Response::PullRequest(PullRequestResponse::Diff(read.map_err(|failure| failure.message))))
        })
    }

    /// Done by the steps the agent's tool for it takes, and answered once with what came of it. It runs on if the
    /// link drops.
    pub fn act_on_pull_request(&self, at: PullRequestAt, act: PullRequestAct) -> Result<Ticket, NotSent> {
        let PullRequestAt { thread, host, repository, number } = at;
        let asked = request::PullRequestAct { thread: thread.id, host, repository, number, act };
        self.call(thread.machine, asked, |_, _, acted| {
            Some(Response::PullRequest(PullRequestResponse::Acted(acted.map_err(|failure| failure.message))))
        })
    }
}
