//! A message to a child whose every task has ended, from the user or from its parent, starts a new task of the
//! parent's. A message from any other agent, of this machine or another, is the child's alone.
//!
//! A child here is a thread one of this machine's threads delegated to. A thread another machine delegated to is an
//! ordinary thread of this one, with no parent this daemon knows of, so a message the user types in it is that
//! thread's alone, by design: only the parent's machine keeps the parent's tasks, and it starts one for the parent's
//! own message alone, in [`super::remote::Reached::send`].

use super::follow;
use crate::daemon::Daemon;
use crate::thread::{Sent, SentMessage, TaskStart, Thread};
use lithium_protocol::{Action, At, ItemId, Joined, Selection, SendId, Task, ThreadId, WORKFLOW_AGENT};
use std::sync::Arc;

/// Who wrote a message a thread is sent.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Author {
    User,
    /// The agent of a thread of this machine.
    Thread(ThreadId),
    /// An agent of another machine, which no thread here has for its parent.
    AgentElsewhere,
}

/// A message the thread took.
pub(crate) struct Taken {
    /// The task it is part of, if any.
    pub(crate) task: Option<u32>,
    /// Where it took effect, and where the task it began did.
    pub(crate) at: At,
    pub(crate) message: ItemId,
    pub(crate) joined: Joined,
}

impl Taken {
    /// Ends the turn `thread` runs so that the message, where it waits for that turn's end, is answered next.
    #[must_use]
    pub(crate) fn restarting(mut self, thread: &Thread) -> Self {
        if self.joined == Joined::Queued && thread.restart_with(self.message) {
            self.joined = Joined::Restarted;
            self.at = self.at.and(thread.at());
        }
        self
    }
}

/// `None` where the thread held the message already, as one sent again.
pub(crate) fn send(
    daemon: &Daemon,
    thread: &Arc<Thread>,
    sent: SentMessage,
    author: Author,
) -> Result<Option<Taken>, String> {
    // One the thread holds already was taken, whatever it allows now, and is answered as before.
    let judged = thread.read(|held| match held.holds(sent.send_id) {
        true => (None, None),
        false => (held.refuses(Action::Send), sent.agent.clone().filter(|agent| *agent != held.agent)),
    });
    let (refused, another) = judged.unwrap_or_default();
    if let Some(refused) = refused {
        return Err(refused.to_owned());
    }
    if let Some(agent) = &another {
        daemon.agents().require(agent)?;
    }
    // A run is a turn of its workflow's thread, which another agent's conversation has no part in.
    if let Some(agent) = &another
        && (agent == WORKFLOW_AGENT || thread.runs_on().0 == WORKFLOW_AGENT)
    {
        return Err("A thread that runs a workflow runs only workflows. Start a new thread instead.".to_owned());
    }
    let (selection, send_id) = (sent.selection.clone(), sent.send_id);
    let Some(Sent { at, message, joined }) = thread.send(sent)? else {
        return Ok(None);
    };
    let (task, at) = match task_of(daemon, thread, send_id, another, selection, author) {
        Some((task, begun)) => (Some(task), at.and(begun)),
        None => (None, at),
    };
    Ok(Some(Taken { task, at, message, joined }))
}

/// The task the message `thread` took as `send_id` is part of, with where the parent took a task it began. `another`
/// is the agent the thread goes on with, where the message names one it is not on.
fn task_of(
    daemon: &Daemon,
    thread: &Arc<Thread>,
    send_id: SendId,
    another: Option<String>,
    selection: Option<Selection>,
    author: Author,
) -> Option<(u32, At)> {
    let from = thread.delegated_from()?;
    let begins = match author {
        Author::User => true,
        Author::Thread(sender) => sender == from.thread,
        Author::AgentElsewhere => false,
    };
    if !begins {
        return None;
    }
    let parent = daemon.thread(from.thread)?;
    if let Some(open) = parent.tasks().open_of(None, thread.id()) {
        return Some((open, At::default()));
    }
    let (agent, selection) = match another {
        Some(agent) => (agent, selection),
        None => (thread.runs_on().0, thread.selection().map(|held| selection.unwrap_or(held))),
    };
    // Titled as the thread is by now: as it was delegated, unless renamed since.
    let title = thread.title();
    let begun = parent.tasks().start(None, |id, after| Task {
        id,
        child: thread.id(),
        child_message: Some(send_id),
        machine: None,
        member: None,
        title,
        agent,
        selection,
        request: None,
        after,
        ended: None,
        delivered: None,
        native: None,
        progress: None,
        started: None,
    });
    let task = match begun {
        Ok(TaskStart::New(task) | TaskStart::Again(task)) => task,
        Err(_) => {
            eprintln!("lithiumd: a follow-up task of thread {} could not be kept", parent.id().0);
            return None;
        }
    };
    let models = Box::pin(daemon.agents().models(task.agent.clone()));
    let at = parent.at();
    tokio::spawn(follow(daemon.store().clone(), parent, thread.clone(), task.id, models));
    Some((task.id, at))
}
