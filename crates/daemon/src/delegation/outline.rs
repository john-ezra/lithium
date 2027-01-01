//! What a thread says to whoever follows it without its conversation: its outline, whole again each time it changes.

use super::outcome;
use crate::connection::Source;
use crate::daemon::no_such_thread;
use crate::machines::Machines;
use crate::thread::{Changes, Thread};
use lithium_protocol::{Ended, Failure, SendId, Streamed, TaskOutcome, Thread as Snapshot, ThreadEvent, ThreadOutline};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

/// The thread as it stands, each of its changes folded in as it is come to, so that nothing it was for a moment is
/// passed over.
struct Outlined {
    thread: Arc<Thread>,
    /// Names the machines its tasks are on as the group does, for a follower on another machine.
    linked: Option<Arc<Machines>>,
    held: Snapshot,
    changes: Changes,
    /// Whether anything folded in since an outline was last read may show in one.
    moved: bool,
    said: Option<ThreadOutline>,
}

impl Outlined {
    fn of(thread: Arc<Thread>, linked: Option<Arc<Machines>>) -> Result<Self, Failure> {
        let (held, changes) = thread.subscribe().ok_or_else(|| Failure::not_found(no_such_thread(thread.id())))?;
        let mut outlined = Self { thread, linked, held, changes, moved: true, said: None };
        outlined.name_machines();
        Ok(outlined)
    }

    fn name_machines(&mut self) {
        if let Some(machines) = &self.linked {
            for task in &mut self.held.tasks {
                machines.linked_task(task);
            }
        }
    }

    /// The outline and the number of the change it stands at, where it says anything it did not when last said.
    fn say(&mut self, task: bool) -> Option<(u64, ThreadOutline)> {
        if !std::mem::take(&mut self.moved) {
            return None;
        }
        let mut outline = self.held.outline();
        if task {
            outline.active_work = Some(self.thread.active_work());
        }
        if self.said.as_ref() == Some(&outline) {
            return None;
        }
        self.said = Some(outline.clone());
        Some((self.changes.count(), outline))
    }

    /// Folds in the thread's next change, or the thread whole where its changes came faster than they were read.
    /// `None` once it is deleted.
    async fn change(&mut self) -> Option<()> {
        match self.changes.recv().await {
            Ok(mut event) => {
                if let Some(machines) = &self.linked
                    && let ThreadEvent::TaskStarted { task } = &mut event
                {
                    machines.linked_task(task);
                }
                // Most of what a running thread says, and never of a request, which is asked whole.
                self.moved |= !matches!(event, ThreadEvent::TextAppended { .. });
                self.held.apply(&event);
            }
            Err(RecvError::Lagged(_)) => {
                (self.held, self.changes) = self.thread.subscribe()?;
                self.name_machines();
                self.moved = true;
            }
            Err(RecvError::Closed) => return None,
        }
        Some(())
    }
}

/// As [`lithium_protocol::request::Outline`] says.
pub(crate) struct OutlineFeed(Outlined);

impl OutlineFeed {
    pub(crate) fn of(thread: Arc<Thread>, linked: Option<Arc<Machines>>) -> Result<Self, Failure> {
        Outlined::of(thread, linked).map(Self)
    }
}

impl Source<(u64, ThreadOutline), ()> for OutlineFeed {
    async fn next(&mut self) -> Streamed<(u64, ThreadOutline), ()> {
        loop {
            if let Some(said) = self.0.say(false) {
                return Streamed::Item(said);
            }
            if self.0.change().await.is_none() {
                return Streamed::End(Ended::Deleted);
            }
        }
    }
}

/// As [`lithium_protocol::request::FollowTask`] says.
pub(crate) struct TaskFeed {
    child: Outlined,
    message: Option<SendId>,
}

impl TaskFeed {
    pub(crate) fn of(
        child: Arc<Thread>,
        message: Option<SendId>,
        linked: Option<Arc<Machines>>,
    ) -> Result<Self, Failure> {
        Ok(Self { child: Outlined::of(child, linked)?, message })
    }
}

impl Source<(u64, ThreadOutline), TaskOutcome> for TaskFeed {
    async fn next(&mut self) -> Streamed<(u64, ThreadOutline), TaskOutcome> {
        loop {
            if self.child.held.settled() {
                return Streamed::End(Ended::Completed(outcome(
                    &self.child.held,
                    self.message,
                    self.child.thread.ended_run(),
                )));
            }
            if let Some(said) = self.child.say(true) {
                return Streamed::Item(said);
            }
            if self.child.change().await.is_none() {
                return Streamed::End(Ended::Deleted);
            }
        }
    }
}
