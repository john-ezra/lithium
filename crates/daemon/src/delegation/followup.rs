//! Follow-ups: a message to a child thread whose every task has ended, from the user or from the thread that
//! delegated to it, starts a new task of the delegating thread's, which ends as any task does, once the child has
//! settled again, and wakes the delegating thread with what the child came to. A message to a child whose task has
//! yet to end is part of that task. A message from any other thread is the child's alone.

use super::follow;
use crate::daemon::Daemon;
use crate::thread::{Begun, Sent, Thread};
use lithium_protocol::{Selection, Task, ThreadId};
use std::sync::Arc;

/// Why a message to a subagent's child is refused: its provider runs it, as T3 Code's composer is read-only there.
const TAKES_NO_MESSAGES: &str = "This subagent runs on its own and takes no messages.";

/// Sends `sent` to `thread`, as [`Thread::send`] says, from the thread `sender`, or else from the user, and returns
/// `None` where the thread held the message already, as one sent again, and otherwise the task it is part of, as
/// [`task_of`] says. The error is the send's, or says that a subagent's child takes no messages.
pub(crate) fn send(
    daemon: &Daemon,
    thread: &Arc<Thread>,
    sent: Sent,
    sender: Option<ThreadId>,
) -> Result<Option<Option<u32>>, String> {
    if thread.delegated_from().is_some_and(|from| from.native) {
        return Err(TAKES_NO_MESSAGES.to_owned());
    }
    let selection = sent.selection.clone();
    if !thread.send(sent)? {
        return Ok(None);
    }
    Ok(Some(task_of(daemon, thread, selection, sender)))
}

/// The task of the thread that delegated to `thread` that a message new to it, sent on `selection` from the thread
/// `sender`, or else from the user, is part of, if it is part of one: the task that has yet to end, or a new one,
/// recorded as the message is sent.
fn task_of(
    daemon: &Daemon,
    thread: &Arc<Thread>,
    selection: Option<Selection>,
    sender: Option<ThreadId>,
) -> Option<u32> {
    let from = thread.delegated_from()?;
    if sender.is_some_and(|sender| sender != from.thread) {
        return None;
    }
    let parent = daemon.thread(from.thread)?;
    if let Some(open) = parent.open_task_of(thread.id()) {
        return Some(open);
    }
    let (agent, _) = thread.runs_on();
    let selection = thread.selection().map(|held| selection.unwrap_or(held));
    let begun = parent.start_task(None, &[], |id, after| Task {
        id,
        child: thread.id(),
        machine: None,
        title: from.title,
        agent,
        selection,
        request: None,
        after,
        ended: None,
        delivered: None,
        native: None,
        progress: None,
        started: None,
        call: None,
    });
    let task = match begun {
        Ok(Begun::New(task) | Begun::Again(task)) => task,
        Err(_) => {
            eprintln!("lithiumd: a follow-up task of thread {} could not be kept", parent.id().0);
            return None;
        }
    };
    let models = Box::pin(daemon.models(task.agent.clone()));
    tokio::spawn(follow(daemon.store().clone(), parent, thread.clone(), task.id, models));
    Some(task.id)
}
