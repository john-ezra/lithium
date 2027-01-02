//! The tasks a thread delegates, to child threads or to its provider's subagents, from their start until the agent
//! is told of their end.

use super::log::{Log, Shown};
use super::turn::WakeOf;
use super::{Record, Thread};
use crate::delegation;
use lithium_protocol::{Attachment, ItemId, MemberId, Selection, SendId, Task, TaskStatus, ThreadEvent, ThreadId};

pub(crate) enum TaskStart {
    New(Task),
    /// The call's key named this task already.
    Again(Task),
}

pub(super) fn runs_of(log: &Log, native: &str) -> Vec<Task> {
    log.thread().tasks.iter().filter(|task| task.native.as_deref() == Some(native)).cloned().collect()
}

/// Tells the agent of the tasks that ended since it was last told, unless a turn runs, which tells it as it ends.
fn wake(record: &Record) -> bool {
    let state = &mut *record.peek();
    !state.turn.running() && state.turn.wake(&mut state.log)
}

/// Its agent is told with the next message instead, as a message that waits does.
pub(super) fn wake_unless_settled(record: &Record) -> bool {
    let state = &mut *record.peek();
    !state.turn.running() && state.log.thread().place.settled.is_none() && state.turn.wake(&mut state.log)
}

/// The thread as the tasks it delegates reach it.
pub(crate) struct Tasks<'a>(pub(super) &'a Thread);

impl Tasks<'_> {
    pub(crate) fn get(&self, id: u32) -> Option<Task> {
        self.0.record.peek().log.thread().task(id).cloned()
    }

    pub(crate) fn unended(&self) -> Vec<Task> {
        self.0.record.peek().log.thread().tasks.iter().filter(|task| task.ended.is_none()).cloned().collect()
    }

    /// The last task record remains available after a successful deletion. A machine name alone can be reused.
    pub(crate) fn completed_remote(&self) -> Vec<(MemberId, ThreadId)> {
        let state = self.0.record.peek();
        state
            .log
            .thread()
            .tasks
            .iter()
            .filter_map(|task| {
                let owner = task.member.as_ref()?;
                (task.ended.as_ref()?.status == TaskStatus::Completed).then(|| (owner.clone(), task.child))
            })
            .collect()
    }

    /// The task yet to end that was delegated to that thread of `machine`, or of this machine where it names none.
    pub(crate) fn open_of(&self, machine: Option<&str>, child: ThreadId) -> Option<u32> {
        let state = self.0.record.peek();
        let open = |task: &&Task| task.machine.as_deref() == machine && task.child == child && task.ended.is_none();
        state.log.thread().tasks.iter().find(open).map(|task| task.id)
    }

    /// The task that began with that message to that thread of `machine`, or of this machine where it names none.
    pub(crate) fn begun_by(&self, machine: Option<&str>, child: ThreadId, message: SendId) -> Option<u32> {
        let state = self.0.record.peek();
        let begun = |task: &&Task| {
            task.machine.as_deref() == machine && task.child == child && task.child_message == Some(message)
        };
        state.log.thread().tasks.iter().find(begun).map(|task| task.id)
    }

    /// The task the agent named `request`.
    pub(crate) fn asked_as(&self, request: &str) -> Option<Task> {
        let state = self.0.record.peek();
        state.log.thread().tasks.iter().find(|task| task.request.as_deref() == Some(request)).cloned()
    }

    /// The newest task delegated to that thread of that machine.
    pub(crate) fn last_on(&self, machine: &str, child: ThreadId) -> Option<Task> {
        let state = self.0.record.peek();
        let there = |task: &&Task| task.machine.as_deref() == Some(machine) && task.child == child;
        state.log.thread().tasks.iter().rev().find(there).cloned()
    }

    pub(crate) fn disposed(&self, task: u32) -> bool {
        let state = self.0.record.peek();
        state.log.thread().task(task).is_some_and(|task| task.ended.is_none() && task.delivered.is_some())
    }

    pub(crate) fn runs_of(&self, native: &str) -> Vec<Task> {
        runs_of(&self.0.record.peek().log, native)
    }

    /// A task the agent named `request` already is returned instead. The error says why the file could not take it.
    pub(crate) fn start(
        &self,
        request: Option<&str>,
        task: impl FnOnce(u32, Option<ItemId>) -> Task,
    ) -> Result<TaskStart, String> {
        let mut state = self.0.record.lock();
        let held = state.log.thread().tasks.iter().find(|held| request.is_some() && held.request.as_deref() == request);
        if let Some(held) = held {
            return Ok(TaskStart::Again(held.clone()));
        }
        let id =
            u32::try_from(state.log.thread().tasks.len() + 1).map_err(|_| "the thread has delegated too many tasks")?;
        let task = Task {
            started: Some(crate::projects::now()),
            ..task(id, state.log.thread().items.last().map(|item| item.id))
        };
        state.log.publish_whole(ThreadEvent::TaskStarted { task: Box::new(task.clone()) })?;
        Ok(TaskStart::New(task))
    }

    pub(crate) fn end(&self, task: u32, status: TaskStatus, result: Attachment) {
        if self.ended(vec![(task, status, result)], false, false) && wake(&self.0.record) {
            self.0.wake_answering();
        }
    }

    /// For a task whose child the daemon had yet to make as it stopped.
    pub(crate) fn end_unmade(&self, task: u32, result: Attachment) {
        if self.ended(vec![(task, TaskStatus::Failed, result)], false, true) && wake(&self.0.record) {
            self.0.wake_answering();
        }
    }

    pub(crate) fn end_unread(&self, task: u32, status: TaskStatus, result: Attachment) {
        if self.ended(vec![(task, status, result)], true, false) && wake(&self.0.record) {
            self.0.wake_answering();
        }
    }

    pub(crate) fn cut(&self, ended: Vec<(u32, TaskStatus, Attachment)>, unread: bool) {
        if self.ended(ended, unread, false) && wake_unless_settled(&self.0.record) {
            self.0.wake_answering();
        }
    }

    /// A subagent the provider ran is delivered as it ends, since the agent heard of its end from its provider, unless
    /// the provider left its end `unread`. Whether the agent is to be told of any.
    fn ended(&self, ended: Vec<(u32, TaskStatus, Attachment)>, unread: bool, unmade: bool) -> bool {
        let state = &mut *self.0.record.peek();
        let mut told = false;
        for (task, status, result) in ended {
            let Some(native) = state.log.thread().task(task).filter(|task| task.ended.is_none()).map(Task::is_native)
            else {
                continue;
            };
            let at = Some(crate::projects::now());
            state.log.publish(ThreadEvent::TaskEnded { task, status, result, at, unmade });
            state.active_delegates.remove(&task);
            state.turn.lapse_questions(&mut state.log, task);
            match native && !unread {
                true => drop(state.log.publish(ThreadEvent::TaskDelivered { task })),
                false => told = true,
            }
        }
        told
    }

    /// Tells the agent of `question`, which the child of `task` asks, in a message that waits for a turn of its own
    /// and is offered to the turn that runs. Returns that message, for [`Self::asks_no_more`]. A task that has ended,
    /// that the agent is not to be told of, or that its provider runs tells nothing.
    pub(crate) fn asks(&self, task: u32, question: ItemId) -> Option<ItemId> {
        let wake = {
            let state = &mut *self.0.record.peek();
            let wakes = |task: &&Task| task.ended.is_none() && task.delivered.is_none() && !task.is_native();
            let task = state.log.thread().task(task).filter(wakes)?;
            let (text, task) = (delegation::question_text(task, question), task.id);
            let wake = state.turn.queue_wake(&mut state.log, text, WakeOf::Question(task))?;
            state.turn.offer(&state.log, wake);
            wake
        };
        self.0.wake_answering();
        Some(wake)
    }

    /// The question `wake` tells of has closed while its task goes on, so the agent is to spend no turn on it. A
    /// task that ends takes its own with it.
    pub(crate) fn asks_no_more(&self, wake: ItemId) {
        let state = &mut *self.0.record.peek();
        state.turn.lapse(&mut state.log, wake);
    }

    pub(crate) fn select(&self, task: u32, selection: Selection) {
        let mut state = self.0.record.peek();
        if state.log.thread().task(task).is_some_and(|task| task.ended.is_none()) {
            state.log.publish(ThreadEvent::TaskSelected { task, selection });
        }
    }

    pub(crate) fn progress(&self, task: u32, progress: String, active: bool) {
        let mut state = self.0.record.peek();
        let Some(held) = state.log.thread().task(task).filter(|held| held.ended.is_none()) else { return };
        let changed = held.progress.as_ref() != Some(&progress);
        let activity_changed =
            if active { state.active_delegates.insert(task) } else { state.active_delegates.remove(&task) };
        if changed || activity_changed {
            state.log.show(Shown::TaskProgressed { task, progress });
        }
    }

    pub(crate) fn deliver(&self, task: u32) {
        let mut state = self.0.record.peek();
        if state.log.thread().task(task).is_some_and(|task| task.ended.is_some() && task.delivered.is_none()) {
            state.log.publish(ThreadEvent::TaskDelivered { task });
        }
    }

    pub(crate) fn dispose(&self, task: u32) {
        let state = &mut *self.0.record.peek();
        if state.log.thread().task(task).is_some_and(|task| task.delivered.is_none()) {
            state.log.publish(ThreadEvent::TaskDelivered { task });
            state.turn.lapse_questions(&mut state.log, task);
        }
    }
}
