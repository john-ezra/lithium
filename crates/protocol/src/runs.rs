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

/// What [`Thread::listed`] reads of a thread's items, captured before [`Thread::rest`] sets them aside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestedRuns {
    pub items: usize,
    pub last_run: Option<(ItemId, RunStatus)>,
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
        // One given to the agent is for the running turn, and has a run of its own only if that turn ends first.
        let queued = self.waiting.iter().filter(|message| !message.steering).map(|message| Run {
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

    pub fn status(&self) -> Option<RunStatus> {
        // A tool waiting on another thread still runs, but the thread has no other work to advance.
        if self.running_turn.is_some() && self.state() == ThreadState::Waiting {
            return Some(RunStatus::Waiting);
        }
        self.status_from(&self.runs())
    }

    fn status_from(&self, runs: &[Run]) -> Option<RunStatus> {
        if self.running_turn.is_some() && self.state() == ThreadState::Waiting {
            return Some(RunStatus::Waiting);
        }
        let active = runs.iter().find(|run| matches!(run.status, RunStatus::Running | RunStatus::Waiting));
        let queued = || runs.iter().find(|run| run.status == RunStatus::Queued);
        let latest = runs.iter().rfind(|run| run.status != RunStatus::Queued).map(|run| run.status);
        let held = || (self.tasks_running() > 0 || self.awaits_a_command()).then_some(RunStatus::Waiting);
        let failed = || latest.filter(|status| *status == RunStatus::Failed);
        active.or_else(queued).map(|run| run.status).or_else(failed).or_else(held).or(latest)
    }

    /// Captures what [`Self::listed`] needs before [`Self::rest`] trims `items`.
    pub fn rested_runs(&self) -> RestedRuns {
        let last_run = (!self.turns.is_empty())
            .then(|| self.items.iter().rposition(|item| self.turns.iter().rev().any(|&turn| turn == item.id)))
            .flatten()
            .map(|start| {
                let id = self.items[start].id;
                (id, self.run_status(id, &self.items[start..]))
            });
        RestedRuns { items: self.items.len(), last_run }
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
        let runs = self.runs();
        self.listed_with(self.status_from(&runs), self.items.len(), runs.last().map(|run| run.id))
    }

    /// As [`Self::listed`], for a thread whose conversation was set aside by [`Self::rest`].
    pub fn listed_rested(&self, rested: RestedRuns) -> ListedThread {
        debug_assert!(self.running_turn.is_none(), "a rested thread has no running turn");
        let queued = self.waiting.iter().rev().find(|message| !message.steering).map(|message| message.id);
        let latest = rested.last_run.map(|(_, status)| status);
        let status = queued
            .map(|_| RunStatus::Queued)
            .or_else(|| latest.filter(|status| *status == RunStatus::Failed))
            .or_else(|| (self.tasks_running() > 0 || self.awaits_a_command()).then_some(RunStatus::Waiting))
            .or(latest);
        let latest_run = queued.or_else(|| rested.last_run.map(|(id, _)| id));
        self.listed_with(status, rested.items, latest_run)
    }

    fn listed_with(&self, status: Option<RunStatus>, items: usize, latest_run: Option<ItemId>) -> ListedThread {
        let selection = self.selection.as_ref();
        let model = selection.and_then(|selection| selection.model.as_deref());
        ListedThread {
            id: self.id,
            project: self.project,
            title: self.title().into_owned(),
            status,
            activity: self.activity(),
            blocked_on_thread_wait: self.running_turn.is_some() && self.state() == ThreadState::Waiting,
            agent: self.agent.clone(),
            model: model.or(self.settings.model.as_deref()).map(str::to_owned),
            mode: selection.map(|selection| selection.mode),
            plan: selection.map(|selection| selection.plan),
            settled: self.place.settled.is_some(),
            pinned: self.place.pinned.is_some(),
            parent: self.delegated_from.as_ref().map(|from| from.thread),
            items,
            latest_run,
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

    #[test]
    fn rested_listed_matches_whole_listed_across_states() {
        let make = |events: &[ThreadEvent]| {
            let mut thread = Thread::new(ThreadId(1), "test", "/");
            for event in events {
                thread.apply(event);
            }
            thread
        };
        let done = |item: u64, kind: ItemKind| {
            [
                ThreadEvent::ItemStarted { item: ItemId(item), kind, text: "x".to_owned(), at: None },
                ThreadEvent::ItemCompleted { item: ItemId(item), at: None },
            ]
        };
        let cases = [
            make(&[]),
            make(&[
                waits(0, "First"),
                ThreadEvent::TurnStarted { message: ItemId(0), at: None },
                done(1, ItemKind::AssistantText)[0].clone(),
                done(1, ItemKind::AssistantText)[1].clone(),
                ThreadEvent::TurnCompleted { at: None },
            ]),
            make(&[
                waits(0, "Fails"),
                ThreadEvent::TurnStarted { message: ItemId(0), at: None },
                done(1, ItemKind::Failure)[0].clone(),
                done(1, ItemKind::Failure)[1].clone(),
                ThreadEvent::TurnCompleted { at: None },
            ]),
            make(&[
                waits(0, "Cut"),
                ThreadEvent::TurnStarted { message: ItemId(0), at: None },
                done(1, ItemKind::Interruption)[0].clone(),
                done(1, ItemKind::Interruption)[1].clone(),
                ThreadEvent::TurnCompleted { at: None },
            ]),
            // Multi-turn across agent switch: second turn's completion overrides first turn's failure.
            make(&[
                waits(0, "Fail then switch"),
                ThreadEvent::TurnStarted { message: ItemId(0), at: None },
                done(1, ItemKind::Failure)[0].clone(),
                done(1, ItemKind::Failure)[1].clone(),
                ThreadEvent::TurnCompleted { at: None },
                ThreadEvent::Switched {
                    item: ItemId(2),
                    agent: "other".to_owned(),
                    selection: None,
                    rewinds: false,
                    at: None,
                },
                waits(3, "Second"),
                ThreadEvent::TurnStarted { message: ItemId(3), at: None },
                done(4, ItemKind::AssistantText)[0].clone(),
                done(4, ItemKind::AssistantText)[1].clone(),
                ThreadEvent::TurnCompleted { at: None },
            ]),
            // Failed last turn with a trailing Switched item: failure still governs run status.
            {
                let mut thread = make(&[
                    waits(0, "Fail with trailing switch"),
                    ThreadEvent::TurnStarted { message: ItemId(0), at: None },
                    done(1, ItemKind::Failure)[0].clone(),
                    done(1, ItemKind::Failure)[1].clone(),
                    ThreadEvent::TurnCompleted { at: None },
                ]);
                thread.items.push(Item::new(ItemId(2), ItemKind::Switched, String::new(), ItemState::Complete, None));
                thread
            },
            // Cleared after failure: last item in turn is Cleared, so status is Completed.
            make(&[
                waits(0, "Fail then clear"),
                ThreadEvent::TurnStarted { message: ItemId(0), at: None },
                done(1, ItemKind::Failure)[0].clone(),
                done(1, ItemKind::Failure)[1].clone(),
                ThreadEvent::TurnCompleted { at: None },
                ThreadEvent::Cleared { item: ItemId(2), at: None },
            ]),
        ];

        for whole in cases {
            let rested_runs = whole.rested_runs();
            let mut aside = whole.clone();
            assert!(aside.rest(), "expected idle thread to rest: {whole:?}");
            assert_eq!(aside.listed_rested(rested_runs), whole.listed());

            // Live mutations that can happen while rested without waking items.
            let mut whole_cmd = whole.clone();
            let mut aside_cmd = aside.clone();
            let awaited = ThreadEvent::Commands {
                commands: vec![crate::BackgroundCommand {
                    id: Some("c1".into()),
                    text: "cargo test".into(),
                    awaited: true,
                }],
            };
            whole_cmd.apply(&awaited);
            aside_cmd.apply(&awaited);
            assert_eq!(aside_cmd.listed_rested(rested_runs), whole_cmd.listed(), "after awaited command");

            let wake = ThreadEvent::WakeWaiting {
                item: ItemId(99),
                text: "wake".to_owned(),
                tasks: Vec::new(),
                news: None,
                question: None,
                held: false,
            };
            whole_cmd.apply(&wake);
            aside_cmd.apply(&wake);
            assert_eq!(aside_cmd.listed_rested(rested_runs), whole_cmd.listed(), "after queued wake");
        }
    }
}
