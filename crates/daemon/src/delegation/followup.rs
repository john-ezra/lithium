//! Follow-ups: a message to a child thread whose every task has ended, from the user or from the thread that
//! delegated to it, starts a new task of the delegating thread's, which ends as any task does, once the child has
//! settled again, and wakes the delegating thread with what the child came to. A message to a child whose task has
//! yet to end is part of that task. A message from any other thread is the child's alone.

use super::follow;
use crate::daemon::Daemon;
use crate::thread::{Begun, Thread};
use nullcode_protocol::{Attachment, Selection, SendId, Task, ThreadId};
use std::sync::Arc;

/// Sends `text`, with the files the user attached to it, `attachments`, to `thread`, as [`Thread::send`] says, from the thread `sender`, or else from the user, and returns
/// the task of the thread that delegated to it that the message is part of, if it is new to the thread and part of
/// one: the task that has yet to end, or a new one, recorded as the message is sent. The error is the send's.
pub(crate) fn send(
    daemon: &Daemon,
    thread: &Arc<Thread>,
    text: String,
    send_id: SendId,
    selection: Option<Selection>,
    attachments: Vec<Attachment>,
    sender: Option<ThreadId>,
) -> Result<Option<u32>, String> {
    if !thread.send(text, send_id, selection.clone(), attachments)? {
        return Ok(None);
    }
    let Some(from) = thread.delegated_from() else { return Ok(None) };
    if sender.is_some_and(|sender| sender != from.thread) {
        return Ok(None);
    }
    let Some(parent) = daemon.thread(from.thread) else { return Ok(None) };
    if let Some(open) = parent.open_task_of(thread.id()) {
        return Ok(Some(open));
    }
    let (agent, _) = thread.runs_on();
    let selection = thread.selection().map(|held| selection.unwrap_or(held));
    let begun = parent.start_task(None, |id, after| Task {
        id,
        child: thread.id(),
        title: from.title,
        agent,
        selection,
        request: None,
        after,
        ended: None,
        delivered: None,
    });
    let task = match begun {
        Ok(Begun::New(task) | Begun::Again(task)) => task,
        Err(_) => {
            eprintln!("nullcoded: a follow-up task of thread {} could not be kept", parent.id().0);
            return Ok(None);
        }
    };
    tokio::spawn(follow(daemon.store().clone(), parent, thread.clone(), task.id));
    Ok(Some(task.id))
}
