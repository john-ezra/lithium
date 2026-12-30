//! What is told of a thread to whoever follows it from outside its conversation: a client that shows the thread that
//! delegated to it, and the daemon of another machine whose task it works on.

use crate::{Item, ItemId, ItemKind, ItemState, PrivateRequest, Sourced, TaskStatus, Thread, ThreadId, ThreadState};
use serde::{Deserialize, Serialize};

/// Small however long the conversation, so it is sent whole each time any of it changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadOutline {
    pub title: String,
    pub folder: String,
    pub state: ThreadState,
    /// On a task's stream, whether work can progress unattended, including through its own delegates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_work: Option<bool>,
    /// As [`Thread::wait_reason`] gives it, while the state is [`ThreadState::Waiting`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_turn: Option<ItemId>,
    /// Every request and question still open, oldest first, whole so that it can be answered from here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<Item>,
    /// As [`Thread::private_request`], which holds the prompt and never what is typed into it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_request: Option<Box<PrivateRequest>>,
    /// The threads of this daemon's its unended tasks were delegated to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delegated: Vec<ThreadId>,
    pub mutation: Mutation,
}

/// Each stands in place of the one before, and the thread's changes that show nothing in it are passed over.
impl Sourced for ThreadOutline {
    fn whole(&self) -> bool {
        true
    }
}

/// What may have changed a thread's files: the calls that have ended, since any call may change files without saying
/// which, and the turns ended, since each end makes a checkpoint and a rewind takes turns away. The calls are counted,
/// since the latest begun of those ended stays the same when, of two at once, the one begun first ends last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mutation {
    calls: usize,
    turns: usize,
}

/// What a task came to, read where its thread is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskOutcome {
    pub status: TaskStatus,
    /// For the agent that delegated the task.
    pub text: String,
    /// The model the provider last said the thread ran on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<String>,
}

impl Thread {
    pub fn outline(&self) -> ThreadOutline {
        let state = self.state();
        ThreadOutline {
            title: self.title().into_owned(),
            folder: self.folder.clone(),
            state,
            active_work: None,
            waiting_on: (state == ThreadState::Waiting).then(|| self.wait_reason()).flatten(),
            running_turn: self.running_turn,
            asks: self.asks().cloned().collect(),
            private_request: self.private_request.clone(),
            delegated: self.delegated().collect(),
            mutation: self.mutation(),
        }
    }

    /// Every request and question still open, oldest first.
    pub fn asks(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|item| item.kind.asks_the_user() && item.state == ItemState::Open)
    }

    /// The threads of its own daemon its unended tasks were delegated to.
    pub fn delegated(&self) -> impl Iterator<Item = ThreadId> {
        self.tasks.iter().filter(|task| task.ended.is_none() && task.machine.is_none()).map(|task| task.child)
    }

    /// The turns that have ended, each by the item that opened it, oldest first.
    pub fn ended_turns(&self) -> impl Iterator<Item = ItemId> {
        self.turns.iter().copied().filter(|turn| Some(*turn) != self.running_turn)
    }

    pub fn mutation(&self) -> Mutation {
        let ended =
            |item: &&Item| matches!(item.kind, ItemKind::ToolCall | ItemKind::Setup) && item.state != ItemState::Open;
        Mutation { calls: self.items.iter().filter(ended).count(), turns: self.ended_turns().count() }
    }
}
