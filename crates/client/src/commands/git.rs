//! A folder's Git: its status, acting on it, and what a thread changed.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::ThreadAt;
use lithium_protocol::{ClientMessage, GitAct, ItemId};

impl Daemons {
    /// Where the thread's folder stands. A second answer follows if a fetch of the upstream, started or found under way
    /// by the asking, ends within seconds and changes where the folder stands.
    pub fn git_status(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.command_read(at.machine, ClientMessage::GitStatus { thread: at.id })
    }

    /// Each step is answered as it begins, and then how the act ended. It runs on if the link drops.
    pub fn act_on_git(&self, at: ThreadAt, act: GitAct) -> Result<Ticket, NotSent> {
        self.command_read(at.machine, ClientMessage::GitAct { thread: at.id, act })
    }

    /// Against the commit the folder was at when the thread started, or its current one for a thread with no record of
    /// that; with `turn`, what that turn changed between its checkpoints. A newer one ends any earlier one still
    /// unanswered on the link, which then gets no answer. An unknown thread is answered that it has no changes.
    pub fn diff_thread(&self, at: ThreadAt, turn: Option<ItemId>) -> Result<Ticket, NotSent> {
        self.command_read(at.machine, ClientMessage::Diff { thread: at.id, turn })
    }
}
