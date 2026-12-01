//! Delegation: a thread's agent hands a task to another agent, which runs it as a child thread, an ordinary thread
//! given the task's text alone, and the child's result comes back to the delegating thread, its parent. The child
//! works in its parent's folder, or in a new worktree made from the commit the parent's folder is at, which holds
//! none of the parent's uncommitted edits.
//!
//! The parent's file holds each task, from its start, which names the child's id, reserved before the child's file
//! is made, to its end, with what it came to, kept in the parent's own record so that it outlives the child; and how
//! its end reached the parent's agent: read by a call of the agent's, or told in a message of the daemon's, a wake,
//! which the daemon queues whenever the parent runs no turn and holds ended tasks its agent was not told of. A task
//! ends once its child has settled: no turn running, no message waiting, and no task of its own unended or untold.
//!
//! A child's mode is never broader than its parent's: the four runtime modes are ranked as they are ordered, and
//! planning is narrower than not planning.
//!
//! The user's stop of a thread stops every task under it, down the tree, and none of them wakes the thread stopped;
//! a child stopped by itself, from its own page, still wakes its parent with what it came to, as does an interrupt,
//! which stops only the turn. A stopped task's child gives its agent none of the messages waiting in it, and a child
//! whose place is still being made never starts. A child is made by the daemon, not by the call that asked for it,
//! so that it starts, or its task ends, whether or not the call is still waiting.
//!
//! A daemon that stops while a child runs comes back with the child's turn failed, as every such turn is, which
//! settles it and so ends its task; and with every ended task its parent's agent was not told of woken for.

mod followup;
pub(crate) mod remote;

pub(crate) use followup::send;

use crate::agent::ListFuture;
use crate::child;
use crate::daemon::Daemon;
use crate::machines::Machines;
use crate::store::Store;
use crate::thread::{Begun, Thread};
use lithium_protocol::{
    Attachment, Item, ItemId, ItemKind, Model, ModelList, NewWorktree, Options, RuntimeMode, Selection, Task,
    TaskStatus, Thread as Snapshot, ThreadEvent, ThreadId, ThreadState,
};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::{self, error::RecvError};

/// The most bytes of results a wake tells whole, past which it points to `task_status`. A result this long or
/// shorter is kept whole in the parent's file, so that the wake never reads one from elsewhere.
const WAKE_BUDGET: usize = 16_000;

/// The longest title a child thread is given, in characters.
const TITLE_LIMIT: usize = 72;

/// What an agent asks of a delegation.
pub(crate) struct Asked {
    /// The task's text, which the child is given as its first message.
    pub task: String,
    pub title: Option<String>,
    /// Whether the child works in a new worktree of its own, rather than in its parent's folder.
    pub worktree: bool,
    /// The kind of sub-agent the child acts as, which leads its message, if not a general one.
    pub role: Option<String>,
    /// The agent the child runs on, or the parent's.
    pub agent: Option<String>,
    /// The model it runs on, by the provider's id for it, or the parent's on the same agent, or the agent's default.
    pub model: Option<String>,
    /// Its runtime mode, or the parent's.
    pub mode: Option<RuntimeMode>,
    /// Whether it plans first, or as the parent does.
    pub plan: Option<bool>,
    /// What the agent named the call by, so that the call made again is answered with the task it started.
    pub request: Option<String>,
    /// The tool calls of the parent's, in order, that the call may be, as their input is what it asked.
    pub calls: Vec<ItemId>,
}

/// Why a delegation was refused: a code the agent may act on, and words for it.
pub(crate) struct Refusal {
    pub code: &'static str,
    pub message: String,
}

impl Refusal {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

/// Delegates the task `asked` describes from the thread `parent`, starting its child, and returns the task as the
/// parent's record holds it; or the task a call of the same key started, as it stands.
pub(crate) async fn delegate(daemon: &Arc<Daemon>, parent: ThreadId, asked: Asked) -> Result<Task, Refusal> {
    let gone = || Refusal::new("parent_not_active", "The thread this call comes from is gone.");
    let parent = daemon.thread(parent).ok_or_else(gone)?;
    let (parent_agent, _) = parent.runs_on();
    let held = parent.selection().unwrap_or_default();
    let agent = asked.agent.unwrap_or_else(|| parent_agent.clone());
    if !daemon.agents().contains(&agent) {
        let told = daemon.told_agents(&parent_agent).join(", ");
        let message = format!("Lithium has no agent named \"{agent}\"; it has {told}.");
        return Err(Refusal::new("invalid_request", message));
    }
    let mode = asked.mode.unwrap_or(held.mode);
    let plan = asked.plan.unwrap_or(held.plan);
    within(&held, mode, plan)?;
    // The parent's options go with its model, which they were chosen for.
    let (model, options) = match asked.model {
        Some(id) => (Some(daemon.model_named(&agent, id)), Options::new()),
        None if agent == parent_agent => (held.model, held.options),
        None => (None, Options::new()),
    };
    let selection = daemon.chooses(&agent).then_some(Selection { model, mode, plan, options });
    let not_kept = |why: String| Refusal::new("internal_error", format!("Lithium could not keep the task: {why}"));
    let child = daemon.store().reserve().map_err(|error| not_kept(error.to_string()))?;
    let title = title(asked.title.as_deref(), &asked.task);
    let begun = parent
        .start_task(asked.request.as_deref(), &asked.calls, |id, after| Task {
            id,
            child,
            machine: None,
            title,
            agent,
            selection,
            request: asked.request.clone(),
            after,
            ended: None,
            delivered: None,
            native: None,
            progress: None,
            started: None,
            call: None,
        })
        .map_err(not_kept)?;
    let task = match begun {
        Begun::Again(task) => return Ok(task),
        Begun::New(task) => task,
    };
    let prompt = match asked.role.as_deref() {
        None | Some("general") => asked.task,
        Some(role) => format!("Act as the {role} sub-agent for this task.\n\n{}", asked.task),
    };
    let worktree = asked.worktree.then(NewWorktree::default);
    // The daemon's, so that the child starts, or its task ends, whether or not the call is still waiting for it.
    let launching = tokio::spawn(launch(daemon.clone(), parent.clone(), task.clone(), worktree, prompt));
    let _ = launching.await;
    Ok(parent.task(task.id).unwrap_or(task))
}

/// Starts the child of `task`, which `parent` delegated, and follows it; or else ends the task, cancelled where it was
/// stopped before its child could start, and failed where the child could not be started.
async fn launch(daemon: Arc<Daemon>, parent: Arc<Thread>, task: Task, worktree: Option<NewWorktree>, prompt: String) {
    match daemon.start_child(&parent, &task, worktree.as_ref(), prompt).await {
        Ok(Some(child)) => {
            let models = Box::pin(daemon.models(task.agent.clone()));
            tokio::spawn(follow(daemon.store().clone(), parent, child, task.id, models));
        }
        Ok(None) => {
            let why = "The task was stopped before its child thread started.".to_owned();
            parent.end_task(task.id, TaskStatus::Cancelled, inline(why));
        }
        Err(why) => {
            eprintln!("lithiumd: the child thread of a delegated task of thread {} was not started", parent.id().0);
            let why = format!("The child thread could not be started: {why}");
            parent.end_task(task.id, TaskStatus::Failed, inline(why));
        }
    }
}

/// Stops `thread`, as the user's stop does, and T3 Code's: the messages that wait are held, its pull request watches
/// end, each task it delegated that has yet to end is stopped as [`cancel`] stops it, down the tree, and the turn that
/// runs, if one does, is interrupted. A subagent's child, which its provider runs, is left as it is.
pub(crate) fn stop(daemon: &Daemon, thread: &Thread) {
    if thread.delegated_from().is_some_and(|from| from.native) {
        return;
    }
    // Before the turn is interrupted, so that the next message is not given to its agent as the turn ends.
    thread.hold_waiting();
    thread.end_watches();
    for task in thread.unended_tasks() {
        cancel(daemon, thread, &task);
    }
    thread.interrupt_running();
}

/// Cancels `task` of `parent`: its end wakes nothing, and its child, if it has yet to end, never starts, if it is
/// still being made, or else has what waits in it withdrawn and is stopped as [`stop`] says, so that its own children
/// are too. A task that has ended keeps what it came to. A subagent the agent's provider runs is the provider's to
/// stop, as the turn it runs in is interrupted.
pub(crate) fn cancel(daemon: &Daemon, parent: &Thread, task: &Task) {
    if task.is_native() {
        return;
    }
    if task.machine.is_some() {
        if let Some(parent) = daemon.thread(parent.id()) {
            remote::cancel(daemon.machines.clone(), parent, task, None);
        }
        return;
    }
    parent.dispose(task.id);
    if task.ended.is_none()
        && let Some(child) = daemon.thread(task.child)
    {
        // Before its turn is interrupted, so that the next message is not given to its agent as the turn ends.
        child.withdraw_waiting();
        stop(daemon, &child);
    }
}

/// Refuses a child in runtime mode `mode`, planning first if `plan`, that would be broader than a parent holding `held`.
pub(crate) fn within(held: &Selection, mode: RuntimeMode, plan: bool) -> Result<(), Refusal> {
    if mode > held.mode {
        let message =
            format!("Child runtime mode {} is broader than parent mode {}.", mode_name(mode), mode_name(held.mode));
        return Err(Refusal::new("runtime_mode_escalation_denied", message));
    }
    if held.plan && !plan {
        let message = "Child interaction mode default is broader than parent mode plan.";
        return Err(Refusal::new("interaction_mode_escalation_denied", message));
    }
    Ok(())
}

/// Follows each task of each thread among `threads` that has not ended, as a daemon that comes back does: one whose
/// child is there, or on another machine, is followed until the child settles, and one whose child was never made
/// ends failed. `models` lists the models of an agent of this daemon's, by its name.
pub(crate) fn resume(
    store: &Store,
    machines: &Arc<Machines>,
    threads: &[Arc<Thread>],
    models: &dyn Fn(String) -> ListFuture,
) {
    for parent in threads {
        let Some((snapshot, _)) = parent.subscribe() else { continue };
        for task in snapshot.tasks.iter().filter(|task| task.ended.is_none()) {
            if task.machine.is_some() {
                tokio::spawn(remote::follow(machines.clone(), store.clone(), parent.clone(), task.id, None));
                continue;
            }
            match threads.iter().find(|thread| thread.id() == task.child) {
                Some(child) => {
                    let models = models(task.agent.clone());
                    tokio::spawn(follow(store.clone(), parent.clone(), child.clone(), task.id, models));
                }
                None => {
                    let why = "The daemon stopped before this task's child thread was made.";
                    parent.end_task(task.id, TaskStatus::Failed, inline(why.to_owned()));
                }
            }
        }
    }
}

/// Follows `child` until it settles, or is deleted, and then ends the task `task` of `parent` with what it came to.
/// `models` lists the models of the child's agent.
async fn follow(store: Store, parent: Arc<Thread>, child: Arc<Thread>, task: u32, models: ListFuture) {
    let requested = parent.task(task).and_then(|task| task.selection?.model).map(|model| model.id);
    let settled = 'followed: loop {
        let Some((mut snapshot, mut events)) = child.subscribe() else { break None };
        loop {
            if snapshot.settled() {
                break 'followed Some(snapshot);
            }
            match events.recv().await {
                Ok(event) => snapshot.apply(&event),
                Err(RecvError::Lagged(_)) => continue 'followed,
                Err(RecvError::Closed) => break 'followed None,
            }
        }
    };
    let (status, text) = match settled {
        Some(snapshot) => result(&snapshot, requested.as_deref(), async { Some(models.await) }).await,
        None => deleted(),
    };
    let result = kept(&store, parent.id(), text).await;
    parent.end_task(task, status, result);
}

/// How a task ends whose child was deleted first.
fn deleted() -> (TaskStatus, String) {
    (TaskStatus::Cancelled, "The child thread was deleted before its task ended.".to_owned())
}

/// What the settled child `thread` came to, as its task's status and text for the parent's agent: its last reply,
/// or, for a last turn that failed, why, with the reply that turn gave before it failed; led by a note where the
/// provider says it runs on another model than `requested`. A provider that lists `requested` under a name of its own
/// says it runs on what that name stands for, which is the model asked for: `listing`, the models of the child's agent
/// as its provider lists them, is asked only where the two names differ. A program's stderr is told only to the
/// child's user, so a turn that failed with it is told as its program having stopped.
async fn result(
    thread: &Snapshot,
    requested: Option<&str>,
    listing: impl Future<Output = Option<ModelList>>,
) -> (TaskStatus, String) {
    let replied = |items: &[Item]| {
        let reply = |item: &&Item| item.kind == ItemKind::AssistantText && !item.text.trim().is_empty();
        items.iter().rev().find(reply).map(|item| item.text.clone())
    };
    let opens = |item: &Item| matches!(item.kind, ItemKind::UserMessage | ItemKind::Wake);
    let last_turn = &thread.items[thread.items.iter().rposition(opens).unwrap_or(0)..];
    let (status, text) = match thread.items.last() {
        Some(failure) if failure.kind == ItemKind::Failure => {
            let why = match child::holds_stderr(&failure.text) {
                true => "The child's provider program stopped before the turn finished.",
                false => &failure.text,
            };
            let text = match replied(last_turn) {
                Some(reply) => format!("{why}\n\nLast assistant message before the run failed:\n\n{reply}"),
                None => why.to_owned(),
            };
            (TaskStatus::Failed, text)
        }
        Some(last) if last.kind == ItemKind::Interruption => (
            TaskStatus::Interrupted,
            replied(&thread.items).unwrap_or_else(|| "Child task ended with status interrupted.".to_owned()),
        ),
        _ => (
            TaskStatus::Completed,
            replied(&thread.items).unwrap_or_else(|| "Child task completed without an assistant result.".to_owned()),
        ),
    };
    let (Some(requested), Some(ran)) = (requested, thread.settings.model.as_deref()) else { return (status, text) };
    let asked_for = requested == ran
        || matches!(listing.await, Some(ModelList::Listed { resolved, .. })
            if resolved.get(requested).is_some_and(|stands_for| stands_for.iter().any(|id| id == ran)));
    match asked_for {
        true => (status, text),
        false => (status, format!("Requested model {requested}; the provider reported running {ran}.\n\n{text}")),
    }
}

/// `text` as the parent `thread` keeps it: whole in its file up to [`WAKE_BUDGET`], and else once among the stored
/// content, or whole after all where it cannot be stored.
pub(crate) async fn kept(store: &Store, thread: ThreadId, text: String) -> Attachment {
    if text.len() <= WAKE_BUDGET {
        return inline(text);
    }
    let (store, bytes) = (store.clone(), text.clone().into_bytes());
    let stored = tokio::task::spawn_blocking(move || store.keep(thread, MEDIA_TYPE, bytes)).await;
    match stored {
        Ok(Ok(attachment)) => attachment,
        _ => inline(text),
    }
}

/// What a task's result is.
const MEDIA_TYPE: &str = "text/markdown";

pub(crate) fn inline(text: String) -> Attachment {
    Attachment::Inline { media_type: MEDIA_TYPE.to_owned(), text }
}

/// The whole text of a task's `result`, reading it from `store` where it is kept there.
pub(crate) async fn result_text(store: &Store, result: &Attachment) -> String {
    match result {
        Attachment::Inline { text, .. } => text.clone(),
        Attachment::Stored { sha256, preview, .. } => {
            let (store, hash) = (store.clone(), *sha256);
            match tokio::task::spawn_blocking(move || store.kept(&hash)).await {
                Ok(Ok(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                _ => preview.clone().unwrap_or_default(),
            }
        }
        // A task's result is text the daemon kept, never a file the user attached.
        Attachment::File { .. } => String::new(),
    }
}

/// The text of the daemon's message telling a parent's agent what each of the ended tasks `tasks` came to: each whole,
/// while [`WAKE_BUDGET`] allows, and past that a pointer to `task_status`. A subagent its provider ran is told of as
/// T3 Code tells of one.
pub(crate) fn wake_text(tasks: &[&Task]) -> String {
    let mut left = WAKE_BUDGET;
    let told: Vec<String> = tasks
        .iter()
        .map(|task| {
            let status = task.ended.as_ref().map_or("ended", |ended| status_name(ended.status));
            let place = match &task.machine {
                Some(machine) => format!("thread {} on {machine}", task.child.0),
                None => format!("child thread {}", task.child.0),
            };
            let label = match task.is_native() {
                true => format!("Subagent {status}: {}", task.title),
                false => format!("Delegated task {} ({}) in {place} [{status}]", task.id, task.title),
            };
            if let Some(Attachment::Inline { text, .. }) = task.ended.as_ref().map(|ended| &ended.result) {
                let whole = match task.is_native() {
                    true if text.is_empty() => label.clone(),
                    true => format!("{label}\n\nResult:\n{text}"),
                    false => format!("{label}:\n{text}"),
                };
                if whole.len() <= left {
                    left -= whole.len();
                    return whole;
                }
            }
            format!("{label}. Use task_status with taskId {} to read the result.", task.id)
        })
        .collect();
    told.join("\n\n")
}

/// Waits up to `timeout` for the task `task` of `parent`, whose child is `child`, to end, or for the child to ask the
/// user something, and says whether the task ended.
pub(crate) async fn wait(parent: &Thread, child: Option<&Arc<Thread>>, task: u32, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut parent_events = parent.events();
    let mut child_events = child.and_then(|child| child.events());
    loop {
        if parent.task(task).is_some_and(|task| task.ended.is_some()) {
            return true;
        }
        let asking =
            |child: &Arc<Thread>| child.hold_summary().is_some_and(|held| held.summary().state == ThreadState::Asking);
        if child.is_some_and(asking) {
            return false;
        }
        tokio::select! {
            changed = changed(&mut parent_events) => if let Err(RecvError::Closed) = changed { return false },
            changed = changed(&mut child_events) => if let Err(RecvError::Closed) = changed { child_events = None },
            () = tokio::time::sleep_until(deadline) => return false,
        }
    }
}

/// Returns once `events` has another, or has ended, or never if there are none.
async fn changed(events: &mut Option<broadcast::Receiver<ThreadEvent>>) -> Result<(), RecvError> {
    match events {
        Some(events) => events.recv().await.map(|_| ()),
        None => std::future::pending().await,
    }
}

/// The task's title: the one asked for, or the task's first line, cut to [`TITLE_LIMIT`] characters.
pub(crate) fn title(asked: Option<&str>, task: &str) -> String {
    let line = asked.map(str::trim).filter(|title| !title.is_empty());
    let line = line.or_else(|| task.lines().map(str::trim).find(|line| !line.is_empty())).unwrap_or("Delegated task");
    match line.char_indices().nth(TITLE_LIMIT) {
        Some(_) => {
            let cut = line.char_indices().nth(TITLE_LIMIT - 3).map_or(line.len(), |(at, _)| at);
            format!("{}...", &line[..cut])
        }
        None => line.to_owned(),
    }
}

/// A runtime mode as the tools name it.
pub(crate) fn mode_name(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ApprovalRequired => "approval-required",
        RuntimeMode::AutoAcceptEdits => "auto-accept-edits",
        RuntimeMode::Auto => "auto",
        RuntimeMode::FullAccess => "full-access",
    }
}

/// A task's status as the tools name it.
pub(crate) fn status_name(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Completed => "completed",
        TaskStatus::Failed => "failed",
        TaskStatus::Cancelled => "cancelled",
        TaskStatus::Interrupted => "interrupted",
    }
}

/// The model `id` of an agent whose listed models are `listed`, named as the list names it, or by its id.
pub(crate) fn model(listed: Option<Vec<Model>>, id: String) -> Model {
    let found = listed.into_iter().flatten().find(|model| model.id == id);
    found.unwrap_or(Model { name: id.clone(), id, description: String::new() })
}
