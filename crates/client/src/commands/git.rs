//! A folder's Git: its status, acting on it, and what a thread changed.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::ThreadAt;
use crate::response::Response;
use crate::response::git::GitResponse;
use lithium_protocol::{FailureKind, GitAct, ItemId, request};

impl Daemons {
    /// Where the thread's folder stands. A second answer follows if a fetch of the upstream, started or found under way
    /// by the asking, ends within seconds and changes where the folder stands.
    pub fn git_status(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.ask_answers(at.machine, request::GitStatus { thread: at.id })
    }

    /// Each step is answered as it begins, and then how the act ended. It runs on if the link drops.
    pub fn act_on_git(&self, at: ThreadAt, act: GitAct) -> Result<Ticket, NotSent> {
        self.ask_answers(at.machine, request::GitAct { thread: at.id, act })
    }

    /// Against the commit the folder was at when the thread started, or its current one for a thread with no record of
    /// that; with `turn`, what that turn changed between its checkpoints. A newer one overtakes any earlier one still
    /// unanswered on the link, of which nothing is then told. An unknown thread is answered that it has no changes.
    pub fn diff_thread(&self, at: ThreadAt, turn: Option<ItemId>) -> Result<Ticket, NotSent> {
        self.call(at.machine, request::Diff { thread: at.id, turn }, |_, _, diff| match diff {
            Err(failure) if failure.kind == FailureKind::Overtaken => None,
            diff => Some(Response::Git(GitResponse::Diff(diff.map_err(|failure| failure.message)))),
        })
    }
}
