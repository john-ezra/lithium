//! Acting on a thread: forking, stopping, answering, deleting, organizing, and the like.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::ThreadAt;
use crate::response::thread::{RetitleOutcome, ThreadResponse};
use crate::response::{self, Response};
use lithium_protocol::{Answer, Failure, ItemId, OrganizeAction, Reply, Retitled, SendId, request};

impl Daemons {
    /// Starts a thread on the same agent, in the same folder, that carries on the thread's conversation through the end
    /// of the turn `reply` answered in, leaving the thread as it was. `reply` is one of the agent's replies the thread
    /// shows, its own or one it was forked with; the turn must have ended. Answered with [`ThreadResponse::Opened`], the
    /// new thread then held and followed, or refused.
    pub fn fork_thread(&self, at: ThreadAt, reply: ItemId) -> Result<Ticket, NotSent> {
        let send_id = SendId::new()?;
        self.ask_fork(at.machine, request::Fork { thread: at.id, reply, send_id })
    }

    /// `turn` is the item that opened the turn: the user's message or the agent's wake. Changes nothing unless that
    /// turn runs when the interrupt arrives. Open permission requests end unanswered, the turn ends with an
    /// interruption, and waiting messages are held.
    pub fn interrupt_turn(&self, at: ThreadAt, turn: ItemId) -> Result<(), NotSent> {
        self.tell(at.machine, request::Interrupt { thread: at.id, turn })
    }

    /// Holds waiting messages, ends pull request watches, stops every unfinished delegated task down the tree, and
    /// interrupts the running turn.
    pub fn stop_thread(&self, at: ThreadAt) -> Result<(), NotSent> {
        self.tell(at.machine, request::Stop { thread: at.id })
    }

    /// The task ends as the provider then says; otherwise the daemon says why not, as
    /// [`crate::daemons::Daemons::not_stopped`] then reads it.
    pub fn stop_subagent(&self, at: ThreadAt, task: u32) -> Result<Ticket, NotSent> {
        let stopped = move |daemons: &mut Daemons, _, stopped: Result<(), Failure>| {
            if let Err(not_stopped) = stopped {
                daemons.refused_stop(at, task, not_stopped.message);
            }
        };
        self.call_quietly(at.machine, request::StopSubagent { thread: at.id, task }, stopped)
    }

    /// Lets go of the messages the thread holds, which are then answered in order.
    pub fn resume_thread(&self, at: ThreadAt) -> Result<(), NotSent> {
        self.tell(at.machine, request::Resume { thread: at.id })
    }

    /// Takes up the thread's failed run again, where the thread allows it. A refusal is told as
    /// [`crate::daemons::Notice::NotResumed`].
    pub fn resume_run(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        let resumed = move |daemons: &mut Daemons, _, resumed: Result<(), Failure>| {
            if let Err(refused) = resumed {
                daemons.refused_resume(at, refused.message);
            }
        };
        self.call_quietly(at.machine, request::ResumeRun { thread: at.id }, resumed)
    }

    /// Takes effect only while the permission request `item` is open and the answer fits it.
    pub fn answer_request(&self, at: ThreadAt, item: ItemId, answer: Answer) -> Result<(), NotSent> {
        self.tell(at.machine, request::Answer { thread: at.id, item, answer })
    }

    /// Delivers only to the daemon's waiting operation. Nothing is queued for reconnection.
    pub fn reply_privately(
        &self,
        at: ThreadAt,
        request: SendId,
        value: Option<lithium_protocol::SecretValue>,
    ) -> Result<(), NotSent> {
        self.tell(at.machine, request::PrivateReply { thread: at.id, request, value })
    }

    /// Replies in order from `first`, which counts from 0 and must be the first of `item`'s questions without a reply.
    /// The item must be open and each reply must fit its question; otherwise none is taken.
    pub fn reply_to_questions(
        &self,
        at: ThreadAt,
        item: ItemId,
        first: u32,
        replies: Vec<Reply>,
    ) -> Result<(), NotSent> {
        self.tell(at.machine, request::Reply { thread: at.id, item, first, replies })
    }

    /// With `remove_worktree`, Git removes the worktree the daemon made for the thread, whatever it holds, once nothing
    /// of the thread runs; its branch stays. Answered once the list no longer shows it.
    pub fn delete_thread(&self, at: ThreadAt, remove_worktree: bool) -> Result<Ticket, NotSent> {
        self.call(at.machine, request::Delete { thread: at.id, remove_worktree }, |_, _, deleted| {
            Some(response::read(deleted, |deleted| Response::Thread(ThreadResponse::Deleted(deleted.not_removed))))
        })
    }

    /// Whether deleting the thread could remove a worktree the daemon made for it.
    pub fn find_removable_worktree(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.call(at.machine, request::Worktree { thread: at.id }, |_, _, removable| {
            Some(response::read(removable, |removable| Response::Thread(ThreadResponse::Worktree(removable))))
        })
    }

    /// Once the thread shows to the user. Takes effect only if `turn` opened the thread's last ended turn.
    pub fn mark_seen(&self, at: ThreadAt, turn: ItemId) -> Result<(), NotSent> {
        self.tell(at.machine, request::Seen { thread: at.id, turn })
    }

    /// Only where the thread allows it.
    pub fn mark_unread(&self, at: ThreadAt) -> Result<(), NotSent> {
        self.tell(at.machine, request::MarkUnread { thread: at.id })
    }

    /// Answered once the thread shows the change, or refused when nothing changes.
    pub fn organize_thread(&self, at: ThreadAt, change: OrganizeAction) -> Result<Ticket, NotSent> {
        self.call(at.machine, request::Organize { thread: at.id, change }, |_, _, organized| {
            Some(response::read(organized, |worktree| Response::Thread(ThreadResponse::Organized(worktree))))
        })
    }

    /// Replaces any title, the user's own included. Answered with [`ThreadResponse::Retitled`] once the thread shows
    /// it, unless the user titles the thread or asks again meanwhile, when nothing is told.
    pub fn regenerate_title(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.call(at.machine, request::RegenerateTitle { thread: at.id }, |_, _, retitled| {
            let outcome = match retitled {
                Ok(Retitled::Renamed) => RetitleOutcome::Renamed,
                Ok(Retitled::Kept) => RetitleOutcome::Kept,
                Ok(Retitled::Overtaken) => return None,
                Err(failure) => RetitleOutcome::Failed { reason: failure.message },
            };
            Some(Response::Thread(ThreadResponse::Retitled(outcome)))
        })
    }

    /// As a thread followed shows again, so that the daemon tells of its Git head if it changed.
    pub fn look_at_thread(&self, at: ThreadAt) -> Result<(), NotSent> {
        self.tell(at.machine, request::Look { thread: at.id })
    }
}
