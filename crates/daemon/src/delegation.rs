//! Each task is kept in its parent's record, so that it outlives the child. A child's mode is never broader than its
//! parent's: runtime modes rank by `RuntimeMode`'s order, and planning is narrower than not planning. A daemon that
//! stops while a child runs comes back with the child's turn failed, which settles the child and so ends its task.

mod choice;
mod followup;
mod outline;
pub(crate) mod remote;

pub(crate) use choice::{FAST_MODE_OFF, ModelRequest, held_speed, option_ids};
pub(crate) use followup::{Author, Taken, resume_run, send, take_up};
pub(crate) use lithium_protocol::activity::task_title as title;
pub(crate) use outline::{OutlineFeed, TaskFeed};

use crate::agent::ListFuture;
use crate::child;
use crate::connection::Source;
use crate::daemon::Daemon;
use crate::machines::Machines;
use crate::store::Store;
use crate::thread::{Changes, TaskStart, Thread};
use crate::workflows;
use lithium_protocol::{
    At, Attachment, Ended, Item, ItemId, ItemKind, ModelList, NewWorktree, RuntimeMode, Selection, SendId, Streamed,
    Task, TaskOutcome, TaskStatus, Thread as Snapshot, ThreadId, ThreadOutline, ThreadState, WORKFLOW_AGENT, Workflow,
};
use sha2::{Digest, Sha256};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

/// Past this, a wake points to `task_status`. A result no longer than this is kept whole in the parent's file, so that
/// the wake never reads it from elsewhere.
const WAKE_BUDGET: usize = 16_000;

const STOPPED_BEFORE_STARTING: &str = "The daemon stopped before this task's child thread was made.";

pub(crate) struct DelegationRequest {
    pub task: String,
    pub title: Option<String>,
    pub worktree: bool,
    pub role: Option<String>,
    pub agent: TaskAgent,
    pub model: ModelRequest,
    /// None means the parent's.
    pub mode: Option<RuntimeMode>,
    /// None means as the parent does.
    pub plan: Option<bool>,
    /// So that the call made again is answered with the task it started.
    pub request: Option<String>,
    /// What a workflow gives the workflow the task runs, beside that task.
    pub values: Option<workflows::Values>,
}

/// The agent a task is to run on.
pub(crate) enum TaskAgent {
    Named(String),
    /// The one that delegates the task.
    Parents,
    /// The one a thread of the task's project starts on, on the machine the task runs on, where the user names none.
    /// The model and options that go with it there are the task's too, as [`ModelRequest::or_started`] says. A
    /// workflow's agents start so, since a workflow is no agent that another thread could run on.
    Projects,
}

pub(crate) struct Refusal {
    pub code: &'static str,
    pub message: String,
}

impl Refusal {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

/// A call made again with the same `request` is answered with the task it started, as it stands.
pub(crate) async fn delegate(
    daemon: &Arc<Daemon>,
    parent: ThreadId,
    asked: DelegationRequest,
) -> Result<Task, Refusal> {
    let gone = || Refusal::new("parent_not_active", "The thread this call comes from is gone.");
    let parent = daemon.thread(parent).ok_or_else(gone)?;
    let (parent_agent, _) = parent.runs_on();
    let held = parent.selection().unwrap_or_default();
    let (agent, model) = match asked.agent {
        TaskAgent::Named(agent) => (agent, asked.model),
        TaskAgent::Parents => (parent_agent.clone(), asked.model),
        TaskAgent::Projects => {
            let refused = |why: String| Refusal::new("invalid_request", why);
            let project = daemon.project(parent.project());
            let project = project.ok_or_else(|| refused("This thread's project is gone.".to_owned()))?;
            let (agent, started) = daemon.starts_on(project, None).map_err(refused)?;
            let speed = held_speed(daemon, &daemon.accounts().listed(daemon.agents()), &agent);
            let model = asked.model.or_started(started, speed.as_ref());
            (agent, model)
        }
    };
    if !daemon.agents().names().contains(&agent) {
        let told = daemon.accounts().told_agents(daemon.agents(), &parent_agent).join(", ");
        let message = format!("Lithium has no agent named \"{agent}\"; it has {told}.");
        return Err(Refusal::new("invalid_request", message));
    }
    let mode = asked.mode.unwrap_or(held.mode);
    let plan = asked.plan.unwrap_or(held.plan);
    within(&held, mode, plan)?;
    let (mut title, mut model) = (asked.title, model);
    if agent == WORKFLOW_AGENT {
        let workflow = workflow(daemon, &parent, model.model.as_deref())?;
        title = title.or(Some(workflow.name));
        model.model = Some(workflow.id.to_string());
    }
    let same_agent = (agent == parent_agent).then_some(&held);
    let (model, options) = model.settle_here(daemon, &agent, same_agent).await?;
    let selection = daemon.agents().chooses(&agent).then_some(Selection { model, mode, plan, options });
    let not_kept = |why: String| Refusal::new("internal_error", format!("Lithium could not keep the task: {why}"));
    let child = daemon.store().reserve().map_err(|error| not_kept(error.to_string()))?;
    let message = SendId::new().map_err(|error| not_kept(error.to_string()))?;
    let title = self::title(title.as_deref(), &asked.task);
    let runs_a_workflow = agent == WORKFLOW_AGENT;
    let begun = parent
        .tasks()
        .start(asked.request.as_deref(), |id, after| Task {
            id,
            child,
            child_message: Some(message),
            machine: None,
            member: None,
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
        })
        .map_err(not_kept)?;
    let task = match begun {
        TaskStart::Again(task) => return Ok(task),
        TaskStart::New(task) => task,
    };
    let prompt = match asked.role.as_deref() {
        None | Some("general") => asked.task,
        // What it is given is its script's input, and not words to an agent.
        Some(_) if runs_a_workflow => asked.task,
        Some(role) => format!("Act as the {role} sub-agent for this task.\n\n{}", asked.task),
    };
    let worktree = asked.worktree.then(NewWorktree::default);
    // The daemon's, so that the child starts, or its task ends, whether or not the call is still waiting for it.
    let launching = tokio::spawn(launch(daemon.clone(), parent.clone(), task.clone(), worktree, prompt, asked.values));
    let _ = launching.await;
    Ok(parent.tasks().get(task.id).unwrap_or(task))
}

/// The workflow a thread delegates to. One at work above the thread is refused, since a workflow that starts itself,
/// directly or through another, would go on doing so without end.
fn workflow(daemon: &Daemon, parent: &Arc<Thread>, model: Option<&str>) -> Result<Workflow, Refusal> {
    let refused = |message: String| Refusal::new("invalid_request", message);
    let Some(workflow) = daemon.workflows().chosen(parent.project(), model) else {
        let all = daemon.workflows().of(parent.project());
        let listed: Vec<String> = all.iter().map(|known| format!("{} ({})", known.id, known.name)).collect();
        return Err(refused(match listed.is_empty() {
            true => "This project has no workflows. project_workflow writes one.".to_owned(),
            false => format!("Name one of this project's workflows by its id as the model: {}.", listed.join(", ")),
        }));
    };
    let id = workflow.id.to_string();
    let runs_it = |thread: &Thread| {
        thread.runs_on().0 == WORKFLOW_AGENT
            && thread.turn_running()
            && thread.selection().and_then(|held| held.model) == Some(id.clone())
    };
    let mut above = Some(parent.clone());
    while let Some(thread) = above {
        if runs_it(&thread) {
            return Err(refused(format!(
                "The workflow \"{}\" was not started, because this is part of a run of it. A workflow cannot start \
                 itself, directly or through another.",
                workflow.name
            )));
        }
        above = thread.delegated_from().and_then(|from| daemon.thread(from.thread));
    }
    Ok(workflow)
}

async fn launch(
    daemon: Arc<Daemon>,
    parent: Arc<Thread>,
    task: Task,
    worktree: Option<NewWorktree>,
    prompt: String,
    values: Option<workflows::Values>,
) {
    match daemon.start_child(&parent, &task, worktree.as_ref(), prompt, values).await {
        Ok(Some(child)) => {
            let models = Box::pin(daemon.agents().models(task.agent.clone()));
            tokio::spawn(follow(daemon.store().clone(), parent, child, task.id, models));
        }
        Ok(None) => {
            let why = "The task was stopped before its child thread started.".to_owned();
            parent.tasks().end(task.id, TaskStatus::Cancelled, inline(why));
        }
        Err(why) => {
            eprintln!("lithiumd: the child thread of a delegated task of thread {} was not started", parent.id().0);
            let why = format!("The child thread could not be started: {why}");
            parent.tasks().end(task.id, TaskStatus::Failed, inline(why));
        }
    }
}

/// A subagent's child is left as it is, since its provider runs it.
/// Returns where the stop took effect in the thread and each child it stopped here; what it ends on other machines,
/// and later, is not part of that.
pub(crate) fn stop(daemon: &Daemon, thread: &Thread) -> At {
    if thread.delegated_from().is_some_and(|from| from.native) {
        return thread.at();
    }
    // Before the turn is interrupted, so that the next message is not given to its agent as the turn ends.
    thread.hold_waiting();
    thread.setup().stop();
    thread.pull_requests().end_watches();
    let mut at = At::default();
    for task in thread.tasks().unended() {
        at = at.and(cancel(daemon, thread, &task));
    }
    at.and(thread.interrupt_running())
}

/// Its end wakes nothing. A subagent the provider runs is the provider's to stop, as the turn it runs in is
/// interrupted. Returns where it took effect in the child stopped here, if any; the parent's change is its caller's.
pub(crate) fn cancel(daemon: &Daemon, parent: &Thread, task: &Task) -> At {
    if task.is_native() {
        return At::default();
    }
    if task.machine.is_some() {
        if let Some(parent) = daemon.thread(parent.id()) {
            remote::cancel(daemon.machines.clone(), parent, task, None);
        }
        return At::default();
    }
    parent.tasks().dispose(task.id);
    match daemon.thread(task.child).filter(|_| task.ended.is_none()) {
        Some(child) => {
            // Before its turn is interrupted, so that the next message is not given to its agent as the turn ends.
            child.withdraw_waiting();
            stop(daemon, &child)
        }
        None => At::default(),
    }
}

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

pub(crate) fn resume(
    store: &Store,
    machines: &Arc<Machines>,
    threads: &[Arc<Thread>],
    models: &dyn Fn(String) -> ListFuture,
) {
    for parent in threads {
        crate::subagents::cut_short(parent);
        for task in &parent.tasks().unended() {
            if task.machine.is_some() {
                tokio::spawn(remote::follow(machines.clone(), store.clone(), parent.clone(), task.id));
                continue;
            }
            match threads.iter().find(|thread| thread.id() == task.child) {
                Some(child) => {
                    let models = models(task.agent.clone());
                    tokio::spawn(follow(store.clone(), parent.clone(), child.clone(), task.id, models));
                }
                None => {
                    parent.tasks().end_unmade(task.id, inline(STOPPED_BEFORE_STARTING.to_owned()));
                }
            }
        }
    }
}

/// The child can report a wait even when the parent's client cannot open that machine.
/// Remember what we sent so streaming a reply doesn't take the parent's lock on every token.
#[derive(Default)]
struct Progress {
    line: Option<String>,
    active: bool,
}

impl Progress {
    fn show(&mut self, parent: &Thread, task: u32, child: &ThreadOutline) {
        let active = child.active_work.unwrap_or(matches!(child.state, ThreadState::Working | ThreadState::Waiting));
        let line = match child.state {
            ThreadState::Asking => "Waiting for input".to_owned(),
            ThreadState::Waiting => child.waiting_on.clone().unwrap_or_else(|| "Waiting for another thread".to_owned()),
            _ if self.active == active && matches!(self.line.as_deref(), None | Some("Working")) => return,
            _ => "Working".to_owned(),
        };
        if self.line.as_ref() != Some(&line) || self.active != active {
            self.line = Some(line.clone());
            self.active = active;
            parent.tasks().progress(task, line, active);
        }
    }
}

/// Tells the parent's agent of each question a task's child asks with its provider's question tool, once, so that
/// a child that asks is not left waiting for the user to notice, and takes back what it told once the question closes.
/// What was told is remembered here, as [`Progress`] remembers its line, and for the same reason. A permission request
/// stays the user's to answer.
#[derive(Default)]
struct Questions {
    /// The newest question the parent was given. An item is numbered after every item that started before it, so
    /// each question numbered after this one is new.
    told: Option<ItemId>,
    /// Each question told that was open when last looked at, with the parent's message that told it.
    open: Vec<(ItemId, ItemId)>,
}

impl Questions {
    fn tell(&mut self, parent: &Thread, task: u32, child: &ThreadOutline) {
        let asked = child.asks.iter().filter(|item| item.kind == ItemKind::Question).map(|item| item.id);
        let asked: Vec<ItemId> = asked.collect();
        for (_, wake) in self.open.extract_if(.., |(question, _)| !asked.contains(question)) {
            parent.tasks().asks_no_more(wake);
        }
        let told = self.told;
        for question in asked.into_iter().filter(|question| told.is_none_or(|told| told.0 < question.0)) {
            self.open.extend(parent.tasks().asks(task, question).map(|wake| (question, wake)));
            self.told = Some(question);
        }
    }
}

async fn follow(store: Store, parent: Arc<Thread>, child: Arc<Thread>, task: u32, models: ListFuture) {
    let held = parent.tasks().get(task);
    let message = held.as_ref().and_then(|task| task.child_message);
    let requested = held.and_then(|task| task.selection?.model);
    let (mut progress, mut questions) = (Progress::default(), Questions::default());
    let settled = async {
        let mut feed = TaskFeed::of(child, message, None).ok()?;
        loop {
            match feed.next().await {
                Streamed::Item((_, outline)) => {
                    progress.show(&parent, task, &outline);
                    questions.tell(&parent, task, &outline);
                }
                Streamed::End(Ended::Completed(outcome)) => return Some(outcome),
                Streamed::End(_) => return None,
            }
        }
    };
    let (status, text) = match settled.await {
        Some(outcome) => result(outcome, requested.as_deref(), async { Some(models.await) }).await,
        None => deleted(),
    };
    let result = kept(&store, parent.id(), text).await;
    parent.tasks().end(task, status, result);
}

fn deleted() -> (TaskStatus, String) {
    (TaskStatus::Cancelled, "The child thread was deleted before its task ended.".to_owned())
}

/// A task's part of its child's conversation: the message it began with, as [`Task::child_message`] names it, and all
/// that follows, so that a task is never given what its child said for an earlier one. The whole of it for a task that
/// names none. `None` where the message never joined the conversation, which only stopping the child, or taking the
/// message back, before the agent took it up leaves so.
fn part(thread: &Snapshot, message: Option<SendId>) -> Option<&[Item]> {
    let Some(message) = message else { return Some(&thread.items) };
    let begins = thread.items.iter().position(|item| item.send_id == Some(message))?;
    Some(&thread.items[begins..])
}

fn replied(items: &[Item]) -> Option<String> {
    let reply = |item: &&Item| item.kind == ItemKind::AssistantText && !item.text.trim().is_empty();
    items.iter().rev().find(reply).map(|item| item.text.clone())
}

/// What `child` last said in the task that began with `message`, however the task ended.
pub(crate) fn last_reply(child: &Thread, message: Option<SendId>) -> Option<String> {
    child.read(|thread| replied(part(thread, message)?)).flatten()
}

/// Read from the task's [`part`] of `thread` alone, which has settled. A program's stderr is told only to the child's
/// user, so a failure holding it is told as the program having stopped. `ended` is how a workflow's run last ended in
/// the thread, and the item that opened that run's turn.
fn outcome(thread: &Snapshot, message: Option<SendId>, ended: Option<(ItemId, workflows::RunEnd)>) -> TaskOutcome {
    let interrupted = || "Child task ended with status interrupted.".to_owned();
    let Some(items) = part(thread, message) else {
        return TaskOutcome { status: TaskStatus::Interrupted, text: interrupted(), ran: None };
    };
    let opens = |item: &Item| matches!(item.kind, ItemKind::UserMessage | ItemKind::Wake);
    let last_turn = &items[items.iter().rposition(opens).unwrap_or(0)..];
    let (status, text) = match items.last() {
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
        // Of a task that names no message: its agent never began where the setup it waited for comes last, which only
        // stopping it leaves so; one that failed fails the turn after it.
        Some(last) if matches!(last.kind, ItemKind::Interruption | ItemKind::Setup) => {
            (TaskStatus::Interrupted, replied(items).unwrap_or_else(interrupted))
        }
        _ => {
            let of_this =
                |(turn, _): &(ItemId, workflows::RunEnd)| items.first().is_some_and(|first| turn.0 >= first.id.0);
            let text = ended.filter(of_this).and_then(|(_, ended)| match ended.told() {
                None if ended.result.is_some() => Some("The workflow returned an empty text.".to_owned()),
                told => told,
            });
            let text = text.or_else(|| replied(items));
            (
                TaskStatus::Completed,
                text.unwrap_or_else(|| "Child task completed without an assistant result.".to_owned()),
            )
        }
    };
    TaskOutcome { status, text, ran: thread.settings.model.as_deref().map(str::to_owned) }
}

/// What the parent's agent is told of the task. A provider that lists `requested` under a name of its own runs what
/// that name stands for, which counts as the model asked for; `listing` is awaited only where the two differ.
async fn result(
    TaskOutcome { status, text, ran }: TaskOutcome,
    requested: Option<&str>,
    listing: impl Future<Output = Option<ModelList>>,
) -> (TaskStatus, String) {
    let (Some(requested), Some(ran)) = (requested, ran.as_deref()) else { return (status, text) };
    let asked_for = requested == ran
        || matches!(listing.await, Some(ModelList::Listed { resolved, .. })
            if resolved.get(requested).is_some_and(|stands_for| stands_for.iter().any(|id| id == ran)));
    match asked_for {
        true => (status, text),
        false => (status, format!("Requested model {requested}; the provider reported running {ran}.\n\n{text}")),
    }
}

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

const MEDIA_TYPE: &str = "text/markdown";

/// The id a start or a message is sent under where it has to be the same each time it is sent: made from `name`, which
/// says what it is of.
pub(crate) fn send_id_of(name: &str) -> SendId {
    let hash = Sha256::digest(name);
    let digits: String = hash.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    digits.parse().expect("sixteen bytes are 32 hexadecimal digits")
}

pub(crate) fn inline(text: String) -> Attachment {
    Attachment::Inline { media_type: MEDIA_TYPE.to_owned(), text }
}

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

pub(crate) fn wake_text(tasks: &[&Task]) -> String {
    let mut left = WAKE_BUDGET;
    let told: Vec<String> = tasks
        .iter()
        .map(|task| {
            let status = task.ended.as_ref().map_or("ended", |ended| status_name(ended.status));
            let place = place(task);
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

/// Where a task's child is, as its parent's agent is told.
fn place(task: &Task) -> String {
    match &task.machine {
        Some(machine) => format!("thread {} on {machine}", task.child.0),
        None => format!("child thread {}", task.child.0),
    }
}

/// What the parent's agent is told of `question`, which the child of `task` asks. A child on another machine is named
/// with that machine, which `pending_request` needs to reach it.
pub(crate) fn question_text(task: &Task, question: ItemId) -> String {
    let (id, title, child, question) = (task.id, &task.title, task.child.0, question.0);
    let (place, machine) = (place(task), task.machine.as_ref().map(|machine| format!("environmentId {machine:?}, ")));
    let machine = machine.unwrap_or_default();
    format!(
        "Delegated task {id} ({title}) in {place} has asked a question, and its work is stopped until the question is \
         answered. To see the question, call pending_request with action \"read\", {machine}threadId {child} and \
         requestId {question}. Where the task you gave it or what the user asked of you already settles the answer, \
         give it with the same arguments and action \"respond\". Where neither does, put the question to the user \
         first, then respond with their answer. A request that is no longer pending was answered or dismissed, and \
         needs nothing more from you."
    )
}

/// Also returns once the child asks the user something. Says whether the task ended.
pub(crate) async fn wait(parent: &Thread, child: Option<&Arc<Thread>>, task: u32, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut parent_events = parent.events();
    let mut child_events = child.and_then(|child| child.events());
    loop {
        if parent.tasks().get(task).is_some_and(|task| task.ended.is_some()) {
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

/// Never returns if there are none.
async fn changed(events: &mut Option<Changes>) -> Result<(), RecvError> {
    match events {
        Some(events) => events.recv().await.map(|_| ()),
        None => std::future::pending().await,
    }
}

pub(crate) fn mode_name(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ApprovalRequired => "approval-required",
        RuntimeMode::AutoAcceptEdits => "auto-accept-edits",
        RuntimeMode::Auto => "auto",
        RuntimeMode::FullAccess => "full-access",
    }
}

pub(crate) fn status_name(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Completed => "completed",
        TaskStatus::Failed => "failed",
        TaskStatus::Cancelled => "cancelled",
        TaskStatus::Interrupted => "interrupted",
    }
}
