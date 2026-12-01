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
//! provider's program stops, ends failed. One a daemon that stops leaves running is cancelled as the daemon starts
//! again, as T3 Code cancels it, since no provider's program outlives the daemon, and the agent is told so, as of a
//! delegated task's end, with the subagent's own name for its provider, by which the agent can run it again.
//!
//! A subagent the thread ran before may run again though no session of its provider's tells of it now, as when Claude
//! sends a message to one after its adapter was replaced, or the daemon started again: [`Subagents::launched`] finds
//! it in the thread's record, by its provider's name for it, and [`Subagents::revive`] runs it again as a new task
//! whose child is the one it had, as T3 Code finds it in its own record and runs it again in the same child.
//!
//! The user may stop a subagent that runs, as T3 Code's Stop subagent does, where its provider offers a way to, with
//! [`Started::stops`]: [`Natives::stop`] asks the provider, and the subagent is stopped once the provider says it
//! ended, which ends its task as any end does.

use crate::agent::{Agent, Given, OpenItem, Start, Turn, TurnFailed, TurnFuture};
use crate::daemon::Daemon;
use crate::delegation;
use crate::thread::{Begun, Record, Sent, Thread};
use lithium_protocol::{ItemId, ItemKind, Options, Selection, SendId, Task, TaskStatus, ThreadId};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Where what agents say of their subagents goes: to [`run`], or nowhere, as for a thread no daemon serves; and what
/// [`run`] has for each subagent's child to show, a feed for each run of its subagent that no relay showed before, in
/// order, until the child's [`Relay`] takes it.
#[derive(Clone)]
pub(crate) struct Natives {
    said: Option<mpsc::UnboundedSender<Said>>,
    feeds: Arc<Mutex<HashMap<ThreadId, VecDeque<mpsc::UnboundedReceiver<Relayed>>>>>,
}

impl Natives {
    /// Where what is said goes nowhere.
    pub(crate) fn none() -> Self {
        Self { said: None, feeds: Arc::default() }
    }

    /// Where what is said goes to the receiver returned, which [`run`] reads.
    pub(crate) fn channel() -> (Self, mpsc::UnboundedReceiver<Said>) {
        let (said, heard) = mpsc::unbounded_channel();
        (Self { said: Some(said), feeds: Arc::default() }, heard)
    }

    fn say(&self, said: Said) {
        if let Some(sender) = &self.said {
            // Fails only once the daemon has stopped serving, when nothing is shown any more.
            let _ = sender.send(said);
        }
    }

    /// Leaves `feed` for the child `child`'s relay to show once it has shown what was left for it before.
    fn feed(&self, child: ThreadId, feed: mpsc::UnboundedReceiver<Relayed>) {
        self.feeds.lock().expect("the feeds are consistent").entry(child).or_default().push_back(feed);
    }

    /// The first of what was left for the child `child`'s relay to show and it has yet to take, if anything was.
    fn fed(&self, child: ThreadId) -> Option<mpsc::UnboundedReceiver<Relayed>> {
        let mut feeds = self.feeds.lock().expect("the feeds are consistent");
        let left = feeds.get_mut(&child)?;
        let first = left.pop_front();
        if left.is_empty() {
            feeds.remove(&child);
        }
        first
    }

    /// Stops the subagent that runs as the task `task` of the thread `parent`, as T3 Code's Stop subagent does: its
    /// provider is asked to, and this returns once the provider says it ended, which ends the task, cancelled where it
    /// stopped. A task that has ended is left as it is. The error says, for the user, why it was not stopped: the
    /// session that runs it is no longer live, its provider offers no way to stop it, or the provider did not say it
    /// ended within [`STOP_WITHIN`], as T3 Code waits for it.
    pub(crate) async fn stop(&self, parent: ThreadId, task: u32) -> Result<(), String> {
        let (said, stopped) = oneshot::channel();
        let asked = self.said.as_ref().is_some_and(|sender| sender.send(Said::Stop { parent, task, said }).is_ok());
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
    /// A subagent the thread ran before, which no session told of until now, runs again, as [`Subagents::revive`]
    /// says.
    Revived {
        key: u64,
        at: Place,
        native: String,
        call: String,
        prompt: String,
        stops: Option<Stops>,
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

    /// The call that first started the subagent its provider names `native`, if the thread ran it before, as the
    /// thread's record keeps it.
    pub fn launched(&self, native: &str) -> Option<String> {
        self.record.runs_of(native).into_iter().next().and_then(|first| first.request)
    }

    /// Tells of the subagent its provider names `native`, which the thread ran before, as [`Self::launched`] finds,
    /// and which runs again by the call `call`, asked to do `prompt`, though no session told of it until now: it runs
    /// as a new task, showing after the thread's latest item as it stands now, in the child it had, which shows
    /// `prompt` as a message of its own, as [`Subagent::resume`] says; and `stops` asks its provider to stop it.
    pub fn revive(&self, native: String, call: String, prompt: String, stops: Option<Stops>) -> Subagent {
        let subagent =
            Subagent { key: KEYS.fetch_add(1, Ordering::Relaxed), record: self.record.clone(), within: None };
        let at = subagent.place();
        subagent.say(Said::Revived { key: subagent.key, at, native, call, prompt, stops });
        subagent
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

/// What a subagent's child says where a daemon that stopped left it running.
pub(crate) const CUT_SHORT: &str = "The daemon stopped before this subagent finished.";

/// The agent of a subagent's child, which shows as its turns what the subagent does, as [`run`] relays it, from what
/// [`run`] leaves for it each time its subagent starts or runs again with no relay that shows it.
#[derive(Default)]
pub(crate) struct Relay {
    relayed: Option<mpsc::UnboundedReceiver<Relayed>>,
}

impl Agent for Relay {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            // What it showed before is spent once its subagent's session no longer tells of it, as when that ended.
            let spent = self.relayed.as_ref().is_none_or(|relayed| relayed.is_closed() && relayed.is_empty());
            if spent && let Some(fed) = turn.subagents().record.natives().fed(turn.thread()) {
                self.relayed = Some(fed);
            }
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
                    // A feed that closes with nothing said was either outrun by a later session's, which takes over
                    // once the first's last steps are shown, or closed as the daemon stops serving, and then the turn
                    // is left running, so that the daemon, starting again, says it cut the subagent short.
                    None => match turn.subagents().record.natives().fed(turn.thread()) {
                        Some(fed) => {
                            *relayed = fed;
                            continue;
                        }
                        None => return std::future::pending().await,
                    },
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
            Said::Revived { key, at, native, call, prompt, stops } => {
                let Some((parent, after)) = placed(&daemon, &running, at).await else { continue };
                if let Some(revived) = revive(&daemon, parent, after, native, call, prompt, stops) {
                    running.insert(key, revived);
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
            // A relay showing it is told, since its feed closing says only that the daemon stops.
            Said::Gone { key } => {
                if let Some(mut subagent) = running.remove(&key) {
                    if subagent.showing {
                        let _ = subagent.relaying.send(Relayed::End(TaskStatus::Failed, GONE.to_owned()));
                    }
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
    let begun = parent.start_task(Some(&call), |id, _| Task {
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
    daemon.natives().feed(task.child, relayed);
    match daemon.start_subagent(&parent, &task, prompt, Relay::default()).await {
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
    let Some(ended) = running.parent.task(running.task).filter(|task| task.ended.is_some()) else { return false };
    let Some(task) = again(&running.parent, ended, after, &call) else { return false };
    running.task = task;
    give(&running.child, prompt)
}

/// Runs again the subagent the agent's provider names `native`, which `parent` ran before and no session tells of now,
/// as a new task by the call `call`, showing after the item `after`, in the child its last run had, which is given
/// `prompt` as a message of its own and shows what the subagent does from then on; `stops` asks its provider to stop
/// it. There is none where the thread never ran it, or its child is gone.
fn revive(
    daemon: &Daemon,
    parent: Arc<Thread>,
    after: Option<ItemId>,
    native: String,
    call: String,
    prompt: String,
    stops: Option<Stops>,
) -> Option<Running> {
    let last = parent.runs_of(&native).pop()?;
    let child = daemon.thread(last.child)?;
    let task = again(&parent, last, after, &call)?;
    let (relaying, relayed) = mpsc::unbounded_channel();
    daemon.natives().feed(child.id(), relayed);
    let showing = give(&child, prompt);
    Some(Running { parent, task, child, relaying, showing, native, stops, stopping: Vec::new() })
}

/// Records in `parent` a new task of the subagent whose run `run` was, by the call `call`, showing after the item
/// `after`, and returns its number.
fn again(parent: &Thread, run: Task, after: Option<ItemId>, call: &str) -> Option<u32> {
    let begun = parent.start_task(Some(call), |id, _| Task {
        id,
        request: Some(call.to_owned()),
        after,
        ended: None,
        delivered: None,
        progress: None,
        ..run
    });
    match begun {
        Ok(Begun::New(task)) => Some(task.id),
        Ok(Begun::Again(_)) => None,
        Err(why) => {
            eprintln!("lithiumd: a subagent of thread {} was not kept as it ran again: {why}", parent.id().0);
            None
        }
    }
}

/// Gives a subagent's child `child` the message `prompt`, unattended, as its subagent was asked to do it; returns
/// whether it was given it.
fn give(child: &Thread, prompt: String) -> bool {
    let Ok(send_id) = SendId::new() else { return false };
    let sent = Sent { text: prompt, send_id, selection: None, steer: None, attachments: Vec::new(), unattended: true };
    if let Err(why) = child.send(sent) {
        eprintln!("lithiumd: a subagent's child thread {} was not given its message: {why}", child.id().0);
        return false;
    }
    true
}

/// Ends each task of `parent`'s whose subagent a daemon that stopped left running, as the daemon starts again, as T3
/// Code ends one: no provider's program outlives the daemon, so none will say it ended. Each is cancelled, and the
/// agent is told so in one message of the daemon's, with the subagent's own name for its provider, by which it may
/// run it again, as T3 Code tells it in the message that continues its thread; but for those of a subagent's child,
/// whose agent shows what its provider ran and is told nothing. A thread the user settled is told with the user's next
/// message, as T3 Code continues no settled thread.
pub(crate) fn cut_short(parent: &Thread) {
    let cut: Vec<_> = (parent.unended_tasks().into_iter())
        .filter_map(|task| {
            let native = task.native?;
            let why = format!(
                "The daemon restarted, and this subagent was cancelled before it finished. It will not report back on \
                 its own, so resume or restart it if you still need its result (id {native})."
            );
            Some((task.id, TaskStatus::Cancelled, delegation::inline(why)))
        })
        .collect();
    let told = !parent.delegated_from().is_some_and(|from| from.native);
    parent.cut_tasks(cut, told);
}
