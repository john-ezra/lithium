//! What the daemon's tools and `lithium thread` say of a thread is read from here, so that both say the same. A message
//! steered into a running turn joins that turn's run, so runs begin only at [`Thread::turns`].

use crate::activity::ThreadActivity;
use crate::{Head, Item, ItemId, ItemKind, ItemState, ProjectId, RuntimeMode, Task, Thread, ThreadId, ThreadState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    Running,
    /// Of a thread, as [`Thread::status`] gives it, also that its tasks or a command its agent waits for hold it.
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

    pub fn ended(self) -> bool {
        matches!(self, RunStatus::Completed | RunStatus::Failed | RunStatus::Interrupted)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    /// For a queued run, the waiting message it is to answer.
    pub id: ItemId,
    /// Counting from 1.
    pub ordinal: u32,
    pub status: RunStatus,
    /// Empty for a queued run.
    pub items: std::ops::Range<usize>,
}

/// What [`Thread::listed`] reads of a thread's items, which [`Thread::rest`] sets aside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListedItems {
    count: usize,
    /// The last run that is not queued.
    last_run: Option<(ItemId, RunStatus)>,
}

/// A thread as `thread_list` tells of it, kept as the thread's daemon read it so that another machine's daemon says
/// the same of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedThread {
    pub id: ThreadId,
    pub project: ProjectId,
    pub title: String,
    /// As [`Thread::status`] gives it.
    pub status: Option<RunStatus>,
    pub activity: ThreadActivity,
    pub blocked_on_thread_wait: bool,
    pub agent: String,
    pub model: Option<String>,
    pub mode: Option<RuntimeMode>,
    pub plan: Option<bool>,
    pub settled: bool,
    pub pinned: bool,
    /// The thread that delegated a task to it.
    pub parent: Option<ThreadId>,
    pub items: usize,
    pub latest_run: Option<ItemId>,
}

impl ListedThread {
    pub fn status(&self) -> &'static str {
        self.status.map_or("idle", RunStatus::name)
    }

    pub fn said(&self) -> Value {
        json!({
            "threadId": self.id.0,
            "projectId": self.project.0,
            "title": self.title,
            "status": self.status(),
            "activity": self.activity,
            "activityCurrent": true,
            "blockedOnThreadWait": self.blocked_on_thread_wait,
            "providerInstanceId": self.agent,
            "model": self.model,
            "runtimeMode": self.mode,
            "interactionMode": self.plan.map(|plan| if plan { "plan" } else { "default" }),
            "settled": self.settled,
            "pinned": self.pinned,
            "parentThreadId": self.parent.map(|parent| parent.0),
            "relationshipToParent": self.parent.map(|_| "subagent"),
            "itemCount": self.items,
            "latestRunId": self.latest_run.map(|run| run.0),
        })
    }
}

impl Thread {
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
        let queued = self.queued().map(|id| Run {
            id,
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

    /// One given to the agent is for the running turn, and has a run of its own only if that turn ends first.
    fn queued(&self) -> impl DoubleEndedIterator<Item = ItemId> {
        self.waiting.iter().filter(|message| !message.steering).map(|message| message.id)
    }

    fn run_status(&self, id: ItemId, items: &[Item]) -> RunStatus {
        if self.running_turn == Some(id) {
            let asks = |item: &Item| item.kind.asks_the_user() && item.state == ItemState::Open;
            return if items.iter().any(asks) { RunStatus::Waiting } else { RunStatus::Running };
        }
        // The mark that the next turn ran on another agent is no part of this one.
        match items.iter().map(|item| item.kind).rfind(|kind| *kind != ItemKind::Switched) {
            Some(ItemKind::Failure) => RunStatus::Failed,
            Some(ItemKind::Interruption) => RunStatus::Interrupted,
            _ => RunStatus::Completed,
        }
    }

    pub fn listed_items(&self) -> ListedItems {
        let last = self.runs().into_iter().rfind(|run| run.status != RunStatus::Queued);
        ListedItems { count: self.items.len(), last_run: last.map(|run| (run.id, run.status)) }
    }

    pub fn status(&self) -> Option<RunStatus> {
        self.status_with(&self.listed_items())
    }

    fn status_with(&self, items: &ListedItems) -> Option<RunStatus> {
        // A tool waiting on another thread still runs, but the thread has no other work to advance.
        if self.running_turn.is_some() && self.state() == ThreadState::Waiting {
            return Some(RunStatus::Waiting);
        }
        let latest = items.last_run.map(|(_, status)| status);
        let active = latest.filter(|status| matches!(status, RunStatus::Running | RunStatus::Waiting));
        let queued = || self.queued().next().map(|_| RunStatus::Queued);
        let held = || (self.tasks_running() > 0 || self.awaits_a_command()).then_some(RunStatus::Waiting);
        let failed = || latest.filter(|status| *status == RunStatus::Failed);
        active.or_else(queued).or_else(failed).or_else(held).or(latest)
    }

    pub fn pending_requests(&self) -> usize {
        self.items.iter().filter(|item| item.kind.asks_the_user() && item.state == ItemState::Open).count()
    }

    /// Held messages wait for the user, so they leave a thread settled.
    pub fn settled(&self) -> bool {
        let told = |task: &Task| task.ended.is_some() && task.delivered.is_some();
        self.running_turn.is_none()
            && self.next_waiting().is_none()
            && self.tasks.iter().all(told)
            && !self.awaits_a_command()
    }

    pub fn listed(&self) -> ListedThread {
        self.listed_with(&self.listed_items())
    }

    /// As [`Self::listed`], for a thread whose conversation may be set aside, `items` read before it was.
    pub fn listed_with(&self, items: &ListedItems) -> ListedThread {
        let selection = self.selection.as_ref();
        let model = selection.and_then(|selection| selection.model.as_deref());
        ListedThread {
            id: self.id,
            project: self.project,
            title: self.title().into_owned(),
            status: self.status_with(items),
            activity: self.activity(),
            blocked_on_thread_wait: self.running_turn.is_some() && self.state() == ThreadState::Waiting,
            agent: self.agent.clone(),
            model: model.or(self.settings.model.as_deref()).map(str::to_owned),
            mode: selection.map(|selection| selection.mode),
            plan: selection.map(|selection| selection.plan),
            settled: self.place.settled.is_some(),
            pinned: self.place.pinned.is_some(),
            parent: self.delegated_from.as_ref().map(|from| from.thread),
            items: items.count,
            latest_run: self.queued().next_back().or(items.last_run.map(|(id, _)| id)),
        }
    }

    pub fn detail(&self) -> Value {
        let runs = self.runs();
        let active = runs.iter().find(|run| matches!(run.status, RunStatus::Running | RunStatus::Waiting));
        let mut detail = self.listed().said();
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

/// [`ItemKind::Wake`] is the daemon telling the agent of ended tasks.
pub fn is_message(kind: ItemKind) -> bool {
    matches!(kind, ItemKind::UserMessage | ItemKind::AssistantText | ItemKind::Wake)
}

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
        ItemKind::Todos => "todo_list",
        ItemKind::Setup => "setup_script",
        ItemKind::Cleared => "fresh_session",
        ItemKind::Switched => "handoff",
    }
}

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
            agent: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        }
    }

    fn standing(thread: &Thread) -> Vec<(u64, RunStatus)> {
        thread.runs().iter().map(|run| (run.id.0, run.status)).collect()
    }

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

    /// A status read wrong once the conversation is set aside would tell an agent that a failed thread had finished.
    #[test]
    fn rested_listed_matches_whole_listed_across_states() {
        let turn = |message: u64, last: ItemKind| {
            let item = ItemId(message + 1);
            [
                waits(message, "Go on"),
                ThreadEvent::TurnStarted { message: ItemId(message), at: None },
                ThreadEvent::ItemStarted { item, kind: last, text: String::new(), at: None },
                ThreadEvent::ItemCompleted { item, at: None },
                ThreadEvent::TurnCompleted { at: None },
            ]
        };
        let (completed, failed) = (turn(0, ItemKind::AssistantText), turn(0, ItemKind::Failure));
        let cleared = ThreadEvent::Cleared { item: ItemId(2), at: None };
        let threads = [
            (Vec::new(), None),
            (completed.to_vec(), Some(RunStatus::Completed)),
            (failed.to_vec(), Some(RunStatus::Failed)),
            (turn(0, ItemKind::Interruption).to_vec(), Some(RunStatus::Interrupted)),
            ([failed.clone(), turn(2, ItemKind::AssistantText)].concat(), Some(RunStatus::Completed)),
            ([completed, turn(2, ItemKind::Failure)].concat(), Some(RunStatus::Failed)),
            ([failed.as_slice(), &[cleared]].concat(), Some(RunStatus::Completed)),
        ];
        let awaited = crate::BackgroundCommand { id: None, text: "cargo test".to_owned(), awaited: true };
        for (events, status) in threads {
            let mut whole = Thread::new(ThreadId(1), "test", "/");
            events.iter().for_each(|event| whole.apply(event));
            let mut aside = whole.clone();
            let items = aside.rest(Thread::listed_items).expect("a thread nothing works in was not set aside");
            assert_eq!(whole.listed().status, status);
            assert_eq!(aside.listed_with(&items), whole.listed());
            for later in [ThreadEvent::Commands { commands: vec![awaited.clone()] }, waits(9, "Again")] {
                aside.apply(&later);
                whole.apply(&later);
                assert_eq!(aside.listed_with(&items), whole.listed(), "after {later:?}");
            }
        }
    }
}
