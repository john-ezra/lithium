//! The thread a call names: one of this machine's, or one of the machine its `environmentId` names. A tool reads and
//! acts on either through here, so that the same rules hold for both.

use super::Caller;
use super::mcp::{Failure, NOT_ACTIVE};
use crate::delegation::remote::Reached;
use crate::delegation::{self, Author};
use crate::thread::{SentMessage, Thread};
use lithium_protocol::{Delivered, ItemId, Joined, Reply, SendId, Thread as Snapshot, ThreadEvent, ThreadId};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;

/// What each tool that takes one says of its `environmentId`.
pub(super) const ENVIRONMENT: &str = "A machine `environment_links` lists, whose thread `threadId` names, as \
                                     `remoteChild` names a task delegated there.";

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
        gone(self.id())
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

    /// What `read` makes of the thread once `done` says so of it, or else as `deadline` passes: it is read initially,
    /// on each change for which `relevant` returns true (or after any lag), and at `deadline`.
    pub(super) async fn until<R>(
        &mut self,
        deadline: Instant,
        relevant: impl Fn(&ThreadEvent) -> bool,
        read: impl Fn(&Snapshot) -> R,
        done: impl Fn(&R) -> bool,
    ) -> Result<R, Failure> {
        let id = self.id();
        let sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(sleep);
        match self {
            Self::Here(thread) => {
                // Followed from before it is first read, so that no change between the two is missed.
                let mut events = thread.events().ok_or_else(|| gone(id))?;
                let mut now = thread.read(&read).ok_or_else(|| gone(id))?;
                loop {
                    if done(&now) {
                        return Ok(now);
                    }
                    tokio::select! {
                        received = events.recv() => match received {
                            Ok(event) if !relevant(&event) => continue,
                            Ok(_) | Err(RecvError::Lagged(_)) => {
                                now = thread.read(&read).ok_or_else(|| gone(id))?;
                            }
                            Err(RecvError::Closed) => return Err(gone(id)),
                        },
                        () = &mut sleep => return thread.read(&read).ok_or_else(|| gone(id)),
                    }
                }
            }
            Self::There(far) => {
                let mut now = read(far.thread());
                loop {
                    if done(&now) {
                        return Ok(now);
                    }
                    tokio::select! {
                        changed = far.changed(&relevant) => {
                            if changed? {
                                now = read(far.thread());
                            }
                        }
                        () = &mut sleep => return Ok(now),
                    }
                }
            }
        }
    }

    /// From when a message is to be handed to its agent until the turn that answers it ends: a turn an interrupt or a
    /// restart could end.
    pub(super) fn turn_running(&self) -> bool {
        match self {
            Self::Here(thread) => thread.turn_running(),
            // Its machine alone knows when it hands a message over, which is at once where no turn runs.
            Self::There(far) => far.thread().interrupting().is_some(),
        }
    }

    /// As [`Thread::edit_waiting`] says.
    pub(super) async fn edit_waiting(&mut self, message: ItemId, text: String) -> Result<(), Failure> {
        match self {
            Self::Here(thread) => thread.edit_waiting(message, text).map(drop).map_err(|why| unchanged(message, &why)),
            Self::There(far) => Ok(far.edit_waiting(message, text).await?),
        }
    }

    /// As [`Thread::remove_waiting`] says.
    pub(super) async fn remove_waiting(&mut self, message: ItemId) -> Result<(), Failure> {
        match self {
            Self::Here(thread) => thread.remove_waiting(message).map(drop).map_err(|why| unchanged(message, &why)),
            Self::There(far) => Ok(far.remove_waiting(message).await?),
        }
    }

    /// As [`Thread::move_waiting`] says.
    pub(super) async fn move_waiting(&mut self, message: ItemId, before: Option<ItemId>) -> Result<(), Failure> {
        match self {
            Self::Here(thread) => {
                thread.move_waiting(message, before).map(drop).map_err(|why| unchanged(message, &why))
            }
            Self::There(far) => Ok(far.move_waiting(message, before).await?),
        }
    }

    /// As [`Thread::send_now`] says.
    pub(super) async fn send_now(&mut self, message: ItemId, turn: ItemId) -> Result<(), Failure> {
        match self {
            Self::Here(thread) => drop(thread.send_now(message, turn)),
            Self::There(far) => far.send_now(message, turn).await?,
        }
        Ok(())
    }

    /// As [`Thread::interrupt`] says: the messages that wait are not held, as a person's interrupt holds them.
    pub(super) async fn interrupt(&mut self, turn: ItemId) -> Result<(), Failure> {
        match self {
            Self::Here(thread) => drop(thread.interrupt(turn)),
            Self::There(far) => far.interrupt(turn).await?,
        }
        Ok(())
    }

    /// As [`delegation::stop`] says, which is the user's stop.
    pub(super) async fn stop(&mut self, caller: &Caller) -> Result<(), Failure> {
        match self {
            Self::Here(thread) => drop(delegation::stop(&caller.daemon, thread)),
            Self::There(far) => far.stop().await?,
        }
        Ok(())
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
                    scheduled_task: None,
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

fn gone(id: ThreadId) -> Failure {
    Failure { code: "thread_not_found", message: format!("Thread {} is no longer available.", id.0) }
}

/// The agent may have been handed the message since the queue was read, and then the change does nothing.
fn unchanged(message: ItemId, why: &str) -> Failure {
    Failure { code: "orchestration_error", message: format!("Queued run {} was not changed: {why}.", message.0) }
}
