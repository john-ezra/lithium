//! A thread's turns as T3 Code's thread tools tell them, as runs: each opened by an item, the user's message or the
//! agent's reason for starting one by itself, and named by it, in the order they began, followed by the messages that
//! wait, each a run queued. What the daemon's tools and `nullcode thread` say of a thread is read from here, so that
//! both say the same.
//!
//! A message the user sends into a running turn joins that turn as a message of its own, and a thread keeps no mark of
//! which turn a message opened, so such a message is told as opening a run of its own, which ends where the turn does.

use crate::{Item, ItemId, ItemKind, ItemState, Thread};

/// Where a run stands, in T3 Code's words for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunStatus {
    /// Its message waits for the turns before it.
    Queued,
    Running,
    /// It runs, and waits for the user to answer a permission request or reply to questions.
    Waiting,
    Completed,
    Failed,
    Interrupted,
}

impl RunStatus {
    pub fn name(self) -> &'static str {
        match self {
            RunStatus::Queued => "queued",
            RunStatus::Running => "running",
            RunStatus::Waiting => "waiting",
            RunStatus::Completed => "completed",
            RunStatus::Failed => "failed",
            RunStatus::Interrupted => "interrupted",
        }
    }

    /// Whether the run has ended, so that nothing more comes of it.
    pub fn ended(self) -> bool {
        matches!(self, RunStatus::Completed | RunStatus::Failed | RunStatus::Interrupted)
    }
}

/// One of a thread's runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    /// The item that opened it, or the waiting message it is to answer.
    pub id: ItemId,
    /// Its place among the thread's runs, counting from 1.
    pub ordinal: u32,
    pub status: RunStatus,
    /// Where its items are among the thread's, from the one that opened it to the next run's: none for one queued.
    pub items: std::ops::Range<usize>,
}

impl Thread {
    /// The thread's runs, in the order they began, then those queued, in the order they wait.
    pub fn runs(&self) -> Vec<Run> {
        let opens = |item: &Item| matches!(item.kind, ItemKind::UserMessage | ItemKind::Wake);
        let starts: Vec<usize> =
            self.items.iter().enumerate().filter(|(_, item)| opens(item)).map(|(at, _)| at).collect();
        let mut runs: Vec<Run> = starts
            .iter()
            .enumerate()
            .map(|(index, &start)| {
                let end = starts.get(index + 1).copied().unwrap_or(self.items.len());
                let id = self.items[start].id;
                Run { id, ordinal: 0, status: self.run_status(id, &self.items[start..end]), items: start..end }
            })
            .collect();
        let queued = self.waiting.iter().map(|message| Run {
            id: message.id,
            ordinal: 0,
            status: RunStatus::Queued,
            items: self.items.len()..self.items.len(),
        });
        runs.extend(queued);
        for (ordinal, run) in (1..).zip(runs.iter_mut()) {
            run.ordinal = ordinal;
        }
        runs
    }

    /// Where the run opened by `id`, whose items are `items`, stands.
    fn run_status(&self, id: ItemId, items: &[Item]) -> RunStatus {
        if self.running_turn == Some(id) {
            let asks = |item: &Item| item.kind.asks_the_user() && item.state == ItemState::Open;
            return if items.iter().any(asks) { RunStatus::Waiting } else { RunStatus::Running };
        }
        match items.last().map(|item| item.kind) {
            Some(ItemKind::Failure) => RunStatus::Failed,
            Some(ItemKind::Interruption) => RunStatus::Interrupted,
            _ => RunStatus::Completed,
        }
    }

    /// Where the thread stands, as T3 Code's thread tools say: as its run that runs, or else its first run queued,
    /// or else its last run, or `None`, idle, before any.
    pub fn status(&self) -> Option<RunStatus> {
        let runs = self.runs();
        let active = runs.iter().find(|run| matches!(run.status, RunStatus::Running | RunStatus::Waiting));
        let queued = || runs.iter().find(|run| run.status == RunStatus::Queued);
        let latest = || runs.iter().rfind(|run| run.status != RunStatus::Queued);
        active.or_else(queued).or_else(latest).map(|run| run.status)
    }

    /// How many permission requests and questions wait for the user's answer.
    pub fn pending_requests(&self) -> usize {
        self.items.iter().filter(|item| item.kind.asks_the_user() && item.state == ItemState::Open).count()
    }
}

/// The name T3 Code's thread tools give an item of `kind`.
pub fn item_type(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::UserMessage => "user_message",
        ItemKind::AssistantText => "assistant_message",
        ItemKind::Thinking => "reasoning",
        ItemKind::ToolCall => "dynamic_tool",
        ItemKind::Failure => "error",
        ItemKind::Interruption => "run_interrupt_result",
        ItemKind::PermissionRequest => "approval_request",
        ItemKind::Wake => "notification",
        ItemKind::Question => "user_input_request",
        ItemKind::Notice => "system_notice",
    }
}

/// The name T3 Code's thread tools give where `item` stands.
pub fn item_status(item: &Item) -> &'static str {
    match item.state {
        ItemState::Open if item.kind.asks_the_user() => "waiting",
        ItemState::Open => "running",
        ItemState::Complete => "completed",
        ItemState::Failed => "failed",
    }
}
