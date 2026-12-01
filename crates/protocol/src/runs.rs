//! A thread's turns as T3 Code's thread tools tell them, as runs: each opened by an item, the user's message or the
//! agent's reason for starting one by itself, and named by it, in the order they began, followed by the messages that
//! wait, each a run queued. What the daemon's tools and `lithium thread` say of a thread is read from here, so that
//! both say the same.
//!
//! A message the user sends into a running turn joins that turn's run and opens none of its own, as T3 Code tells a
//! steer as part of the run it was sent into, so runs begin only at [`Thread::turns`].

use crate::{Head, Item, ItemId, ItemKind, ItemState, Task, Thread, ThreadState};
use serde_json::{Value, json};
use std::collections::HashSet;

/// Where a run stands, in T3 Code's words for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunStatus {
    /// Its message waits for the turns before it.
    Queued,
    Running,
    /// It runs, and waits for the user to answer a permission request or reply to questions; of a thread, as
    /// [`Thread::status`] tells it, also that its tasks hold it.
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
        let opened: HashSet<ItemId> = self.turns.iter().copied().collect();
        let starts: Vec<usize> =
            self.items.iter().enumerate().filter(|(_, item)| opened.contains(&item.id)).map(|(at, _)| at).collect();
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
    /// or else its last run if it failed, or else waiting while a task of its has yet to end, as T3 Code's background
    /// work holds a thread, or else its last run, or `None`, idle, before any.
    pub fn status(&self) -> Option<RunStatus> {
        let runs = self.runs();
        let active = runs.iter().find(|run| matches!(run.status, RunStatus::Running | RunStatus::Waiting));
        let queued = || runs.iter().find(|run| run.status == RunStatus::Queued);
        let latest = runs.iter().rfind(|run| run.status != RunStatus::Queued).map(|run| run.status);
        let held = || (self.tasks_running() > 0).then_some(RunStatus::Waiting);
        let failed = || latest.filter(|status| *status == RunStatus::Failed);
        active.or_else(queued).map(|run| run.status).or_else(failed).or_else(held).or(latest)
    }

    /// How many permission requests and questions wait for the user's answer.
    pub fn pending_requests(&self) -> usize {
        self.items.iter().filter(|item| item.kind.asks_the_user() && item.state == ItemState::Open).count()
    }

    /// Whether the thread has settled: no turn runs, no message waits but those held, which wait for the user as T3
    /// Code's held queue does, and every task it delegated has ended and been told of, so nothing more is to come of
    /// what it was asked.
    pub fn settled(&self) -> bool {
        let told = |task: &Task| task.ended.is_some() && task.delivered.is_some();
        self.running_turn.is_none() && self.next_waiting().is_none() && self.tasks.iter().all(told)
    }

    /// The thread as a list of threads gives it.
    pub fn listed(&self) -> Value {
        let selection = self.selection.as_ref();
        let model = selection.and_then(|selection| selection.model.as_ref()).map(|model| model.id.as_str());
        json!({
            "threadId": self.id.0,
            "projectId": self.project.0,
            "title": self.title(),
            "status": self.status().map_or("idle", RunStatus::name),
            "blockedOnThreadWait": self.running_turn.is_some() && self.state() == ThreadState::Waiting,
            "providerInstanceId": self.agent,
            "model": model.or(self.settings.model.as_deref()),
            "runtimeMode": selection.map(|selection| selection.mode),
            "interactionMode": selection.map(|selection| if selection.plan { "plan" } else { "default" }),
            "settled": self.place.settled.is_some(),
            "pinned": self.place.pinned.is_some(),
            "parentThreadId": self.delegated_from.as_ref().map(|from| from.thread.0),
            "relationshipToParent": self.delegated_from.as_ref().map(|_| "subagent"),
            "itemCount": self.items.len(),
            "latestRunId": self.runs().last().map(|run| run.id.0),
        })
    }

    /// The thread as a read of it gives it: as a list does, and where its folder stands, its active run, how many
    /// runs it has had, and how many requests wait for the user.
    pub fn detail(&self) -> Value {
        let runs = self.runs();
        let active = runs.iter().find(|run| matches!(run.status, RunStatus::Running | RunStatus::Waiting));
        let mut detail = self.listed();
        detail["activeRunId"] = json!(active.map(|run| run.id.0));
        detail["branch"] = json!(match &self.head {
            Some(Head::Branch(branch)) => Some(branch),
            _ => None,
        });
        detail["worktreePath"] = json!(self.worktree.then_some(&self.folder));
        detail["runCount"] = json!(runs.len());
        detail["pendingRequestCount"] = json!(self.pending_requests());
        detail
    }
}

/// Whether an item of `kind` is a message, as a read of a thread's messages gives them: the user's, the agent's
/// replies, and the daemon's telling the agent of ended tasks.
pub fn is_message(kind: ItemKind) -> bool {
    matches!(kind, ItemKind::UserMessage | ItemKind::AssistantText | ItemKind::Wake)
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
        ItemKind::Compaction => "compaction",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ThreadEvent, ThreadId};

    fn waits(item: u64, text: &str) -> ThreadEvent {
        ThreadEvent::MessageWaiting {
            item: ItemId(item),
            text: text.to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        }
    }

    fn standing(thread: &Thread) -> Vec<(u64, RunStatus)> {
        thread.runs().iter().map(|run| (run.id.0, run.status)).collect()
    }

    /// A message the user sends into a running turn is answered by that turn, so it is told as part of its run, which
    /// runs until the turn ends; one that waits for a turn of its own is a run of its own.
    #[test]
    fn a_message_steered_into_a_running_turn_is_part_of_its_run() {
        let mut thread = Thread::new(ThreadId(1), "test", "/");
        let events = [
            waits(0, "Count to sixty"),
            ThreadEvent::TurnStarted { message: ItemId(0), at: None },
            waits(1, "Is this done?"),
            ThreadEvent::Steered { message: ItemId(1), at: None },
            waits(2, "Then this"),
        ];
        for event in &events {
            thread.apply(event);
        }
        assert_eq!(standing(&thread), [(0, RunStatus::Running), (2, RunStatus::Queued)]);
        assert_eq!(thread.runs()[0].items, 0..2);
        thread.apply(&ThreadEvent::TurnCompleted { at: None });
        assert_eq!(standing(&thread), [(0, RunStatus::Completed), (2, RunStatus::Queued)]);
    }
}
