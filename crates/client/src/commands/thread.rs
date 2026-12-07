//! Acting on a thread: forking, stopping, answering, deleting, organizing, and the like.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::ThreadAt;
#[cfg(doc)]
use crate::response::thread::ThreadResponse;
use lithium_protocol::{Answer, ClientMessage, ItemId, OrganizeAction, Reply, SendId};

impl Daemons {
    /// Starts a thread on the same agent, in the same folder, that carries on the thread's conversation through the end
    /// of the turn `reply` answered in, leaving the thread as it was. `reply` is one of the agent's replies the thread
    /// shows, its own or one it was forked with; the turn must have ended. Answered with [`ThreadResponse::Opened`], the
    /// new thread then held and followed, or refused.
    pub fn fork_thread(&self, at: ThreadAt, reply: ItemId) -> Result<Ticket, NotSent> {
        let send_id = SendId::new()?;
        self.ask_fork(at.machine, ClientMessage::Fork { thread: at.id, reply, send_id })
    }

    /// `turn` is the item that opened the turn: the user's message or the agent's wake. Changes nothing unless that
    /// turn runs when the interrupt arrives. Open permission requests end unanswered, the turn ends with an
    /// interruption, and waiting messages are held.
    pub fn interrupt_turn(&self, at: ThreadAt, turn: ItemId) -> Result<(), NotSent> {
        self.tell(at.machine, ClientMessage::Interrupt { thread: at.id, turn })
    }

    /// Holds waiting messages, ends pull request watches, stops every unfinished delegated task down the tree, and
    /// interrupts the running turn.
    pub fn stop_thread(&self, at: ThreadAt) -> Result<(), NotSent> {
        self.tell(at.machine, ClientMessage::Stop { thread: at.id })
    }

    /// The task ends as the provider then says; otherwise the daemon says why not.
    pub fn stop_subagent(&self, at: ThreadAt, task: u32) -> Result<Ticket, NotSent> {
        self.command(at.machine, ClientMessage::StopSubagent { thread: at.id, task })
    }

    /// Lets go of the messages the thread holds, which are then answered in order.
    pub fn resume_thread(&self, at: ThreadAt) -> Result<(), NotSent> {
        self.tell(at.machine, ClientMessage::Resume { thread: at.id })
    }

    /// Takes effect only while the permission request `item` is open and the answer fits it.
    pub fn answer_request(&self, at: ThreadAt, item: ItemId, answer: Answer) -> Result<(), NotSent> {
        self.tell(at.machine, ClientMessage::Answer { thread: at.id, item, answer })
    }

    /// `question` counts from 0 and must be the first of `item` without a reply, the item must be open, and the reply
    /// must fit it; otherwise nothing changes.
    pub fn reply_to_question(&self, at: ThreadAt, item: ItemId, question: u32, reply: Reply) -> Result<(), NotSent> {
        self.tell(at.machine, ClientMessage::Reply { thread: at.id, item, question, reply })
    }

    /// With `remove_worktree`, Git removes the worktree the daemon made for the thread, whatever it holds, once nothing
    /// of the thread runs; its branch stays.
    pub fn delete_thread(&self, at: ThreadAt, remove_worktree: bool) -> Result<Ticket, NotSent> {
        self.command_folded(at.machine, ClientMessage::Delete { thread: at.id, remove_worktree })
    }

    /// Whether deleting the thread could remove a worktree the daemon made for it.
    pub fn find_removable_worktree(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.command_read(at.machine, ClientMessage::Worktree { thread: at.id })
    }

    /// Once the thread shows to the user. Takes effect only if `turn` opened the thread's last ended turn.
    pub fn mark_seen(&self, at: ThreadAt, turn: ItemId) -> Result<(), NotSent> {
        self.tell(at.machine, ClientMessage::Seen { thread: at.id, turn })
    }

    /// Only where the thread allows it.
    pub fn mark_unread(&self, at: ThreadAt) -> Result<(), NotSent> {
        self.tell(at.machine, ClientMessage::MarkUnread { thread: at.id })
    }

    /// Answered once the thread's file holds the change, or refused when nothing changes.
    pub fn organize_thread(&self, at: ThreadAt, change: OrganizeAction) -> Result<Ticket, NotSent> {
        self.command_read(at.machine, ClientMessage::Organize { thread: at.id, change })
    }

    /// Replaces any title, the user's own included. Answered with [`ThreadResponse::Retitled`] when done, unless the user
    /// titles the thread or asks again meanwhile.
    pub fn regenerate_title(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.command_read(at.machine, ClientMessage::RegenerateTitle { thread: at.id })
    }

    /// As a thread followed shows again, so that the daemon tells of its Git head if it changed.
    pub fn look_at_thread(&self, at: ThreadAt) -> Result<(), NotSent> {
        self.tell(at.machine, ClientMessage::Look { thread: at.id })
    }
}
