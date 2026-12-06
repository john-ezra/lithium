//! Git in a thread's folder, and what the thread changed in it.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::ThreadAt;
use lithium_protocol::{ClientMessage, GitAct, ItemId};

impl Daemons {
    /// Where the thread's folder stands. A second answer follows if a fetch of the upstream, started or found under way
    /// by the asking, ends within seconds and changes where the folder stands.
    pub fn git_status(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.request(at.machine, ClientMessage::GitStatus { thread: at.id }).ok_or(NotSent::Down)
    }

    /// Each step is answered as it begins, and then how the act ended. It runs on if the link drops.
    pub fn git_act(&self, at: ThreadAt, act: GitAct) -> Result<Ticket, NotSent> {
        self.request(at.machine, ClientMessage::GitAct { thread: at.id, act }).ok_or(NotSent::Down)
    }

    /// What the thread changed since it started, or with `turn` what that turn changed. A newer reading of a thread's
    /// changes on the same link ends any earlier one still unanswered, which then gets no answer.
    pub fn diff(&self, at: ThreadAt, turn: Option<ItemId>) -> Result<Ticket, NotSent> {
        self.request(at.machine, ClientMessage::Diff { thread: at.id, turn }).ok_or(NotSent::Down)
    }
}
