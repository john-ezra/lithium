//! Subagents an agent's provider runs by itself, as Claude runs those its Agent tool starts, shown as T3 Code shows
//! them: each is a task of the thread whose agent started it, as a delegated task is, whose child thread shows what
//! the subagent does and takes no messages. The provider runs the subagent and tells its agent of it, and the agent
//! tells the daemon, through [`Subagents`], which a turn hands it: the subagent's start, what it does, and how it
//! ended. A subagent a subagent starts is, as its provider shows it, either another task of the same thread, whose
//! session runs them both, as Claude's are, or a task of the child of the subagent that started it, as Codex's are.
//!
//! What an agent says of its subagents reaches the daemon in the order said, which [`run`] keeps: it records each
//! task, makes its child, and hands the child what the subagent does, through a [`Relay`], the child's agent, which
//! shows it as the child's turns. A task ends as the provider says, and its end is delivered then, since the agent
//! heard it from its provider, unless the agent says its provider leaves it unread, when the daemon tells the agent of
//! it as it tells of a delegated task's. A subagent its agent stops telling of before it ends, as when the
//! provider's program stops, ends failed, and so does one a daemon that stops leaves running, as every turn left
//! running does.
//!
//! The user may stop a subagent that runs, as T3 Code's Stop subagent does, where its provider offers a way to, with
//! [`Started::stops`]: [`Natives::stop`] asks the provider, and the subagent is stopped once the provider says it
//! ended, which ends its task as any end does.

use crate::agent::{Agent, Given, OpenItem, Start, Turn, TurnFailed, TurnFuture};
use crate::daemon::Daemon;
use crate::delegation;
use crate::thread::{Begun, Record, Sent, Thread};
use lithium_protocol::{ItemId, ItemKind, Options, Selection, SendId, Task, TaskStatus, ThreadId};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Where what agents say of their subagents goes: to [`run`], or nowhere, as for a thread no daemon serves.
#[derive(Clone)]
pub(crate) struct Natives(Option<mpsc::UnboundedSender<Said>>);

impl Natives {
    /// Where what is said goes nowhere.
    pub(crate) fn none() -> Self {
        Self(None)
    }

    /// Where what is said goes to the receiver returned, which [`run`] reads.
    pub(crate) fn channel() -> (Self, mpsc::UnboundedReceiver<Said>) {
        let (said, heard) = mpsc::unbounded_channel();
        (Self(Some(said)), heard)
    }

    fn say(&self, said: Said) {
        if let Some(sender) = &self.0 {
            // Fails only once the daemon has stopped serving, when nothing is shown any more.
            let _ = sender.send(said);
        }
    }

    /// Stops the subagent that runs as the task `task` of the thread `parent`, as T3 Code's Stop subagent does: its
    /// provider is asked to, and this returns once the provider says it ended, which ends the task, cancelled where it
    /// stopped. A task that has ended is left as it is. The error says, for the user, why it was not stopped: the
    /// session that runs it is no longer live, its provider offers no way to stop it, or the provider did not say it
    /// ended within [`STOP_WITHIN`], as T3 Code waits for it.
    pub(crate) async fn stop(&self, parent: ThreadId, task: u32) -> Result<(), String> {
        let (said, stopped) = oneshot::channel();
        let asked = self.0.as_ref().is_some_and(|sender| sender.send(Said::Stop { parent, task, said }).is_ok());
        if !asked {
            return Err(NOT_LIVE.to_owned());
        }
        match tokio::time::timeout(STOP_WITHIN, stopped).await {
            Ok(Ok(stopped)) => stopped,
            Ok(Err(_)) => Err(NOT_LIVE.to_owned()),
            Err(_) => Err(NOT_CONFIRMED.to_owned()),
        }
    }
}

/// How long a stop waits for the subagent's provider to say it ended, as T3 Code waits.
const STOP_WITHIN: Duration = Duration::from_secs(2);

/// Why a subagent is not stopped whose session no longer runs, as T3 Code says it, though its task has yet to end.
const NOT_LIVE: &str = "The session that ran this subagent is no longer running, so nothing can stop it now.";

/// Why a subagent is not stopped whose provider offers no way to stop it.
const CANNOT_STOP: &str = "This subagent's provider offers no way to stop it.";

/// Why a subagent may not have stopped whose provider did not say it ended in time, as T3 Code says it.
const NOT_CONFIRMED: &str = "The subagent's provider did not confirm it stopped.";

/// Where an agent's provider is asked to stop a subagent it runs, named by the provider's own name for it, which goes
/// to the session that runs it for as long as that session is live.
pub type Stops = mpsc::UnboundedSender<String>;

/// What an agent says of a subagent, which [`Subagent::key`] names.
pub(crate) enum Said {
    Started {
        at: Place,
        key: u64,
        started: Started,
    },
    Resumed {
        key: u64,
        at: Place,
        call: String,
        prompt: String,
    },
    Progressed {
        key: u64,
        progress: String,
    },
    RanOn {
        key: u64,
        model: String,
    },
    Shown {
        key: u64,
        step: Step,
    },
    Ended {
        key: u64,
        status: TaskStatus,
        result: String,
        unread: bool,
    },
    /// The agent tells of the subagent no more.
    Gone {
        key: u64,
    },
    /// The user asks to stop the subagent that runs as the task `task` of the thread `parent`, as [`Natives::stop`]
    /// says, which hears from `said` that it ended, or why it was not stopped.
    Stop {
        parent: ThreadId,
        task: u32,
        said: oneshot::Sender<Result<(), String>>,
    },
}

/// Where a subagent's task shows: in a thread, after the item named, or in the child of the subagent the key names,
/// after what that child shows by the time it is told of, which only [`run`] can know, as it relays what the child
/// shows.
pub(crate) enum Place {
    Thread { id: ThreadId, after: Option<ItemId> },
    Within(u64),
}

/// A subagent the agent's provider has started.
pub struct Started {
    /// What the agent's provider named the call that started it, by which the call is answered once.
    pub call: String,
    /// The provider's own name for the subagent.
    pub native: String,
    pub title: String,
    /// What the subagent was asked to do, which its child shows as its first message.
    pub prompt: String,
    /// The model it was asked to run on, by the provider's id for it, or else the thread's.
    pub model: Option<String>,
    /// Where its provider is asked to stop it, if the provider offers a way to.
    pub stops: Option<Stops>,
}

/// How the agent of a thread tells the daemon of the subagents its provider runs, as a turn of the thread hands it.
#[derive(Clone)]
pub struct Subagents {
    record: Arc<Record>,
}

/// The numbers subagents are told apart by, across every thread.
static KEYS: AtomicU64 = AtomicU64::new(0);

impl Subagents {
    pub(crate) fn of(record: Arc<Record>) -> Self {
        Self { record }
    }

    /// Tells of a subagent that `started`, which shows after the thread's latest item as it stands now.
    pub fn start(&self, started: Started) -> Subagent {
        told(&self.record, None, started)
    }
}

/// Tells of a subagent that `started`, a task of the thread `record` keeps, or else of the child of the subagent
/// `within` names, showing after what it shows now.
fn told(record: &Arc<Record>, within: Option<u64>, started: Started) -> Subagent {
    let subagent = Subagent { key: KEYS.fetch_add(1, Ordering::Relaxed), record: record.clone(), within };
    subagent.say(Said::Started { at: subagent.place(), key: subagent.key, started });
    subagent
}

/// A subagent the agent's provider runs, until the agent drops it, which says the agent tells of it no more.
pub struct Subagent {
    key: u64,
    record: Arc<Record>,
    /// The subagent in whose child this one's task shows, if a subagent started it and its provider shows it there.
    within: Option<u64>,
}

impl Subagent {
    fn say(&self, said: Said) {
        self.record.natives().say(said);
    }

    /// Where the subagent's task shows, were it to start now.
    fn place(&self) -> Place {
        match self.within {
            Some(within) => Place::Within(within),
            None => Place::Thread { id: self.record.id(), after: self.record.latest_item() },
        }
    }

    /// Tells of a subagent this one started, `started`, whose task shows in this one's child, after what it shows now.
    pub fn start(&self, started: Started) -> Subagent {
        told(&self.record, Some(self.key), started)
    }

    /// Shows `step` of what the subagent does in its child.
    pub fn show(&self, step: Step) {
        self.say(Said::Shown { key: self.key, step });
    }

    /// The subagent says what it is doing now.
    pub fn progress(&self, progress: String) {
        self.say(Said::Progressed { key: self.key, progress });
    }

    /// The subagent runs on the model its provider names `model`, as its replies report it.
    pub fn ran_on(&self, model: String) {
        self.say(Said::RanOn { key: self.key, model });
    }

    /// The subagent ended as `status` says, coming to `result`, which its child shows, a failure's as why. Where its
    /// provider leaves its end `unread` by the agent, the agent is told of it as of a delegated task's.
    pub fn end(&self, status: TaskStatus, result: String, unread: bool) {
        self.say(Said::Ended { key: self.key, status, result, unread });
    }

    /// The subagent, which ended, runs again, by the call `call`, asked to do `prompt`, which its child shows as a
    /// message of its own, as a new task where its first showed, after what shows there now.
    pub fn resume(&self, call: String, prompt: String) {
        self.say(Said::Resumed { key: self.key, at: self.place(), call, prompt });
    }
}

impl Drop for Subagent {
    fn drop(&mut self) {
        self.say(Said::Gone { key: self.key });
    }
}

/// A change to what a subagent's child shows, as the changes to a turn are made, its items named by the agent's own
/// numbers for them.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Start { item: u64, kind: ItemKind, text: String },
    Append { item: u64, text: String },
    Input { item: u64, given: Given },
    Attach { item: u64, media_type: String, content: Vec<u8> },
    Complete { item: u64 },
    Fail { item: u64 },
}

/// What a child's relay hands its turn.
enum Relayed {
    Step(Step),
    /// The subagent runs on what this says, as its provider reports.
    Selected(Selection),
    /// The subagent's run ended as the status says, coming to the result given, which says why where it failed.
    End(TaskStatus, String),
    /// Asks for the child's latest item once every step before this one shows.
    Mark(oneshot::Sender<Option<ItemId>>),
}

/// What a subagent's child says where the subagent was stopped, by its agent or by whoever else could.
const STOPPED: &str = "This subagent was stopped before it finished.";

/// Why a subagent's child shows no more of it: what ran it has stopped.
const GONE: &str = "The program that ran this subagent stopped before it finished.";

/// The task of a subagent whose agent stopped telling of it before it ended.
const GONE_RESULT: &str = "The subagent's provider stopped telling of it before it finished.";

/// The agent of a subagent's child, which shows as its turns what the subagent does, as [`run`] relays it.
pub(crate) struct Relay {
    relayed: Option<mpsc::UnboundedReceiver<Relayed>>,
}

impl Relay {
    /// The relay of a child no subagent runs any more, as one a daemon finds on starting: it has nothing to show.
    pub(crate) fn closed() -> Self {
        Self { relayed: None }
    }
}

impl Agent for Relay {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let Some(relayed) = &mut self.relayed else { return Err(TurnFailed(GONE.to_owned())) };
            // The provider has the prompt already, and the child runs from now on what the subagent was asked to.
            turn.handing_over()?;
            turn.taken_up();
            let mut items: HashMap<u64, OpenItem> = HashMap::new();
            loop {
                let step = match relayed.recv().await {
                    Some(Relayed::Step(step)) => step,
                    Some(Relayed::Selected(selection)) => {
                        turn.select(selection);
                        continue;
                    }
                    Some(Relayed::End(status, result)) => return ended(turn, status, result),
                    Some(Relayed::Mark(latest)) => {
                        let _ = latest.send(turn.subagents().record.latest_item());
                        continue;
                    }
                    None => {
                        self.relayed = None;
                        return Err(TurnFailed(GONE.to_owned()));
                    }
                };
                match step {
                    Step::Start { item, kind, text } => drop(items.insert(item, turn.start_item(kind, &text))),
                    Step::Append { item, text } => {
                        if let Some(open) = items.get(&item) {
                            turn.append(open, &text);
                        }
                    }
                    Step::Input { item, given } => {
                        if let Some(open) = items.get(&item) {
                            turn.give_input(open, given).await;
                        }
                    }
                    Step::Attach { item, media_type, content } => {
                        if let Some(open) = items.get(&item)
                            && let Err(error) = turn.attach(open, &media_type, content).await
                        {
                            let missing = format!("The daemon could not keep this {media_type}: {error}");
                            let _ = turn.attach(open, "text/plain", missing.into_bytes()).await;
                        }
                    }
                    Step::Complete { item } => {
                        if let Some(open) = items.remove(&item) {
                            turn.complete(open);
                        }
                    }
                    Step::Fail { item } => {
                        if let Some(open) = items.remove(&item) {
                            turn.fail(open);
                        }
                    }
                }
            }
        })
    }
}

/// Ends the turn of a subagent's child that `turn` shows as the subagent ended, as `status` says, coming to `result`:
/// it fails where the subagent failed, for that reason, and where it was stopped, says so as an interrupted turn
/// does, so that the child shows how its subagent ended, as T3 Code's child does.
fn ended(turn: &mut Turn, status: TaskStatus, result: String) -> Result<(), TurnFailed> {
    match status {
        TaskStatus::Completed => {}
        TaskStatus::Failed => return Err(TurnFailed(result)),
        TaskStatus::Cancelled | TaskStatus::Interrupted => {
            let stopped = turn.start_item(ItemKind::Interruption, STOPPED);
            turn.complete(stopped);
        }
    }
    Ok(())
}

/// A subagent as [`run`] follows it: the thread whose task it is, the task it runs as now, its child, where what it
/// does goes, and how it is stopped.
struct Running {
    parent: Arc<Thread>,
    task: u32,
    child: Arc<Thread>,
    relaying: mpsc::UnboundedSender<Relayed>,
    /// Whether the child's relay shows what the subagent does now, or is to once its child takes up the message it
    /// was sent: from the subagent's start, or its resumption, until its end.
    showing: bool,
    /// The provider's own name for it.
    native: String,
    stops: Option<Stops>,
    /// The stops the user asked for that wait for it to end.
    stopping: Vec<oneshot::Sender<Result<(), String>>>,
}

impl Running {
    /// The child's latest item, once what has been relayed to it shows.
    async fn latest(&self) -> Option<ItemId> {
        if self.showing {
            let (mark, marked) = oneshot::channel();
            if self.relaying.send(Relayed::Mark(mark)).is_ok()
                && let Ok(latest) = marked.await
            {
                return latest;
            }
        }
        self.child.latest_item()
    }

    /// Tells each stop that waits for the subagent's end that it has ended.
    fn stopped(&mut self) {
        for said in self.stopping.drain(..) {
            let _ = said.send(Ok(()));
        }
    }
}

/// The thread a subagent's task shows in, by `at`, and the item it shows after.
async fn placed(daemon: &Daemon, running: &HashMap<u64, Running>, at: Place) -> Option<(Arc<Thread>, Option<ItemId>)> {
    match at {
        Place::Thread { id, after } => Some((daemon.thread(id)?, after)),
        Place::Within(key) => {
            let within = running.get(&key)?;
            Some((within.child.clone(), within.latest().await))
        }
    }
}

/// Does what agents say of their subagents, as `heard` brings it, in the order said, for as long as the daemon serves.
pub(crate) async fn run(daemon: Arc<Daemon>, mut heard: mpsc::UnboundedReceiver<Said>) {
    let mut running: HashMap<u64, Running> = HashMap::new();
    while let Some(said) = heard.recv().await {
        match said {
            Said::Started { at, key, started } => {
                let Some((parent, after)) = placed(&daemon, &running, at).await else { continue };
                if let Some(started) = start(&daemon, parent, after, started).await {
                    running.insert(key, started);
                }
            }
            Said::Resumed { key, at, call, prompt } => {
                if !running.contains_key(&key) {
                    continue;
                }
                let after = placed(&daemon, &running, at).await.and_then(|(_, after)| after);
                if let Some(running) = running.get_mut(&key) {
                    running.showing |= resume(running, after, call, prompt);
                }
            }
            Said::Progressed { key, progress } => {
                if let Some(Running { parent, task, .. }) = running.get(&key) {
                    parent.progress(*task, progress);
                }
            }
            Said::RanOn { key, model } => {
                if let Some(Running { parent, task, relaying, .. }) = running.get(&key) {
                    ran_on(&daemon, parent, *task, relaying, model);
                }
            }
            Said::Shown { key, step } => {
                if let Some(running) = running.get(&key) {
                    let _ = running.relaying.send(Relayed::Step(step));
                }
            }
            Said::Ended { key, status, result, unread } => {
                if let Some(subagent) = running.get_mut(&key) {
                    let Running { parent, task, relaying, showing, .. } = subagent;
                    let kept = delegation::kept(daemon.store(), parent.id(), result.clone()).await;
                    match unread {
                        true => parent.end_unread(*task, status, kept),
                        false => parent.end_task(*task, status, kept),
                    }
                    let _ = relaying.send(Relayed::End(status, result));
                    *showing = false;
                    subagent.stopped();
                }
            }
            // Its relay's turn, if one runs, fails as the relay closes.
            Said::Gone { key } => {
                if let Some(mut subagent) = running.remove(&key) {
                    let failed = delegation::inline(GONE_RESULT.to_owned());
                    subagent.parent.end_task(subagent.task, TaskStatus::Failed, failed);
                    subagent.stopped();
                }
            }
            Said::Stop { parent, task, said } => {
                let subagent =
                    running.values_mut().find(|running| running.parent.id() == parent && running.task == task);
                let ended =
                    daemon.thread(parent).and_then(|parent| parent.task(task)).is_none_or(|task| task.ended.is_some());
                let answer = match subagent {
                    _ if ended => Ok(()),
                    // No session this daemon runs tells of it.
                    None => Err(NOT_LIVE),
                    Some(Running { stops: None, .. }) => Err(CANNOT_STOP),
                    Some(Running { stops: Some(stops), native, stopping, .. }) => match stops.send(native.clone()) {
                        Ok(()) => {
                            stopping.push(said);
                            continue;
                        }
                        // Its session has ended, which the agent is about to say.
                        Err(_) => Err(NOT_LIVE),
                    },
                };
                let _ = said.send(answer.map_err(str::to_owned));
            }
        }
    }
}

/// Records the task of the subagent that `started` in `parent`, showing after the item `after`, and makes its child,
/// waiting on its prompt; or ends the task failed, saying why, where the child cannot be made.
async fn start(daemon: &Daemon, parent: Arc<Thread>, after: Option<ItemId>, started: Started) -> Option<Running> {
    let Started { call, native, title, prompt, model, stops } = started;
    let (agent, _) = parent.runs_on();
    let held = parent.selection();
    // As T3 Code, the model asked for, or else the thread's, with the options chosen for it.
    let selection = held.map(|held| match model {
        Some(id) => Selection { model: Some(daemon.reported_model(&agent, id)), options: Options::new(), ..held },
        None => held,
    });
    let child = match daemon.store().reserve() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("lithiumd: a subagent of thread {} was not shown: {error}", parent.id().0);
            return None;
        }
    };
    let title = delegation::title(Some(&title), &prompt);
    let begun = parent.start_task(Some(&call), &[], |id, _| Task {
        id,
        child,
        machine: None,
        title,
        agent,
        selection,
        request: Some(call.clone()),
        after,
        ended: None,
        delivered: None,
        native: Some(native.clone()),
        progress: None,
        started: None,
        call: None,
    });
    let task = match begun {
        Ok(Begun::New(task)) => task,
        // The provider told of the call's subagent before, which shows already.
        Ok(Begun::Again(_)) => return None,
        Err(why) => {
            eprintln!("lithiumd: a subagent of thread {} was not kept: {why}", parent.id().0);
            return None;
        }
    };
    let (relaying, relayed) = mpsc::unbounded_channel();
    let relay = Relay { relayed: Some(relayed) };
    match daemon.start_subagent(&parent, &task, prompt, relay).await {
        Ok(child) => {
            let stopping = Vec::new();
            Some(Running { parent, task: task.id, child, relaying, showing: true, native, stops, stopping })
        }
        Err(why) => {
            eprintln!("lithiumd: the child thread of a subagent of thread {} was not started", parent.id().0);
            let why = format!("The subagent's child thread could not be started: {why}");
            parent.end_task(task.id, TaskStatus::Failed, delegation::inline(why));
            None
        }
    }
}

/// Has the task `task` of `parent`, while it runs, and its child, through `relaying`, run on the model the subagent's
/// provider reports by the id `model`, where that is not the one held, as T3 Code refines a subagent's model from what
/// its replies report: one asked for none runs on its parent's, which may be the provider's default, whose model this
/// names. The child takes it in its turn, after the message that turn hands over, which would run on the one asked.
fn ran_on(daemon: &Daemon, parent: &Thread, task: u32, relaying: &mpsc::UnboundedSender<Relayed>, model: String) {
    let Some(task) = parent.task(task).filter(|task| task.ended.is_none()) else { return };
    let Some(held) = task.selection else { return };
    let model = daemon.reported_model(&task.agent, model);
    if held.model.as_ref().is_some_and(|held| held.id == model.id) {
        return;
    }
    let selection = Selection { model: Some(model), options: Options::new(), ..held };
    parent.select_task(task.id, selection.clone());
    let _ = relaying.send(Relayed::Selected(selection));
}

/// Runs the subagent `running` follows again, as a new task of its parent's by the call `call`, showing after the item
/// `after`, whose child, the same, is given `prompt` as a message of its own; returns whether it was given it.
fn resume(running: &mut Running, after: Option<ItemId>, call: String, prompt: String) -> bool {
    let Running { parent, task, child, .. } = running;
    let Some(ended) = parent.task(*task).filter(|task| task.ended.is_some()) else { return false };
    let begun = parent.start_task(Some(&call), &[], |id, _| Task {
        id,
        request: Some(call.clone()),
        after,
        ended: None,
        delivered: None,
        progress: None,
        ..ended
    });
    let resumed = match begun {
        Ok(Begun::New(resumed)) => resumed,
        Ok(Begun::Again(_)) => return false,
        Err(why) => {
            eprintln!("lithiumd: a subagent of thread {} was not kept as it ran again: {why}", parent.id().0);
            return false;
        }
    };
    *task = resumed.id;
    let Ok(send_id) = SendId::new() else { return false };
    let sent = Sent { text: prompt, send_id, selection: None, steer: None, attachments: Vec::new(), unattended: true };
    if let Err(why) = child.send(sent) {
        eprintln!("lithiumd: a subagent's child thread {} was not given its message: {why}", child.id().0);
        return false;
    }
    true
}
