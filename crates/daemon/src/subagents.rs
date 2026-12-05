//! What an agent says of its subagents must be done in the order said, which [`run`] keeps.

use crate::agent::{Agent, ItemInput, OpenItem, Turn, TurnFailed, TurnFuture, TurnStart};
use crate::daemon::Daemon;
use crate::delegation;
use crate::thread::{SentMessage, TaskStart, Thread, TurnRecord};
use lithium_protocol::{ItemId, ItemKind, Options, Selection, SendId, Task, TaskStatus, ThreadId};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

#[derive(Clone)]
pub(crate) struct Natives {
    said: Option<mpsc::UnboundedSender<SubagentEvent>>,
    feeds: Arc<Mutex<HashMap<ThreadId, VecDeque<mpsc::UnboundedReceiver<RelayMessage>>>>>,
}

impl Natives {
    pub(crate) fn none() -> Self {
        Self { said: None, feeds: Arc::default() }
    }

    pub(crate) fn channel() -> (Self, mpsc::UnboundedReceiver<SubagentEvent>) {
        let (said, heard) = mpsc::unbounded_channel();
        (Self { said: Some(said), feeds: Arc::default() }, heard)
    }

    fn say(&self, said: SubagentEvent) {
        if let Some(sender) = &self.said {
            // Fails only once the daemon has stopped serving, when nothing is shown any more.
            let _ = sender.send(said);
        }
    }

    fn feed(&self, child: ThreadId, feed: mpsc::UnboundedReceiver<RelayMessage>) {
        self.feeds.lock().expect("the feeds are consistent").entry(child).or_default().push_back(feed);
    }

    fn fed(&self, child: ThreadId) -> Option<mpsc::UnboundedReceiver<RelayMessage>> {
        let mut feeds = self.feeds.lock().expect("the feeds are consistent");
        let left = feeds.get_mut(&child)?;
        let first = left.pop_front();
        if left.is_empty() {
            feeds.remove(&child);
        }
        first
    }

    /// Returns once the provider says it ended. The error is in words for the user.
    pub(crate) async fn stop(&self, parent: ThreadId, task: u32) -> Result<(), String> {
        let (said, stopped) = oneshot::channel();
        let asked =
            self.said.as_ref().is_some_and(|sender| sender.send(SubagentEvent::Stop { parent, task, said }).is_ok());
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

const STOP_WITHIN: Duration = Duration::from_secs(2);

const NOT_LIVE: &str = "The session that ran this subagent is no longer running, so nothing can stop it now.";

const CANNOT_STOP: &str = "This subagent's provider offers no way to stop it.";

const NOT_CONFIRMED: &str = "The subagent's provider did not confirm it stopped.";

/// Carries the provider's own name for the subagent, and reaches its session only while that session is live.
pub type StopSender = mpsc::UnboundedSender<String>;

pub(crate) enum SubagentEvent {
    Started { at: Place, key: u64, started: NewSubagent },
    Resumed { key: u64, at: Place, call: String, prompt: String },
    Revived { key: u64, at: Place, native: String, call: String, prompt: String, stops: Option<StopSender> },
    Progressed { key: u64, progress: String },
    RanOn { key: u64, model: String },
    Shown { key: u64, step: Step },
    Ended { key: u64, status: TaskStatus, result: String, unread: bool },
    Gone { key: u64 },
    Stop { parent: ThreadId, task: u32, said: oneshot::Sender<Result<(), String>> },
}

/// A child's place is resolved by [`run`], since only it knows what that child shows by then.
pub(crate) enum Place {
    Thread { id: ThreadId, after: Option<ItemId> },
    Within(u64),
}

pub struct NewSubagent {
    pub call: String,
    pub native: String,
    pub title: String,
    pub prompt: String,
    /// The provider's id for it. `None` runs on the thread's.
    pub model: Option<String>,
    pub stops: Option<StopSender>,
}

#[derive(Clone)]
pub struct Subagents {
    record: TurnRecord,
}

/// Unique across every thread.
static KEYS: AtomicU64 = AtomicU64::new(0);

impl Subagents {
    pub(crate) fn of(record: TurnRecord) -> Self {
        Self { record }
    }

    pub fn start(&self, started: NewSubagent) -> Subagent {
        told(&self.record, None, started)
    }

    pub fn launched(&self, native: &str) -> Option<String> {
        self.record.runs_of(native).into_iter().next().and_then(|first| first.request)
    }

    pub fn revive(&self, native: String, call: String, prompt: String, stops: Option<StopSender>) -> Subagent {
        let subagent =
            Subagent { key: KEYS.fetch_add(1, Ordering::Relaxed), record: self.record.clone(), within: None };
        let at = subagent.place();
        subagent.say(SubagentEvent::Revived { key: subagent.key, at, native, call, prompt, stops });
        subagent
    }
}

fn told(record: &TurnRecord, within: Option<u64>, started: NewSubagent) -> Subagent {
    let subagent = Subagent { key: KEYS.fetch_add(1, Ordering::Relaxed), record: record.clone(), within };
    subagent.say(SubagentEvent::Started { at: subagent.place(), key: subagent.key, started });
    subagent
}

/// Dropping it says the agent tells of the subagent no more.
pub struct Subagent {
    key: u64,
    record: TurnRecord,
    within: Option<u64>,
}

impl Subagent {
    fn say(&self, said: SubagentEvent) {
        self.record.natives().say(said);
    }

    fn place(&self) -> Place {
        match self.within {
            Some(within) => Place::Within(within),
            None => Place::Thread { id: self.record.id(), after: self.record.latest_item() },
        }
    }

    pub fn start(&self, started: NewSubagent) -> Subagent {
        told(&self.record, Some(self.key), started)
    }

    pub fn show(&self, step: Step) {
        self.say(SubagentEvent::Shown { key: self.key, step });
    }

    pub fn progress(&self, progress: String) {
        self.say(SubagentEvent::Progressed { key: self.key, progress });
    }

    pub fn ran_on(&self, model: String) {
        self.say(SubagentEvent::RanOn { key: self.key, model });
    }

    /// Where its provider leaves its end `unread` by the agent, the agent is told of it as of a delegated task's.
    pub fn end(&self, status: TaskStatus, result: String, unread: bool) {
        self.say(SubagentEvent::Ended { key: self.key, status, result, unread });
    }

    pub fn resume(&self, call: String, prompt: String) {
        self.say(SubagentEvent::Resumed { key: self.key, at: self.place(), call, prompt });
    }
}

impl Drop for Subagent {
    fn drop(&mut self) {
        self.say(SubagentEvent::Gone { key: self.key });
    }
}

/// Items are named by the agent's own numbers for them.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Start { item: u64, kind: ItemKind, text: String },
    Append { item: u64, text: String },
    Input { item: u64, given: ItemInput },
    Attach { item: u64, media_type: String, content: Vec<u8> },
    Complete { item: u64 },
    Fail { item: u64 },
}

enum RelayMessage {
    Step(Step),
    Selected(Selection),
    End(TaskStatus, String),
    /// Answered once every step before it shows.
    Mark(oneshot::Sender<Option<ItemId>>),
}

const STOPPED: &str = "This subagent was stopped before it finished.";

const GONE: &str = "The program that ran this subagent stopped before it finished.";

const GONE_RESULT: &str = "The subagent's provider stopped telling of it before it finished.";

pub(crate) const CUT_SHORT: &str = "The daemon stopped before this subagent finished.";

#[derive(Default)]
pub(crate) struct Relay {
    relayed: Option<mpsc::UnboundedReceiver<RelayMessage>>,
}

impl Agent for Relay {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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
                    Some(RelayMessage::Step(step)) => step,
                    Some(RelayMessage::Selected(selection)) => {
                        turn.select(selection);
                        continue;
                    }
                    Some(RelayMessage::End(status, result)) => return ended(turn, status, result),
                    Some(RelayMessage::Mark(latest)) => {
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

struct LiveSubagent {
    parent: Arc<Thread>,
    task: u32,
    child: Arc<Thread>,
    relaying: mpsc::UnboundedSender<RelayMessage>,
    showing: bool,
    native: String,
    stops: Option<StopSender>,
    stopping: Vec<oneshot::Sender<Result<(), String>>>,
}

impl LiveSubagent {
    async fn latest(&self) -> Option<ItemId> {
        if self.showing {
            let (mark, marked) = oneshot::channel();
            if self.relaying.send(RelayMessage::Mark(mark)).is_ok()
                && let Ok(latest) = marked.await
            {
                return latest;
            }
        }
        self.child.latest_item()
    }

    fn stopped(&mut self) {
        for said in self.stopping.drain(..) {
            let _ = said.send(Ok(()));
        }
    }
}

async fn placed(
    daemon: &Daemon,
    running: &HashMap<u64, LiveSubagent>,
    at: Place,
) -> Option<(Arc<Thread>, Option<ItemId>)> {
    match at {
        Place::Thread { id, after } => Some((daemon.thread(id)?, after)),
        Place::Within(key) => {
            let within = running.get(&key)?;
            Some((within.child.clone(), within.latest().await))
        }
    }
}

pub(crate) async fn run(daemon: Arc<Daemon>, mut heard: mpsc::UnboundedReceiver<SubagentEvent>) {
    let mut running: HashMap<u64, LiveSubagent> = HashMap::new();
    while let Some(said) = heard.recv().await {
        match said {
            SubagentEvent::Started { at, key, started } => {
                let Some((parent, after)) = placed(&daemon, &running, at).await else { continue };
                if let Some(started) = start(&daemon, parent, after, started).await {
                    running.insert(key, started);
                }
            }
            SubagentEvent::Resumed { key, at, call, prompt } => {
                if !running.contains_key(&key) {
                    continue;
                }
                let after = placed(&daemon, &running, at).await.and_then(|(_, after)| after);
                if let Some(running) = running.get_mut(&key) {
                    running.showing |= resume(running, after, call, prompt);
                }
            }
            SubagentEvent::Revived { key, at, native, call, prompt, stops } => {
                let Some((parent, after)) = placed(&daemon, &running, at).await else { continue };
                if let Some(revived) = revive(&daemon, parent, after, native, call, prompt, stops) {
                    running.insert(key, revived);
                }
            }
            SubagentEvent::Progressed { key, progress } => {
                if let Some(LiveSubagent { parent, task, .. }) = running.get(&key) {
                    parent.tasks().progress(*task, progress);
                }
            }
            SubagentEvent::RanOn { key, model } => {
                if let Some(LiveSubagent { parent, task, relaying, .. }) = running.get(&key) {
                    ran_on(&daemon, parent, *task, relaying, model);
                }
            }
            SubagentEvent::Shown { key, step } => {
                if let Some(running) = running.get(&key) {
                    let _ = running.relaying.send(RelayMessage::Step(step));
                }
            }
            SubagentEvent::Ended { key, status, result, unread } => {
                if let Some(subagent) = running.get_mut(&key) {
                    let LiveSubagent { parent, task, relaying, showing, .. } = subagent;
                    let kept = delegation::kept(daemon.store(), parent.id(), result.clone()).await;
                    match unread {
                        true => parent.tasks().end_unread(*task, status, kept),
                        false => parent.tasks().end(*task, status, kept),
                    }
                    let _ = relaying.send(RelayMessage::End(status, result));
                    *showing = false;
                    subagent.stopped();
                }
            }
            // A relay showing it is told, since its feed closing says only that the daemon stops.
            SubagentEvent::Gone { key } => {
                if let Some(mut subagent) = running.remove(&key) {
                    if subagent.showing {
                        let _ = subagent.relaying.send(RelayMessage::End(TaskStatus::Failed, GONE.to_owned()));
                    }
                    let failed = delegation::inline(GONE_RESULT.to_owned());
                    subagent.parent.tasks().end(subagent.task, TaskStatus::Failed, failed);
                    subagent.stopped();
                }
            }
            SubagentEvent::Stop { parent, task, said } => {
                let subagent =
                    running.values_mut().find(|running| running.parent.id() == parent && running.task == task);
                let ended = daemon
                    .thread(parent)
                    .and_then(|parent| parent.tasks().get(task))
                    .is_none_or(|task| task.ended.is_some());
                let answer = match subagent {
                    _ if ended => Ok(()),
                    // No session this daemon runs tells of it.
                    None => Err(NOT_LIVE),
                    Some(LiveSubagent { stops: None, .. }) => Err(CANNOT_STOP),
                    Some(LiveSubagent { stops: Some(stops), native, stopping, .. }) => match stops.send(native.clone())
                    {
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

async fn start(
    daemon: &Daemon,
    parent: Arc<Thread>,
    after: Option<ItemId>,
    started: NewSubagent,
) -> Option<LiveSubagent> {
    let NewSubagent { call, native, title, prompt, model, stops } = started;
    let (agent, _) = parent.runs_on();
    let held = parent.selection();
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
    let begun = parent.tasks().start(Some(&call), |id, _| Task {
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
        Ok(TaskStart::New(task)) => task,
        // The provider told of the call's subagent before, so it shows already.
        Ok(TaskStart::Again(_)) => return None,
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
            Some(LiveSubagent { parent, task: task.id, child, relaying, showing: true, native, stops, stopping })
        }
        Err(why) => {
            eprintln!("lithiumd: the child thread of a subagent of thread {} was not started", parent.id().0);
            let why = format!("The subagent's child thread could not be started: {why}");
            parent.tasks().end(task.id, TaskStatus::Failed, delegation::inline(why));
            None
        }
    }
}

/// One asked for no model runs on its parent's, which may be the provider's default, whose model this names. The child
/// takes it in its turn, after the message that turn hands over, which would otherwise run on the one asked.
fn ran_on(daemon: &Daemon, parent: &Thread, task: u32, relaying: &mpsc::UnboundedSender<RelayMessage>, model: String) {
    let Some(task) = parent.tasks().get(task).filter(|task| task.ended.is_none()) else { return };
    let Some(held) = task.selection else { return };
    let model = daemon.reported_model(&task.agent, model);
    if held.model.as_ref() == Some(&model) {
        return;
    }
    let selection = Selection { model: Some(model), options: Options::new(), ..held };
    parent.tasks().select(task.id, selection.clone());
    let _ = relaying.send(RelayMessage::Selected(selection));
}

fn resume(running: &mut LiveSubagent, after: Option<ItemId>, call: String, prompt: String) -> bool {
    let Some(ended) = running.parent.tasks().get(running.task).filter(|task| task.ended.is_some()) else {
        return false;
    };
    let Some(task) = again(&running.parent, ended, after, &call) else { return false };
    running.task = task;
    give(&running.child, prompt)
}

fn revive(
    daemon: &Daemon,
    parent: Arc<Thread>,
    after: Option<ItemId>,
    native: String,
    call: String,
    prompt: String,
    stops: Option<StopSender>,
) -> Option<LiveSubagent> {
    let last = parent.tasks().runs_of(&native).pop()?;
    let child = daemon.thread(last.child)?;
    let task = again(&parent, last, after, &call)?;
    let (relaying, relayed) = mpsc::unbounded_channel();
    daemon.natives().feed(child.id(), relayed);
    let showing = give(&child, prompt);
    Some(LiveSubagent { parent, task, child, relaying, showing, native, stops, stopping: Vec::new() })
}

fn again(parent: &Thread, run: Task, after: Option<ItemId>, call: &str) -> Option<u32> {
    let begun = parent.tasks().start(Some(call), |id, _| Task {
        id,
        request: Some(call.to_owned()),
        after,
        ended: None,
        delivered: None,
        progress: None,
        ..run
    });
    match begun {
        Ok(TaskStart::New(task)) => Some(task.id),
        Ok(TaskStart::Again(_)) => None,
        Err(why) => {
            eprintln!("lithiumd: a subagent of thread {} was not kept as it ran again: {why}", parent.id().0);
            None
        }
    }
}

fn give(child: &Thread, prompt: String) -> bool {
    let Ok(send_id) = SendId::new() else { return false };
    let sent =
        SentMessage { text: prompt, send_id, selection: None, steer: None, attachments: Vec::new(), unattended: true };
    if let Err(why) = child.send(sent) {
        eprintln!("lithiumd: a subagent's child thread {} was not given its message: {why}", child.id().0);
        return false;
    }
    true
}

/// No provider's program outlives the daemon, so none will say these ended. A subagent's child is told nothing, since
/// its agent only shows what its provider ran.
pub(crate) fn cut_short(parent: &Thread) {
    let cut: Vec<_> = (parent.tasks().unended().into_iter())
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
    parent.tasks().cut(cut, told);
}
