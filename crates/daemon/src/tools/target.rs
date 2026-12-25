//! The thread a call names: one of this machine's, or one of the machine its `environmentId` names. A tool reads and
//! acts on either through here, so that the same rules hold for both.

use super::Caller;
use super::mcp::{Failure, NOT_ACTIVE};
use crate::delegation::remote::Reached;
use crate::delegation::{self, Author};
use crate::thread::{SentMessage, Thread};
use lithium_protocol::{Delivered, ItemId, Joined, Reply, SendId, Thread as Snapshot, ThreadId};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) enum Target {
    Here(Arc<Thread>),
    /// Reached over the link, and read as that machine's stream told it up to the last request made of it.
    There(Box<Reached>),
}

/// How a message is to join the thread it is sent to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Sending {
    /// It waits for a turn of its own, which starts at once where none runs.
    Queue,
    /// The turn this opened is steered with it, where it still runs.
    Steer(ItemId),
    /// The running turn is interrupted and this answered next.
    Restart,
}

pub(super) struct Sent {
    /// The task of the caller's the message is part of, if any.
    pub(super) task: Option<u32>,
    pub(super) delivery: &'static str,
    /// The run to wait on, named by the item that opened it: for a steered message, the turn it joined.
    pub(super) run: ItemId,
}

impl Target {
    pub(super) async fn of(caller: &Caller, id: ThreadId, machine: Option<&str>) -> Result<Self, Failure> {
        let Some(machine) = machine else { return caller.thread(id).map(Self::Here) };
        // A thread there is numbered by that machine alone, so one a task of the caller's names must still be on the
        // member the task ran on, whatever machine has the name now.
        let tasks = caller.daemon.thread(caller.thread).and_then(|parent| parent.tasks().last_on(machine, id));
        let owner = tasks.and_then(|task| task.member);
        let reached = Reached::open(&caller.daemon.machines, machine, id, owner.as_ref()).await?;
        Ok(Self::There(Box::new(reached)))
    }

    fn id(&self) -> ThreadId {
        match self {
            Self::Here(thread) => thread.id(),
            Self::There(far) => far.thread().id,
        }
    }

    /// In words, as a refusal names it.
    pub(super) fn named(&self) -> String {
        match self {
            Self::Here(thread) => format!("thread {}", thread.id().0),
            Self::There(far) => format!("thread {} on {}", far.thread().id.0, far.machine()),
        }
    }

    /// As the arguments of a call that names it.
    pub(super) fn arguments(&self) -> String {
        match self {
            Self::Here(thread) => format!("threadId {}", thread.id().0),
            Self::There(far) => format!("environmentId {:?}, threadId {}", far.machine(), far.thread().id.0),
        }
    }

    /// With the machine, where it is another's.
    pub(super) fn tell(&self, said: &mut Value) {
        if let Self::There(far) = self {
            said["environmentId"] = json!(far.machine());
        }
    }

    fn gone(&self) -> Failure {
        Failure { code: "thread_not_found", message: format!("Thread {} is no longer available.", self.id().0) }
    }

    /// The whole thread, as [`Thread::read`] gives it.
    pub(super) fn read<R>(&self, read: impl FnOnce(&Snapshot) -> R) -> Result<R, Failure> {
        match self {
            Self::Here(thread) => thread.read(read).ok_or_else(|| self.gone()),
            Self::There(far) => Ok(read(far.thread())),
        }
    }

    /// All of the thread but its conversation, as [`Thread::glance`] gives it.
    pub(super) fn glance<R>(&self, read: impl FnOnce(&Snapshot) -> R) -> Result<R, Failure> {
        match self {
            Self::Here(thread) => thread.glance(read).ok_or_else(|| self.gone()),
            Self::There(far) => Ok(read(far.thread())),
        }
    }

    /// As [`Thread::reply`] says. What is read of the thread afterwards shows what came of it.
    pub(super) async fn reply(&mut self, item: ItemId, first: u32, replies: Vec<Reply>) -> Result<(), Failure> {
        match self {
            Self::Here(thread) => drop(thread.reply(item, first, replies)),
            Self::There(far) => far.reply(item, first, replies).await?,
        }
        Ok(())
    }

    /// Whether it runs a turn a restart could end.
    fn turn_running(&self) -> bool {
        match self {
            Self::Here(thread) => thread.turn_running(),
            Self::There(far) => far.thread().running_turn.is_some(),
        }
    }

    /// Sends the caller's message, which no person wrote, and says how it joined the thread.
    pub(super) async fn send(self, caller: &Caller, text: String, how: Sending) -> Result<Sent, Failure> {
        let (gone, restart) = (self.gone(), how == Sending::Restart);
        if restart && !self.turn_running() {
            let message =
                format!("Nothing was sent: {} runs no turn to restart. Send it without `mode`.", self.named());
            return Err(Failure { code: "orchestration_error", message });
        }
        let steer = match how {
            Sending::Steer(turn) => Some(turn),
            Sending::Queue | Sending::Restart => None,
        };
        let (delivered, task) = match self {
            Self::Here(thread) => {
                let not_kept = |why: String| Failure {
                    code: "internal_error",
                    message: format!("Lithium could not keep the message: {why}"),
                };
                let send_id = SendId::new().map_err(|error| not_kept(error.to_string()))?;
                let sent = SentMessage {
                    text,
                    send_id,
                    agent: None,
                    selection: None,
                    steer,
                    attachments: Vec::new(),
                    unattended: true,
                };
                // A message new to the thread is refused only by one deleted meanwhile, or as the daemon stops.
                let taken =
                    delegation::send(&caller.daemon, &thread, sent, Author::Thread(caller.thread)).map_err(not_kept)?;
                let taken = taken.ok_or(gone)?;
                let taken = if restart { taken.restarting(&thread) } else { taken };
                (Delivered { item: taken.message, joined: taken.joined }, taken.task)
            }
            Self::There(far) => {
                let not_active =
                    || Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() };
                let parent = caller.daemon.thread(caller.thread).ok_or_else(not_active)?;
                far.send(&caller.daemon, &parent, text, steer, restart).await?.ok_or(gone)?
            }
        };
        let delivery = match delivered.joined {
            Joined::Steered => "steered",
            Joined::Started => "started",
            Joined::Queued => "queued",
            Joined::Restarted => "restarted",
        };
        let run = steer.filter(|_| delivered.joined == Joined::Steered).unwrap_or(delivered.item);
        Ok(Sent { task, delivery, run })
    }
}
