#[cfg(test)]
use crate::account::Account;
#[cfg(test)]
use crate::agent::Agent;
use crate::agent::{self, CANNOT_REWIND, GoesOn, NotRewound, Turn, TurnFailed, TurnOpener, TurnOutcome, TurnStart};
use crate::awake::Work;
use crate::checkpoint::Checkpoints;
use crate::goal;
use crate::machines::Standing;
use crate::search::{self, Message};
use crate::store::{Activity, RecordFailure, Store, StoredThread};
use crate::subagents::Natives;
use crate::usage::Reporting;
use crate::workflows::{Given, RecordedRun, Resumed, RunEnd, RunLine, Values};
use lithium_protocol::runs::ListedThread;
use lithium_protocol::{
    ARCHIVING_WHILE_RUNNING, Action, Answer, At, Attachment, CommandList, ContentHash, DelegatedFrom, Head, ItemId,
    Joined, OrganizeAction, Project, ProjectId, RememberedChoice, Reply, RuntimeMode, SETTLING_WHILE_RUNNING,
    Selection, SendId, Settings, Thread as Snapshot, ThreadEvent, ThreadId, ThreadState, ThreadSummary, Writer,
};
use std::collections::HashSet;
use std::io;
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::time::Instant;

mod branch;
mod commands;
mod fork;
mod links;
mod log;
pub(crate) mod private_prompt;
mod seats;
mod setup;
mod tasks;
mod terminals;
mod titling;
mod turn;

pub(crate) use branch::FirstMessage;
use branch::{Branch, BranchState};
use commands::{Commands, CommandsState};
pub(crate) use fork::{ForkAt, ForkPoint, Forks};
use fork::{ForkSource, InheritedItems};
pub(crate) use links::{Issues, PullRequests, command_of};
use log::{Log, Shown};
use seats::{Attendance, Heard, Seats};
pub(crate) use seats::{Seated, Seating};
use setup::{Setup, SetupState};
pub(crate) use tasks::{TaskStart, Tasks};
use terminals::{Terminals, TerminalsState};
use titling::{Titling, TitlingState};
use turn::TurnState;
pub(crate) use turn::{LimitStop, TurnRecord};

/// Where each change to the workspace goes, before the thread's own clients hear of it. It counts them, so that each
/// has the same number on every connection's stream of the workspace, known as it is made. Its clones share it; a
/// follower's changes end once the last is dropped.
#[derive(Clone)]
pub(crate) struct ListSender(Arc<Mutex<Counted>>);

struct Counted {
    /// Of the changes made so far.
    count: u64,
    sender: broadcast::Sender<ListChange>,
    /// Separate from the workspace subscribers. Publishing to the hub never triggers provider limit queries.
    catalogue: watch::Sender<CatalogueUpdates>,
    work: watch::Sender<usize>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct CatalogueUpdates {
    pub revision: u64,
    /// A summary edit alone can reuse the last usage rollup.
    pub usage: u64,
}

impl ListSender {
    /// A follower further behind than `backlog` changes misses them.
    pub(crate) fn new(backlog: usize) -> Self {
        Self(Arc::new(Mutex::new(Counted {
            count: 0,
            sender: broadcast::channel(backlog).0,
            catalogue: watch::channel(CatalogueUpdates::default()).0,
            work: watch::channel(0).0,
        })))
    }

    /// The change's number. No one following is not a failure.
    pub(crate) fn send(&self, change: ListChange) -> u64 {
        let mut counted = self.0.lock().expect("the workspace's count is consistent");
        counted.count += 1;
        if matches!(
            change,
            ListChange::Listed(_) | ListChange::Unlisted(_) | ListChange::Project(_) | ListChange::ProjectGone(_)
        ) {
            counted.catalogue.send_modify(|updates| {
                updates.revision = counted.count;
                updates.usage += u64::from(matches!(change, ListChange::Unlisted(_)));
            });
        }
        let _ = counted.sender.send(change);
        counted.count
    }

    /// Of the changes made so far.
    pub(crate) fn count(&self) -> u64 {
        self.0.lock().expect("the workspace's count is consistent").count
    }

    pub(crate) fn catalogue_updates(&self) -> watch::Receiver<CatalogueUpdates> {
        self.0.lock().expect("the workspace's count is consistent").catalogue.subscribe()
    }

    pub(crate) fn work_count(&self) -> watch::Sender<usize> {
        self.0.lock().expect("the workspace's count is consistent").work.clone()
    }

    fn usage_changed(&self) {
        self.0.lock().expect("the workspace's count is consistent").catalogue.send_modify(|updates| updates.usage += 1);
    }

    /// The changes from now on.
    pub(crate) fn subscribe(&self) -> ListChanges {
        let counted = self.0.lock().expect("the workspace's count is consistent");
        ListChanges { changes: counted.sender.subscribe(), count: counted.count }
    }

    pub(crate) fn followed(&self) -> bool {
        self.0.lock().expect("the workspace's count is consistent").sender.receiver_count() > 0
    }

    /// Which keeps nothing following: it reaches the list only while another holds it.
    pub(crate) fn downgrade(&self) -> WeakListSender {
        WeakListSender(Arc::downgrade(&self.0))
    }
}

pub(crate) struct WeakListSender(Weak<Mutex<Counted>>);

/// The workspace's changes from when it was followed.
pub(crate) struct ListChanges {
    changes: broadcast::Receiver<ListChange>,
    /// The workspace's count of its changes as of the last received.
    count: u64,
}

impl ListChanges {
    /// The number of the last change received, and before any, the one a list read as they were followed stands at.
    pub(crate) fn count(&self) -> u64 {
        self.count
    }

    /// The next change, with its number in the workspace's count, as [`Changes::numbered`] says of a thread's.
    pub(crate) async fn numbered(&mut self) -> Result<(u64, ListChange), broadcast::error::RecvError> {
        let received = self.changes.recv().await;
        self.count += match &received {
            Ok(_) => 1,
            Err(broadcast::error::RecvError::Lagged(missed)) => *missed,
            Err(broadcast::error::RecvError::Closed) => 0,
        };
        received.map(|change| (self.count, change))
    }
}

impl Deref for ListChanges {
    type Target = broadcast::Receiver<ListChange>;

    fn deref(&self) -> &Self::Target {
        &self.changes
    }
}

impl DerefMut for ListChanges {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.changes
    }
}

impl WeakListSender {
    pub(crate) fn upgrade(&self) -> Option<ListSender> {
        self.0.upgrade().map(ListSender)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ListChange {
    ConfigurationChanged,
    Listed(ThreadSummary),
    Unlisted(ThreadId),
    Project(Project),
    /// Sent once each of the project's threads was deleted.
    ProjectGone(ProjectId),
    /// Keyed by the agent's name.
    Remembered(String, RememberedChoice),
    /// The agent's name and the folder.
    Commands(String, String, CommandList),
    NewThreads(RuntimeMode, Option<String>),
    AgentSettings {
        agents_start_fast: bool,
        keep_awake: Option<bool>,
        remove_worktrees_on_archive: bool,
    },
    Accounts,
    Models(String, lithium_protocol::ModelList),
    Writer(Option<Writer>),
    LinearChanged,
    Favorites(lithium_protocol::Favorites),
}

pub(crate) const STOP_WITHIN: Duration = Duration::from_secs(5);

const STOPPED_DURING: &str = "The daemon stopped during this turn, so it ended here.";

const HANDED_BEFORE_STOPPING: &str = "The daemon stopped after handing this message to the agent, so it does not know whether the agent took it, and \
     has not sent it again.";

const INTERRUPTED: &str = "You interrupted this turn.";

const INTERRUPT_FIRST: &str = "Interrupt the current turn before reverting checkpoints.";

/// Carried out between turns by the task that answers the thread's messages.
struct RewindRequest {
    rewind: Rewind,
    said: oneshot::Sender<Result<At, String>>,
}

struct Rewind {
    message: ItemId,
    files: bool,
}

/// A thread, with the task that answers its messages, which ends as this is dropped. What the user and the daemon ask
/// of it directly is here; each other role that changes it has a view of its own, as [`Self::tasks`], and the agent
/// has [`TurnRecord`].
pub(crate) struct Thread {
    pub(crate) browser: crate::browser::Browser,
    standing: watch::Receiver<Standing>,
    id: ThreadId,
    /// `None` for a thread kept before starts were named.
    started_by: Option<SendId>,
    record: Arc<Record>,
    waiting: mpsc::UnboundedSender<()>,
    rewinds: mpsc::UnboundedSender<RewindRequest>,
    /// Held until the thread is deleted.
    answering: Mutex<Option<tokio::task::JoinHandle<()>>>,
    attendance: Attendance,
}

pub struct SentMessage {
    pub text: String,
    pub send_id: SendId,
    /// As [`WaitingMessage::agent`] says; one the daemon has.
    pub agent: Option<String>,
    pub selection: Option<Selection>,
    /// The item that opened the running turn this message steers.
    pub steer: Option<ItemId>,
    /// Kept by the store already, or to be once it follows the message, as [`lithium_protocol::Following`] says.
    pub attachments: Vec<Attachment>,
    pub unattended: bool,
    /// As [`WaitingMessage::scheduled_task`] says.
    pub scheduled_task: Option<String>,
    /// What a workflow gives the workflow the message starts, beside its task.
    pub values: Option<Values>,
}

/// What a proxy knows a thread's conversation by.
#[derive(Clone)]
pub(crate) struct Proxied {
    /// The id of the connection the thread runs through.
    pub(crate) connection: String,
    /// The provider's own id for the conversation, which its program sends with each request.
    pub(crate) conversation: String,
    /// What the program last said it runs on.
    pub(crate) model: Option<String>,
}

/// A message new to the thread.
pub(crate) struct Sent {
    /// Where it took effect.
    pub at: At,
    pub message: ItemId,
    pub joined: Joined,
}

#[cfg(test)]
impl SentMessage {
    pub(crate) fn typed(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            send_id: SendId::new().unwrap(),
            agent: None,
            selection: None,
            steer: None,
            attachments: Vec::new(),
            unattended: false,
            scheduled_task: None,
            values: None,
        }
    }
}

impl Thread {
    /// Must be called inside a Tokio runtime. The turn of a message the daemon had handed to the agent before it
    /// stopped is failed, and the message is never given again.
    #[cfg(test)]
    pub(crate) fn start(
        stored: StoredThread,
        store: Store,
        agent: Box<dyn Agent>,
        list: ListSender,
        account: Account,
    ) -> Self {
        Self::seated(stored, store, Seated { agent, account, chooses: false }, Arc::new(|_, _, _| None), list)
    }

    #[cfg(test)]
    fn seated(stored: StoredThread, store: Store, seated: Seated, seating: Seating, list: ListSender) -> Self {
        let standing = watch::channel(Standing::STANDALONE).1;
        Self::start_with(stored, store, seated, seating, list, None, Natives::none(), standing, false)
    }

    /// With `setting_up`, the project's setup command is about to run, and no message is given to the agent until
    /// [`Setup::begin`] says whether the agent waits for it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_with(
        mut stored: StoredThread,
        store: Store,
        seated: Seated,
        seating: Seating,
        list: ListSender,
        checkpoints: Option<Checkpoints>,
        natives: Natives,
        standing: watch::Receiver<Standing>,
        setting_up: bool,
    ) -> Self {
        let (id, handed, started_by) = (stored.thread.id, stored.handed, stored.thread.started_by);
        let cut = stored.cut.take();
        let native_child = stored.thread.delegated_from.as_ref().is_some_and(|from| from.native);
        let record = Arc::new(Record { natives, ..Record::open(stored, list) });
        {
            let state = &mut *record.peek();
            state.setup.cut_short(&mut state.log, setting_up);
        }
        let (turn_record, account) = (TurnRecord(record.clone()), seated.account.clone());
        if let Some(run) = cut {
            let state = &mut *record.lock();
            state.turn.carry_on(&mut state.log, run);
        } else if let Some(turn) = Turn::left_running(turn_record.clone(), store.clone(), account.clone()) {
            // A subagent's child says it was cut short, as its task does once its parent is served.
            turn.finish(match native_child {
                true => TurnOutcome::Interrupted(crate::subagents::CUT_SHORT.to_owned()),
                false => TurnOutcome::Stopped(STOPPED_DURING.to_owned()),
            });
        }
        let handed = record.peek().log.thread().next_waiting().filter(|message| Some(message.id) == handed).cloned();
        if let Some((turn, _)) = handed.and_then(|message| {
            Turn::begin(turn_record.clone(), store.clone(), account, &TurnOpener::Message(message), None)
        }) {
            turn.finish(TurnOutcome::Stopped(HANDED_BEFORE_STOPPING.to_owned()));
        }
        // For tasks that ended as the daemon stopped, before the agent was told of them; the answering task below finds
        // the wake.
        tasks::wake_unless_settled(&record);
        let ((waiting, waits), (rewinds, rewound)) = (mpsc::unbounded_channel(), mpsc::unbounded_channel());
        let (seats, attendance) = Seats::new(turn_record.clone(), seated, seating);
        let answering = Answering { standing: standing.clone(), record: turn_record, store, checkpoints };
        let answering = Mutex::new(Some(tokio::spawn(answer(answering, seats, waits, rewound))));
        Self { id, started_by, standing, record, waiting, rewinds, answering, attendance, browser: Default::default() }
    }

    pub fn id(&self) -> ThreadId {
        self.id
    }

    pub fn started_by(&self) -> Option<SendId> {
        self.started_by
    }

    pub(crate) fn setup(&self) -> Setup<'_> {
        Setup(self)
    }

    pub(crate) fn titling(&self) -> Titling<'_> {
        Titling(self)
    }

    pub(crate) fn branch(&self) -> Branch<'_> {
        Branch(self)
    }

    pub(crate) fn terminals(&self) -> Terminals<'_> {
        Terminals(self)
    }

    pub(crate) fn commands(&self) -> Commands<'_> {
        Commands(self)
    }

    pub(crate) fn fork(&self) -> Forks<'_> {
        Forks(self)
    }

    pub(crate) fn tasks(&self) -> Tasks<'_> {
        Tasks(self)
    }

    pub(crate) fn active_work(&self) -> bool {
        self.record.peek().work.active()
    }

    pub(crate) fn pull_requests(&self) -> PullRequests<'_> {
        PullRequests(self)
    }

    pub(crate) fn issues(&self) -> Issues<'_> {
        Issues(self)
    }

    /// For a change that may let the task answering the thread's messages give the agent one.
    fn wake_answering(&self) {
        // Fails only once the runtime is shutting down, which ends the thread's task.
        let _ = self.waiting.send(());
    }

    /// A message whose `send_id` the thread holds already is one sent again, and changes nothing, whatever its text.
    /// The message is taken only once the thread's file has it, before anyone is told it waits; on error, in words for
    /// the user, nothing of it is in the thread. A thread deleted, or whose daemon is stopping, takes nothing and says
    /// nothing here, as its clients are told of that otherwise. Returns, of a message new to the thread, how it joined.
    pub fn send(&self, sent: SentMessage) -> Result<Option<Sent>, String> {
        self.standing.borrow().require_agents()?;
        // Another agent than the thread's may run where the thread's may not.
        if sent.unattended || sent.agent.as_ref().is_none_or(|agent| *agent == self.record.peek().log.thread().agent) {
            self.attendance.lock().state.require()?;
        }
        let steer = sent.steer;
        let (added, at, stopping, starts) = {
            let mut state = self.record.lock();
            let thread = state.log.thread();
            let command = goal::command(&sent.text).filter(|_| sent.attachments.is_empty());
            let here = sent.agent.as_ref().is_none_or(|agent| *agent == thread.agent);
            let stops = here && command.is_some_and(|command| command.stops(thread.goal.as_ref()));
            let stopping = thread.running_turn.filter(|_| stops);
            let Some(added) = state.wait(sent)? else {
                return Ok(None);
            };
            let next = state.log.thread().next_waiting().map(|next| next.id);
            (added, state.log.at(), stopping, !state.turn.running() && next == Some(added))
        };
        self.wake_answering();
        let steered = steer.is_some_and(|turn| self.send_now(added, turn));
        if let Some(turn) = stopping {
            self.interrupt(turn);
        }
        let joined = match (steered, starts) {
            (true, _) => Joined::Steered,
            (false, true) => Joined::Started,
            (false, false) => Joined::Queued,
        };
        Ok(Some(Sent { at, message: added, joined }))
    }

    pub fn resume(&self) -> At {
        let (released, at) = {
            let mut state = self.record.peek();
            (turn::release(&mut state.log, |_| true), state.log.at())
        };
        if released {
            self.wake_answering();
        }
        at
    }

    /// The run of a workflow that failed last in the thread, read back from the thread's file, and the turn it failed
    /// in. The error says why it cannot be resumed.
    pub(crate) async fn failed_run(&self) -> Result<(ItemId, RecordedRun), String> {
        const NONE: &str = "The thread's file holds no run that failed.";
        let (turn, lines) = {
            let state = self.record.lock();
            state.may_resume()?;
            (state.log.thread().ended.ok_or(NONE)?, state.log.file())
        };
        let id = self.id;
        let reading = tokio::task::spawn_blocking(move || Store::failed_run(id, &lines));
        let run = reading.await.map_err(|error| error.to_string())??;
        Ok((turn, run.ok_or(NONE)?))
    }

    /// Takes up `run`, which failed in `turn`, as `resumed` says, where nothing has run in the thread since.
    pub(crate) fn resume_run(&self, turn: ItemId, resumed: Resumed, run: RecordedRun) -> Result<At, String> {
        self.standing.borrow().require_agents()?;
        self.attendance.lock().state.require()?;
        let folder = self.folder();
        if !Path::new(&folder).is_dir() {
            return Err(format!(
                "The folder this thread works in, {folder}, is not there, so the run cannot go on. Resume it once the \
                 folder is back."
            ));
        }
        let at = {
            let state = &mut *self.record.lock();
            state.may_resume()?;
            if state.log.thread().ended != Some(turn) {
                return Err("The thread has run again since, so its earlier run can't be resumed.".to_owned());
            }
            state.turn.resume(&mut state.log, resumed, run)?;
            state.log.goes_on_now(false);
            turn::unsettle(&mut state.log);
            state.log.at()
        };
        self.wake_answering();
        Ok(at)
    }

    /// Where every change made so far took effect.
    pub(crate) fn at(&self) -> At {
        self.record.peek().log.at()
    }

    /// On error nothing was deleted, and the thread goes on as it was. [`Self::stop`] then ends its agent. Returns where
    /// the thread left the list.
    pub async fn delete(&self, store: Store) -> io::Result<At> {
        let record = self.record.clone();
        let deleting = tokio::task::spawn_blocking(move || record.peek().delete(&store));
        let at = deleting.await.map_err(io::Error::other)??;
        self.browser.end();
        self.attendance.leave();
        Ok(at)
    }

    /// For a deleted thread. Returns once nothing the agent started still runs, with whether that is known.
    pub async fn stop(&self) -> bool {
        let answering = self.answering.lock().expect("the thread's ending is taken once").take();
        let Some(answering) = answering else { return true };
        answering.abort();
        // Once the task has ended, its agents have been dropped, and start nothing more.
        let _ = answering.await;
        self.attendance.ended().await
    }

    /// On error, in words for the user, the thread, its folder, and the provider's conversation are as they were,
    /// unless the error says otherwise.
    pub async fn rewind(&self, message: ItemId, files: bool) -> Result<At, String> {
        if self.turn_running() {
            return Err(INTERRUPT_FIRST.to_owned());
        }
        let (said, saying) = oneshot::channel();
        // The task that answers ends only with the thread or its store, when nothing more of it changes.
        let gone = || "the daemon is no longer answering this thread".to_owned();
        self.rewinds.send(RewindRequest { rewind: Rewind { message, files }, said }).map_err(|_| gone())?;
        saying.await.map_err(|_| gone())?
    }

    /// What a follower is first shown, for one who only reads it. `None` once the thread is deleted.
    pub(crate) fn snapshot(&self) -> Option<Snapshot> {
        let inherited = fork::inherited(&self.record);
        self.record.lock().shown(inherited)
    }

    pub(crate) fn subscribe(&self) -> Option<(Snapshot, Changes)> {
        self.record.subscribe()
    }

    /// The whole thread, its conversation read back from its file first where it was set aside. `read` runs under the
    /// thread's lock, so it should be quick. `None` once the thread is deleted.
    pub(crate) fn read<R>(&self, read: impl FnOnce(&Snapshot) -> R) -> Option<R> {
        let state = self.record.lock();
        Some(read(state.log.live()?))
    }

    /// All of the thread but its conversation, which is left where it is: `read` must read none of its items, which
    /// may be set aside as [`Snapshot::rest`] says. It runs under the thread's lock, so it should be quick. `None` once
    /// the thread is deleted.
    pub(crate) fn glance<R>(&self, read: impl FnOnce(&Snapshot) -> R) -> Option<R> {
        let state = self.record.peek();
        Some(read(state.log.live()?))
    }

    /// Gives `read` the thread and what a search reads of its messages, newest first, under the thread's lock, so it
    /// should be quick. A conversation set aside is read back only for a thread unarchived since, which keeps its
    /// messages from then on. Nothing once the thread is deleted.
    pub(crate) fn search(&self, read: impl FnOnce(&Snapshot, &mut dyn Iterator<Item = Message<&str>>)) {
        let mut state = self.record.peek();
        let lacks = state.log.rested().is_some_and(|rested| rested.messages.is_none());
        if lacks && search::searches(state.log.thread()) {
            drop(state);
            state = self.record.lock();
        }
        let Some(thread) = state.log.live() else { return };
        match state.log.rested().and_then(|rested| rested.messages.as_ref()) {
            Some(kept) => read(thread, &mut kept.iter().rev()),
            None => read(thread, &mut search::messages(thread).rev()),
        }
    }

    /// `None` once the thread is deleted, or while it is archived.
    pub(crate) fn listed(&self) -> Option<ListedThread> {
        let state = self.record.peek();
        state.log.live().filter(|thread| thread.place.archived.is_none())?;
        Some(state.log.listed())
    }

    /// Nothing, once the thread is deleted.
    pub(crate) fn add_usage(&self, reporting: &mut Reporting) {
        self.record.peek().log.add_usage(reporting);
    }

    pub fn events(&self) -> Option<Changes> {
        self.record.follow(&mut self.record.peek())
    }

    /// `watcher` is told each change from now on, under the thread's lock, so it must be quick and ask the thread
    /// nothing. The thread it is given is as the change left it, its conversation whole where the change is to an item
    /// and perhaps set aside, as [`Snapshot::rest`] says, where it is not. It is dropped once the thread is deleted.
    pub(crate) fn watch(&self, watcher: impl Fn(&Snapshot, &ThreadEvent) + Send + 'static) {
        self.record.peek().log.watch(watcher);
    }

    pub fn project(&self) -> ProjectId {
        self.record.peek().log.thread().project
    }

    /// An absolute path.
    pub fn folder(&self) -> String {
        self.record.folder()
    }

    pub(crate) fn runs_on(&self) -> (String, Settings) {
        let state = self.record.peek();
        (state.log.thread().agent.clone(), state.log.thread().settings.clone())
    }

    pub(crate) fn delegated_from(&self) -> Option<DelegatedFrom> {
        self.record.peek().log.thread().delegated_from.clone()
    }

    /// Whether the daemon's stopping ended the turn `message` opened, or one since.
    pub(crate) fn stopped_since(&self, message: SendId) -> bool {
        self.record.lock().log.stopped_since(message)
    }

    /// How a workflow's run last ended in the thread, and the item that opened its turn.
    pub(crate) fn ended_run(&self) -> Option<(ItemId, RunEnd)> {
        self.record.peek().log.ended_run()
    }

    pub(crate) fn title(&self) -> String {
        self.record.peek().log.thread().title().into_owned()
    }

    pub(crate) fn selection(&self) -> Option<Selection> {
        self.record.selection()
    }

    pub(crate) fn latest_item(&self) -> Option<ItemId> {
        self.record.latest_item()
    }

    /// Counted from 1.
    pub(crate) fn ended_turn(&self, turn: ItemId) -> Option<usize> {
        let state = self.record.peek();
        let thread = state.log.thread();
        let ended = thread.running_turn != Some(turn);
        thread.turns.iter().position(|opened| *opened == turn).filter(|_| ended).map(|at| at + 1)
    }

    pub(crate) fn settled(&self) -> bool {
        let state = self.record.peek();
        !state.turn.running() && state.log.thread().waiting.is_empty()
    }

    pub(crate) fn idle_in_archive(&self) -> bool {
        let state = self.record.peek();
        let thread = state.log.thread();
        thread.place.archived.is_some() && !state.working() && !state.setup.running() && thread.commands.is_empty()
    }

    pub(crate) fn working(&self) -> bool {
        self.record.peek().working()
    }

    pub(crate) fn activity(&self) -> Activity {
        self.record.peek().log.activity()
    }

    /// From when a message is to be handed to the agent, before the agent takes it up, until the turn ends.
    pub(crate) fn turn_running(&self) -> bool {
        self.record.peek().turn.running()
    }

    pub fn hold_summary(&self) -> Option<HeldSummary<'_>> {
        let state = self.record.peek();
        state.log.live().is_some().then_some(HeldSummary(state))
    }

    /// Not recorded in the thread's file: where the folder stands is Git's to say.
    pub fn set_head(&self, head: Option<Head>) {
        let mut state = self.record.peek();
        if state.log.thread().head != head {
            state.log.show(Shown::Head(head));
        }
    }

    /// `None` while no one follows the thread, and for one whose agent may not run, that runs through no proxy
    /// connection, or whose conversation has yet to start.
    pub(crate) fn proxied(&self) -> Option<Proxied> {
        if !self.attendance.lock().state.enabled() {
            return None;
        }
        let state = self.record.peek();
        let thread = state.log.live().filter(|_| state.log.followed())?;
        Some(Proxied {
            connection: thread.limits.pool()?.connection.clone(),
            conversation: state.log.kept(&thread.agent)?.clone(),
            model: thread.settings.model.as_ref().map(|model| model.to_string()),
        })
    }

    /// Not recorded in the thread's file: which of its accounts a conversation is on is the proxy's to say.
    pub(crate) fn set_pooled_account(&self, asked: Proxied, account: Option<SendId>) {
        self.record.peek().log.heard_account(asked, account);
    }

    #[cfg(test)]
    pub(crate) fn select(&self, selection: Selection) {
        self.record.select(selection);
    }

    pub fn organize(&self, change: OrganizeAction) -> Result<At, String> {
        let mut state = self.record.peek();
        let archiving = change == OrganizeAction::Archive;
        state.organize(change, crate::projects::now())?;
        if archiving {
            self.browser.end();
        }
        Ok(state.log.at())
    }

    pub(crate) fn move_to(&self, project: ProjectId) -> Result<At, String> {
        let state = &mut self.record.peek();
        if state.log.thread().project != project {
            if state.working() {
                return Err("it still has work in progress. Finish or stop it first.".to_owned());
            }
            state.log.publish_whole(ThreadEvent::ProjectChanged { project })?;
        }
        Ok(state.log.at())
    }

    /// The thread works in `folder` from its next turn, for which its agents are made again there.
    pub(crate) fn move_folder(&self, folder: String) -> Result<At, String> {
        let at = {
            let state = &mut self.record.peek();
            if state.log.thread().folder != folder {
                if state.working() {
                    return Err("it still has work in progress. Finish or stop it first.".to_owned());
                }
                state.log.publish_whole(ThreadEvent::FolderChanged { folder })?;
            }
            state.log.at()
        };
        self.wake_answering();
        Ok(at)
    }

    /// An interrupt of a turn that has ended, or has yet to start, changes nothing, then or later.
    pub fn interrupt(&self, turn: ItemId) -> At {
        self.interrupt_turn(Some(turn), false)
    }

    pub fn interrupt_holding(&self, turn: ItemId) -> At {
        self.interrupt_turn(Some(turn), true)
    }

    pub fn interrupt_running(&self) -> At {
        self.interrupt_turn(None, false)
    }

    /// The turn's end, which the agent may come to later, is not part of what this returns.
    fn interrupt_turn(&self, turn: Option<ItemId>, hold: bool) -> At {
        let state = &mut *self.record.lock();
        state.turn.interrupt(&mut state.log, turn, hold);
        state.log.at()
    }

    pub(crate) fn answer(&self, item: ItemId, answer: Answer) -> At {
        let state = &mut *self.record.lock();
        state.turn.answer(&mut state.log, item, answer);
        state.log.at()
    }

    pub(crate) fn reply(&self, item: ItemId, first: u32, replies: Vec<Reply>) -> At {
        let state = &mut *self.record.lock();
        state.turn.reply(&mut state.log, item, first, replies);
        state.log.at()
    }

    pub fn seen(&self, turn: ItemId) -> At {
        self.see(Some(turn))
    }

    pub fn mark_unread(&self) -> At {
        self.see(None)
    }

    fn see(&self, turn: Option<ItemId>) -> At {
        let mut state = self.record.peek();
        let thread = state.log.thread();
        let sees = match turn {
            Some(turn) => thread.ended == Some(turn) && thread.seen != Some(turn),
            None => thread.allows(Action::MarkUnread),
        };
        if sees {
            state.log.publish(ThreadEvent::Seen { turn });
        }
        state.log.at()
    }

    /// Changes nothing now: the agent's turn takes the message up later, if at all. Whether the agent was handed it.
    pub(crate) fn send_now(&self, message: ItemId, turn: ItemId) -> bool {
        let state = self.record.peek();
        state.turn.send_now(&state.log, message, turn)
    }

    /// Offers the agent a message a person sent into `turn`, as [`Self::send_now`] does, but after each they sent into
    /// it before, and not until `kept` ends where its files are still to be kept.
    pub(crate) fn send_into(
        self: &Arc<Self>,
        message: ItemId,
        turn: ItemId,
        kept: Option<impl Future<Output = ()> + Send + 'static>,
    ) {
        {
            let state = &mut *self.record.peek();
            state.turn.send_into(&state.log, message, turn, kept.is_none());
        }
        let Some(kept) = kept else { return };
        let thread = Arc::downgrade(self);
        tokio::spawn(async move {
            kept.await;
            if let Some(thread) = thread.upgrade() {
                let state = &mut *thread.record.peek();
                state.turn.kept(&state.log, message);
            }
        });
    }

    /// The size of the file and each name the thread's messages give it, where any of them names it.
    pub(crate) fn names(&self, file: ContentHash) -> Option<(u64, Vec<String>)> {
        let state = self.record.lock();
        let thread = state.log.thread();
        let waiting = thread.waiting.iter().flat_map(|waiting| &waiting.attachments);
        let mut named: Option<(u64, Vec<String>)> = None;
        for attachment in waiting.chain(thread.items.iter().flat_map(|item| &item.attachments)) {
            if let Attachment::File { name, sha256, size, .. } = attachment
                && *sha256 == file
            {
                let (_, names) = named.get_or_insert((*size, Vec::new()));
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
        named
    }

    /// Ends the running turn so that `message`, which waits or which the agent's program holds unread, is answered
    /// next: ahead of every other message but a wake and one the agent was handed to open a turn. False, with nothing
    /// changed, where the message is held or no turn runs to be ended.
    pub(crate) fn restart_with(&self, message: ItemId) -> bool {
        let state = &mut *self.record.lock();
        state.turn.restart_with(&mut state.log, message)
    }

    pub fn hold_waiting(&self) {
        let state = &mut *self.record.peek();
        state.turn.hold(&mut state.log);
    }

    pub(crate) fn withdraw_waiting(&self) {
        let state = &mut *self.record.peek();
        state.turn.withdraw_waiting(&state.log);
    }

    pub fn edit_waiting(&self, message: ItemId, text: String) -> Result<At, String> {
        self.change_waiting(message, ThreadEvent::WaitingEdited { item: message, text })
    }

    pub fn remove_waiting(&self, message: ItemId) -> Result<At, String> {
        self.change_waiting(message, ThreadEvent::WaitingRemoved { item: message })
    }

    fn change_waiting(&self, message: ItemId, change: ThreadEvent) -> Result<At, String> {
        let state = &mut *self.record.peek();
        state.turn.change_waiting(&mut state.log, message, change)?;
        Ok(state.log.at())
    }

    pub(crate) fn move_waiting(&self, message: ItemId, before: Option<ItemId>) -> Result<At, String> {
        let state = &mut *self.record.peek();
        state.turn.move_waiting(&mut state.log, message, before)?;
        Ok(state.log.at())
    }
}

struct Answering {
    standing: watch::Receiver<Standing>,
    record: TurnRecord,
    store: Store,
    checkpoints: Option<Checkpoints>,
}

async fn answer(
    answering: Answering,
    mut seats: Seats,
    mut waits: mpsc::UnboundedReceiver<()>,
    mut rewinds: mpsc::UnboundedReceiver<RewindRequest>,
) {
    let Answering { mut standing, record, store, checkpoints } = answering;
    let mut folder = record.0.folder();
    // How many turns the thread had when the last turn here ended and its checkpoint was made, or found not makeable,
    // as it would be again before the next turn.
    let mut checkpointed = None;
    // What a rewind, a checkpoint, and a turn wait on is boxed, since a task is as large as its largest wait, and every
    // thread has this one from the daemon's start.
    loop {
        // Its project's folder was located elsewhere, which only happens between turns.
        let stands = record.0.folder();
        if stands != folder {
            seats.work_elsewhere();
            folder = stands;
        }
        // Finish a running turn through a change of work switches or provider, but keep queued messages on disk until
        // work resumes.
        let works = standing.borrow_and_update().runs_agents();
        let goes_on = works.then(|| record.goes_on()).flatten();
        let next = record.first_to_answer(seats.state().removed()).map(|message| (seats.wanted(&message), message));
        let ready = works && next.as_ref().is_some_and(|(wanted, _)| seats.ready(*wanted));
        let (wanted, opening) = tokio::select! {
            // A rewind comes first, since a turn would otherwise be rewound with the rest; then what an agent started
            // already, since a message it has yet to be given would reach it only in the middle of that turn.
            biased;
            Ok(()) = standing.changed() => continue,
            opening = async { goes_on.expect("a turn goes on") }, if goes_on.is_some() => (seats.seated_on(), opening),
            Some(RewindRequest { rewind: asked, said }) = rewinds.recv() => {
                if let Err(reason) = standing.borrow().require_agents().and_then(|_| seats.state().require()) {
                    let _ = said.send(Err(reason));
                    continue;
                }
                let (checkpoints, folder) = (checkpoints.as_ref(), Path::new(&folder));
                let rewound = rewind(&record, &mut seats, checkpoints, folder, asked);
                let _ = said.send(Box::pin(rewound).await);
                continue;
            }
            heard = seats.heard(works) => match heard {
                Heard::Enabled => continue,
                Heard::Woke(wanted, why) => (wanted, TurnOpener::Woke(why)),
            },
            (wanted, message) = async { next.expect("a message waits") }, if ready => {
                (wanted, TurnOpener::Message(message))
            }
            // Outside the task's budget, so that an agent whose wake spends all of it each time, reading without pause,
            // cannot hold off a message that has been sent: Tokio's channels wait while no budget is left.
            sent = tokio::task::unconstrained(waits.recv()) => match sent {
                Some(()) => continue,
                None => return,
            },
        };
        // Read before the turn begins, since a turn the agent started counts from then.
        let turns = record.turns();
        let gone = match seats.go_on(wanted, &opening) {
            Ok(true) => None,
            Ok(false) => return,
            Err(_) if matches!(opening, TurnOpener::Woke(_)) => continue,
            Err(why) => Some(TurnOutcome::Failed(TurnFailed(why))),
        };
        // A fork's conversation is settled as its first message goes, so that it carries on from where the thread
        // forked from stands then, and a side chat hears all that thread has done since its starting point.
        if turns == 0 && matches!(opening, TurnOpener::Message(_)) {
            seats.refork();
        }
        let handoff = matches!(opening, TurnOpener::Message(_)).then(|| record.handoff()).flatten();
        // The turn begins before its checkpoint is made, so that a stop or a change of the message while the checkpoint
        // is made meets a running turn, and not a message chosen before it.
        let begun = Turn::begin(record.clone(), store.clone(), seats.account(), &opening, handoff);
        let Some((mut turn, mut interrupted)) = begun else { return };
        if let Some(checkpoints) = &checkpoints
            && checkpointed != Some(turns)
            && !matches!(opening, TurnOpener::GoesOn { .. })
        {
            Box::pin(checkpoints.before_turn(Path::new(&folder), turns)).await;
        }
        let files = match &opening {
            TurnOpener::Message(message) => store.arrived(&message.attachments),
            TurnOpener::Woke(_) | TurnOpener::GoesOn { .. } => store.arrived(&[]),
        };
        // A turn the agent started is its own already, and runs whether or not the file can be written or its folder is
        // there.
        let ending = match (opening.start(), gone.or_else(|| record.refusal(&folder))) {
            (TurnStart::Message(_), Some(refused)) => refused,
            // The agent is given a message once the files that follow it are kept. The turn runs meanwhile, so that
            // what a turn holds off is held off, and a stop ends it.
            (start, _) => match Box::pin(before(files, &mut interrupted)).await {
                true => Box::pin(run(agent::run_turn(seats.agent(), start, &mut turn), interrupted)).await,
                false => TurnOutcome::Interrupted(INTERRUPTED.to_owned()),
            },
        };
        if turn.is_set_aside() {
            continue;
        }
        turn.choose_unhanded(seats.agent());
        turn.finish(ending);
        if !seats.come_back() {
            return;
        }
        if let Some(checkpoints) = &checkpoints {
            let turns = record.turns();
            Box::pin(checkpoints.after_turn(Path::new(&folder), turns)).await;
            checkpointed = Some(turns);
        }
    }
}

async fn rewind(
    record: &TurnRecord,
    seats: &mut Seats,
    checkpoints: Option<&Checkpoints>,
    folder: &Path,
    Rewind { message, files }: Rewind,
) -> Result<At, String> {
    let (kept, conversed, turns) = record.rewindable(message)?;
    if !seats.agent().rewinds() {
        return Err(CANNOT_REWIND.to_owned());
    }
    let restoring = match checkpoints {
        Some(checkpoints) if files && checkpoints.has(folder, kept).await => Some(checkpoints),
        _ if files => return Err(NO_CHECKPOINT.to_owned()),
        _ => None,
    };
    // The provider goes first, so that one that refuses leaves the folder and its index as they are. A fork rewound to
    // its first turn of its own is again one yet to take it, and carries on from where it was forked, not from a
    // conversation of its own cut back to nothing.
    let rolled_back = match kept == 0 && seats.refork() {
        true => Ok(GoesOn::Afresh),
        false => agent::rewind(seats.agent(), message, conversed).await,
    };
    let goes_on = rolled_back.map_err(|not| {
        let (why, advice) = match not {
            NotRewound::Failed(why) => (why, " Try again; if it keeps failing, check the provider."),
            NotRewound::Cannot(why) => (why, ""),
        };
        let why = why.trim_end_matches('.');
        format!("The provider could not roll back this conversation: {why}.{advice}")
    })?;
    if let Some(checkpoints) = restoring
        && let Err(why) = checkpoints.restore(folder, kept).await
    {
        let why = why.trim_end_matches('.');
        return Err(format!(
            "The provider rolled back this conversation, but its files could not be reverted, so the thread was not \
             rewound: {why}."
        ));
    }
    let Some(at) = record.rewound(message, goes_on) else {
        let undone = match restoring {
            Some(checkpoints) => checkpoints.undo_restore(folder).await,
            None => Ok(()),
        };
        let unsaved = "This conversation cannot be saved now, so it was not rewound";
        return Err(match undone {
            Ok(()) => format!("{unsaved}."),
            Err(why) => format!("{unsaved}, and {why}."),
        });
    };
    if let Some(checkpoints) = checkpoints {
        checkpoints.rewound(folder, kept, turns, restoring.is_some()).await;
    }
    Ok(at)
}

const NO_CHECKPOINT: &str =
    "The daemon has no checkpoint of the folder from before this message, so its files cannot be reverted.";

/// Whether `awaited` ended before the turn was interrupted.
async fn before(awaited: impl Future<Output = ()>, interrupted: &mut oneshot::Receiver<()>) -> bool {
    tokio::select! {
        // First, so that a turn with nothing to wait for begins as it always did.
        biased;
        () = awaited => true,
        Ok(()) = interrupted => false,
    }
}

async fn run(
    running: impl Future<Output = Result<(), TurnFailed>>,
    mut interrupted: oneshot::Receiver<()>,
) -> TurnOutcome {
    let mut running = pin!(running);
    let mut deadline = None;
    loop {
        let stopped = async {
            match deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            // The record signals an interrupt before the agent hears of it, so a turn that ends because the user
            // interrupted it is seen as interrupted, by this coming first.
            biased;
            Ok(()) = &mut interrupted, if deadline.is_none() => deadline = Some(Instant::now() + STOP_WITHIN),
            // Before the agent, which one that never stops writing would keep from ever being ended.
            () = stopped => {
                // The agent ends as its future is dropped, which for one with a program of its own takes time.
                return TurnOutcome::Interrupted(format!(
                    "You interrupted this turn. The agent had not stopped {} seconds after being asked, so the daemon \
                     ended the turn without it, and is stopping the agent.",
                    STOP_WITHIN.as_secs()
                ));
            }
            outcome = &mut running => {
                // An agent that ended on hearing the interrupt heard it after the signal was sent, though this may have
                // looked for the signal, in the same poll, before it was.
                let interrupted = deadline.is_some() || interrupted.try_recv().is_ok();
                return match (interrupted, outcome) {
                    (true, _) => TurnOutcome::Interrupted(INTERRUPTED.to_owned()),
                    (false, Ok(())) => TurnOutcome::Completed,
                    (false, Err(failed)) => TurnOutcome::Failed(failed),
                };
            }
        }
    }
}

/// Given in the middle of a turn, a command would take the place of the turn's task.
fn is_command(text: &str) -> bool {
    let rest = text.trim().strip_prefix('/').unwrap_or_default();
    let name = rest.split(char::is_whitespace).next().unwrap_or_default();
    !name.is_empty() && name.chars().all(|character| character.is_ascii_alphanumeric() || "_:-".contains(character))
}

/// The summary stays as it is, and nothing is sent to the list, while this lives.
pub struct HeldSummary<'a>(LockedState<'a>);

impl HeldSummary<'_> {
    pub fn summary(&self) -> &ThreadSummary {
        self.0.log.summary()
    }
}

/// Every change passes through here under one lock, so the file records changes in the order they were made, and a
/// subscriber's snapshot and the events it then receives never overlap or leave a gap.
struct Record {
    /// Shared with each follower, which lets the conversation go as it leaves.
    state: Arc<Mutex<State>>,
    natives: Natives,
    /// A fork's, once it is served.
    forked: OnceLock<ForkSource>,
}

struct State {
    work: Work,
    /// Pending checks confirmed by this daemon. A watch read from disk may be days out of date.
    checking: HashSet<String>,
    /// Only live reports count. A task kept across a disconnect can wait forever.
    active_delegates: HashSet<u32>,
    log: Log,
    turn: TurnState,
    commands: CommandsState,
    setup: SetupState,
    titling: TitlingState,
    branch: BranchState,
    terminals: TerminalsState,
}

/// A thread's changes from when it was followed, which end once the thread is deleted.
pub struct Changes {
    events: broadcast::Receiver<ThreadEvent>,
    thread: Weak<Mutex<State>>,
    /// The thread's count of its changes as of the last received, as [`log::Log::count`] keeps it.
    count: u64,
}

impl Changes {
    /// The number of the last change received, and before any, the one the snapshot taken with them stands at.
    pub(crate) fn count(&self) -> u64 {
        self.count
    }

    /// The next change, with its number in the thread's count: each comes in the order told, so the count goes up by
    /// one with each, and by as many as were missed when the follower falls behind.
    pub(crate) async fn numbered(&mut self) -> Result<(u64, ThreadEvent), broadcast::error::RecvError> {
        let received = self.events.recv().await;
        self.count += match &received {
            Ok(_) => 1,
            Err(broadcast::error::RecvError::Lagged(missed)) => *missed,
            Err(broadcast::error::RecvError::Closed) => 0,
        };
        received.map(|event| (self.count, event))
    }
}

impl Deref for Changes {
    type Target = broadcast::Receiver<ThreadEvent>;

    fn deref(&self) -> &Self::Target {
        &self.events
    }
}

impl DerefMut for Changes {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.events
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        let Some(thread) = self.thread.upgrade() else { return };
        let Ok(state) = thread.lock() else { return };
        LockedState(state).log.leaving();
    }
}

/// A thread's state, locked. As it is let go, the thread's conversation is set aside unless something needs it.
struct LockedState<'a>(MutexGuard<'a, State>);

impl Deref for LockedState<'_> {
    type Target = State;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for LockedState<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for LockedState<'_> {
    fn drop(&mut self) {
        self.0.settle();
    }
}

impl State {
    /// Whether the conversation stays in memory: while a turn or the project's setup runs, while anyone follows the
    /// thread, and while it watches a pull request, which reads its commands at each look. [`Snapshot::rest`] says
    /// what else keeps it.
    fn needed(&self) -> bool {
        let watching = self.log.thread().watched().next().is_some();
        self.turn.running() || self.setup.running() || self.log.followed() || watching
    }

    /// Report changes to live work even when the thread's display status stays the same.
    /// Then set the conversation aside unless something needs it.
    fn settle(&mut self) {
        self.checking.retain(|url| self.log.thread().watched().any(|link| link.url == *url));
        self.work.set(self.log.live().is_some_and(|thread| {
            self.setup.holds_messages()
                || thread.awaits_a_command()
                || !self.checking.is_empty()
                || !self.active_delegates.is_empty()
                || self.agent_work(thread)
        }));
        if !self.needed() {
            self.log.rest();
        }
    }

    fn agent_work(&self, thread: &Snapshot) -> bool {
        // Native children relay the provider's work. Its questions are shown on the owning turn.
        if thread.delegated_from.as_ref().is_some_and(|from| from.native) {
            return false;
        }
        // A turn can be live before the provider accepts it. A native agent can outlive that turn.
        let summary = self.log.summary();
        if self.turn.running() && (thread.running_turn.is_none() || summary.state == ThreadState::Working) {
            return true;
        }
        summary.tasks_running > 0
            && thread.tasks.iter().any(|task| {
                task.ended.is_none()
                    && task.native.as_deref().is_some_and(|native| {
                        summary.state != ThreadState::Asking || !self.turn.awaiting_input(&self.log, native)
                    })
            })
    }

    /// A message on its way to the workflow starts it again.
    fn may_resume(&self) -> Result<(), String> {
        match self.log.thread().refuses(Action::ResumeRun) {
            Some(refused) => Err(refused.to_owned()),
            None if self.turn.running() => Err("A run is under way here".to_owned()),
            None => Ok(()),
        }
    }

    fn working(&self) -> bool {
        self.turn.running() || !self.log.thread().allows(Action::ChangeProject)
    }

    /// The thread as a follower is first shown it, `inherited` ahead of its own; `None` once it is deleted.
    fn shown(&self, inherited: InheritedItems) -> Option<Snapshot> {
        let InheritedItems { items, turns, turn_ends } = inherited;
        let mut thread = self.log.live()?.clone();
        thread.items.splice(0..0, items);
        thread.inherited_turns = turns;
        thread.turn_ends.splice(0..0, turn_ends);
        Some(thread)
    }

    /// As [`Thread::send`] says, but for the steering, which is the caller's once the message waits. The caller wakes
    /// the task that answers, once the lock is let go.
    fn wait(&mut self, sent: SentMessage) -> Result<Option<ItemId>, String> {
        let SentMessage { text, send_id, agent, selection, steer: _, attachments, unattended, scheduled_task, values } =
            sent;
        if self.log.thread().holds(send_id) {
            return Ok(None);
        }
        if self.log.thread().place.archived.is_some() {
            return Err("this thread is archived, and takes no message until it is unarchived".to_owned());
        }
        // The agent hears first of tasks it was not told of, as a settled thread's agent is not when the daemon comes
        // back.
        if !self.turn.running() {
            self.turn.wake(&mut self.log);
        }
        // Only a choice the agent takes is kept.
        let thread = self.log.thread();
        let another = agent.as_ref().is_some_and(|agent| *agent != thread.agent);
        let selection = selection.filter(|_| another || thread.selection.is_some());
        // Ahead of the message, without which they change nothing.
        let given = values.map(|values| RunLine::Given(Given { message: send_id, values }));
        let (item, held, send_id) = (self.log.upcoming_id(), self.turn.arrives_held(&self.log), Some(send_id));
        // A first message can select a different provider before its turn starts.
        let first = self.branch.wants_first().then(|| FirstMessage {
            agent: agent.as_ref().unwrap_or(&thread.agent).clone(),
            text: text.clone(),
            attachments: attachments.clone(),
        });
        let waiting = ThreadEvent::MessageWaiting {
            item,
            text,
            send_id,
            agent,
            selection,
            attachments,
            held,
            unattended,
            scheduled_task,
        };
        let given = given.map_or(Ok(()), |given| self.log.record_run(given));
        match given.and_then(|()| self.log.publish_whole(waiting)) {
            Ok(()) => {}
            Err(RecordFailure::Closed) => return Ok(None),
            Err(RecordFailure::Failed(why)) => return Err(why),
        }
        self.log.next_id();
        if !held {
            turn::ahead_of_held(&mut self.log, item);
        }
        turn::unsettle(&mut self.log);
        if let Some(first) = first {
            self.branch.give_first(first);
        }
        Ok(Some(item))
    }

    fn organize(&mut self, change: OrganizeAction, now: u64) -> Result<(), String> {
        let thread = self.log.thread();
        let place = thread.place;
        let handing = |refused: &'static str| self.turn.running().then_some(refused);
        let refused = match change.action() {
            Some(action) if let Some(refused) = thread.refuses(action) => Some(refused),
            Some(Action::Settle) => handing(SETTLING_WHILE_RUNNING),
            Some(Action::Archive) => handing(ARCHIVING_WHILE_RUNNING),
            _ => None,
        };
        if let Some(refused) = refused {
            return Err(refused.to_owned());
        }
        let event = match change {
            OrganizeAction::Rename(title) => {
                let title = title.trim();
                if title.is_empty() {
                    return Err("a thread's title cannot be empty".to_owned());
                }
                (title != thread.title()).then(|| ThreadEvent::Renamed { title: title.to_owned() })
            }
            OrganizeAction::Pin => place.pinned.is_none().then_some(ThreadEvent::Pinned { at: now }),
            OrganizeAction::Unpin => place.pinned.is_some().then_some(ThreadEvent::Unpinned),
            OrganizeAction::Settle => place.settled.is_none().then_some(ThreadEvent::Settled { at: now }),
            OrganizeAction::Unsettle => place.settled.is_some().then_some(ThreadEvent::Unsettled),
            OrganizeAction::Archive => Some(ThreadEvent::Archived { at: now }),
            OrganizeAction::Unarchive => Some(ThreadEvent::Unarchived),
        };
        let Some(event) = event else { return Ok(()) };
        let ends_watches = matches!(event, ThreadEvent::Settled { .. } | ThreadEvent::Archived { .. });
        let renamed = matches!(event, ThreadEvent::Renamed { .. });
        self.log.publish_whole(event)?;
        if ends_watches {
            links::end_watches(&mut self.log);
        }
        // A title the user gives stands over one being written.
        if renamed {
            self.titling.stop(&mut self.log);
        }
        Ok(())
    }

    fn delete(&mut self, store: &Store) -> io::Result<At> {
        let at = self.log.delete(store)?;
        self.turn.delete();
        self.setup.delete();
        Ok(at)
    }
}

impl Record {
    fn open(stored: StoredThread, list: ListSender) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                work: Work::new(list.work_count()),
                checking: HashSet::new(),
                active_delegates: HashSet::new(),
                log: Log::open(stored, list),
                turn: TurnState::default(),
                commands: CommandsState::default(),
                setup: SetupState::default(),
                titling: TitlingState::default(),
                branch: BranchState::default(),
                terminals: TerminalsState::default(),
            })),
            natives: Natives::none(),
            forked: OnceLock::new(),
        }
    }

    /// The thread with its conversation, read back from its file first where it was set aside: for whatever reads an
    /// item or changes one. Blocks on the disk then, but reads outside the lock, which a long conversation would
    /// otherwise hold for as long as it takes to read, from everything else that needs the thread. One that cannot be
    /// read stays set aside, to be read at the next asking.
    fn lock(&self) -> LockedState<'_> {
        let mut state = self.peek();
        while let Some(aside) = state.log.aside() {
            drop(state);
            let read = aside.read();
            state = self.peek();
            if let Err(why) = state.log.bring_back(&aside, read) {
                eprintln!("lithiumd: cannot read the conversation of thread {}: {why}", state.log.thread().id.0);
                break;
            }
        }
        state
    }

    /// The thread as it is held, its conversation perhaps set aside as [`Snapshot::rest`] says: for whatever reads no
    /// item and changes none. One set aside has no item open.
    fn peek(&self) -> LockedState<'_> {
        // Nothing panics while the lock is held except on a bug that already corrupted the thread.
        LockedState(self.state.lock().expect("the thread record is consistent"))
    }

    /// `None` once the thread is deleted.
    fn follow(&self, state: &mut State) -> Option<Changes> {
        let count = state.log.count();
        Some(Changes { events: state.log.follow()?, thread: Arc::downgrade(&self.state), count })
    }

    /// What a follower is first shown, and the changes it is sent after, under one lock. The snapshot stands at the
    /// thread's count before the first of them.
    fn subscribe(&self) -> Option<(Snapshot, Changes)> {
        let inherited = fork::inherited(self);
        let mut state = self.lock();
        Some((state.shown(inherited)?, self.follow(&mut state)?))
    }

    /// An absolute path.
    fn folder(&self) -> String {
        self.peek().log.thread().folder.clone()
    }

    fn selection(&self) -> Option<Selection> {
        self.peek().log.thread().selection.clone()
    }

    fn latest_item(&self) -> Option<ItemId> {
        self.lock().log.thread().items.last().map(|item| item.id)
    }

    fn select(&self, selection: Selection) {
        let mut state = self.peek();
        if state.log.thread().selection.as_ref().is_some_and(|held| *held != selection) {
            state.log.publish(ThreadEvent::Selected { selection });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{Conversation, Fork, FromUser, TurnFuture};
    use crate::store::tests::TestDirectory;
    use crate::store::{Origin, Store, Worktree};
    use lithium_protocol::{
        AcceptedAnswers, ItemKind, ItemState, Limit, Limits, Pool, Question, Setting, TerminalNumber, UsedPercent,
        Window,
    };

    fn unlisted() -> ListSender {
        ListSender::new(1)
    }

    /// Its first turn starts a tool call and never ends, heeding no interrupt; its later turns answer at once.
    struct Stuck {
        turns: u32,
    }

    impl Agent for Stuck {
        fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            self.turns += 1;
            let first = self.turns == 1;
            Box::pin(async move {
                if first {
                    let _call = turn.start_item(ItemKind::ToolCall, "Bash sleep 60");
                    std::future::pending::<()>().await;
                }
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }
    }

    /// Its turn stops a second before its time to stop runs out, as on hearing late from its program.
    struct Slow;

    impl Agent for Slow {
        fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                if turn.from_user().await == FromUser::Interrupt {
                    tokio::time::sleep(STOP_WITHIN - Duration::from_secs(1)).await;
                }
                turn.complete(reply);
                Ok(())
            })
        }
    }

    /// Keeps a conversation of its provider's, as every agent that carries one on natively does, and answers at once.
    struct Keeps(&'static str);

    impl Agent for Keeps {
        fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                turn.keep(self.0);
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }
    }

    /// Made at its source's latest turn, a fork could carry on the source's own conversation whole; once the source
    /// runs on, that conversation holds what the fork never saw, which it would then quietly know.
    #[tokio::test]
    async fn a_fork_is_not_given_what_its_source_said_after_the_turn_it_was_forked_at() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let source = Thread::start(stored, store.clone(), Box::new(Keeps("kept")), unlisted(), Account::new(false));
        exchange(&source, "Before the fork").await;
        let reply = source.subscribe().unwrap().0.items[1].id;
        let point = source.fork().point(ForkAt::Reply(reply)).unwrap();
        let new = crate::store::NewThread {
            agent: "test".to_owned(),
            folder: "/".to_owned(),
            origin: Origin::default(),
            send_id: SendId::new().unwrap(),
            selection: None,
        };
        let kin = crate::store::Kin::Fork(point.from.clone(), point.first_item());
        let stored = store.create_thread(new, kin).unwrap();
        let given = Arc::new(Mutex::new(None));
        let seated = || Seated { agent: Box::new(Keeps("kept")), account: Account::new(false), chooses: false };
        let seating: Seating = Arc::new({
            let given = given.clone();
            move |_, conversation, _| {
                *given.lock().unwrap() = Some(conversation);
                Some(seated())
            }
        });
        let fork = Thread::seated(stored, store.clone(), seated(), seating, unlisted());
        fork.fork().carry_on_from(&point);

        exchange(&source, "After the fork").await;
        exchange(&fork, "The fork's own").await;

        let given = given.lock().unwrap().take().expect("the fork's first turn was given no conversation");
        let Conversation::Forked(Fork { native, history, .. }) = given else { panic!("not a fork's: {given:?}") };
        assert_eq!(native, None, "the fork was given its source's conversation as it stands after the fork");
        let history = history.expect("the fork was given nothing it was forked with");
        assert!(history.contains("Before the fork") && !history.contains("After the fork"), "{history}");
    }

    #[tokio::test]
    async fn a_thread_says_a_terminal_of_a_number_runs_while_any_of_that_number_does() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Thread::start(stored, store.clone(), Box::new(Slow), unlisted(), Account::new(false));
        let (_, mut events) = thread.subscribe().unwrap();
        let (one, two) = (TerminalNumber(1), TerminalNumber(2));

        // The first of number 1 says it ended after the second of that number began.
        use crate::terminal::Update::{Ended, Started};
        use lithium_protocol::TerminalId;
        thread.terminals().update(one, Started(TerminalId(1)));
        thread.terminals().update(two, Started(TerminalId(2)));
        thread.terminals().update(one, Started(TerminalId(3)));
        thread.terminals().update(one, Ended(TerminalId(1), Default::default()));
        let after_one = thread.subscribe().unwrap().0.terminals;
        thread.terminals().update(one, Ended(TerminalId(3), Default::default()));

        assert_eq!(after_one, [one, two], "the thread said a terminal ended while another of its number ran");
        let told: Vec<ThreadEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        let running = |number, running| ThreadEvent::Terminal { number, running, activity: None };
        assert_eq!(told, [running(one, true), running(two, true), running(one, false)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_turn_whose_agent_stops_late_but_in_time_ends_as_the_agent_ends_it() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Thread::start(stored, store.clone(), Box::new(Slow), unlisted(), Account::new(false));
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send(SentMessage::typed("First".to_owned())).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::ItemStarted { kind: ItemKind::AssistantText, .. }) {}

        thread.interrupt(ItemId(0));
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}

        let items = thread.snapshot().unwrap().items;
        let shown: Vec<_> = items.iter().map(|item| (item.kind, item.text.as_str(), item.state)).collect();
        assert!(
            matches!(
                shown[..],
                [
                    (ItemKind::UserMessage, "First", ItemState::Complete),
                    (ItemKind::AssistantText, "Answered", ItemState::Complete),
                    (ItemKind::Interruption, _, ItemState::Complete),
                ]
            ),
            "{shown:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_interrupted_agent_that_never_stops_leaves_its_tool_failed_and_the_next_message_answered() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let agent = Box::new(Stuck { turns: 0 });
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            agent,
            unlisted(),
            Account::new(false),
        );
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send(SentMessage::typed("First".to_owned())).unwrap();
        thread.send(SentMessage::typed("Second".to_owned())).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::ItemStarted { kind: ItemKind::ToolCall, .. }) {}

        thread.interrupt(ItemId(0));
        let both_turns = async {
            for _ in 0..2 {
                while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
            }
        };
        tokio::time::timeout(STOP_WITHIN * 2, both_turns).await.expect("the stuck turn blocked the next message");

        let items = thread.snapshot().unwrap().items;
        let shown: Vec<_> = items.iter().map(|item| (item.kind, item.text.as_str(), item.state)).collect();
        assert!(
            matches!(
                shown[..],
                [
                    (ItemKind::UserMessage, "First", ItemState::Complete),
                    (ItemKind::ToolCall, "Bash sleep 60", ItemState::Failed),
                    (ItemKind::Interruption, _, ItemState::Complete),
                    (ItemKind::UserMessage, "Second", ItemState::Complete),
                    (ItemKind::AssistantText, "Answered", ItemState::Complete),
                ]
            ),
            "{shown:?}"
        );
    }

    #[tokio::test]
    async fn a_change_made_after_the_store_closes_is_neither_applied_nor_sent() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let send_id = SendId::new().unwrap();
        let record =
            Arc::new(Record::open(store.create("test", "/", &Origin::default(), send_id).unwrap(), unlisted()));
        let (_, mut events) = record.subscribe().unwrap();

        store.close();
        let turn = TurnRecord(record.clone());
        turn.publish(ThreadEvent::TurnCompleted { at: None });
        turn.start(|item| ThreadEvent::ItemStarted {
            item,
            kind: ItemKind::AssistantText,
            text: "Too late".to_owned(),
            at: None,
        });

        let unchanged = Snapshot { started_by: Some(send_id), ..Snapshot::new(ThreadId(1), "test", "/") };
        assert_eq!(record.subscribe().unwrap().0, unchanged);
        assert!(events.try_recv().is_err(), "a client was sent a change the file never got");
    }

    struct Gated {
        gate: Arc<tokio::sync::Notify>,
        prompts: Arc<Mutex<Vec<String>>>,
    }

    impl Agent for Gated {
        fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            let first = {
                let mut prompts = self.prompts.lock().unwrap();
                prompts.push(format!("{start:?}"));
                prompts.len() == 1
            };
            Box::pin(async move {
                turn.taken_up();
                if first {
                    self.gate.notified().await;
                }
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }
    }

    fn gated(store: &Store) -> (Thread, Arc<tokio::sync::Notify>, Arc<Mutex<Vec<String>>>) {
        let (gate, prompts) = (Arc::new(tokio::sync::Notify::new()), Arc::new(Mutex::new(Vec::new())));
        let agent = Gated { gate: gate.clone(), prompts: prompts.clone() };
        (
            Thread::start(
                store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
                store.clone(),
                Box::new(agent),
                unlisted(),
                Account::new(false),
            ),
            gate,
            prompts,
        )
    }

    async fn waits(events: &mut Changes, text: &str) -> ItemId {
        loop {
            if let ThreadEvent::MessageWaiting { item, text: waiting, .. } = events.recv().await.unwrap()
                && waiting == text
            {
                return item;
            }
        }
    }

    // Closing the store waits for its writes, which need a thread of their own.
    #[tokio::test(flavor = "multi_thread")]
    async fn no_turn_starts_once_the_store_has_closed_and_the_message_waits_for_the_daemon_to_come_back() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, gate, prompts) = gated(&store);
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send(SentMessage::typed("First".to_owned())).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnStarted { .. }) {}
        thread.send(SentMessage::typed("Second".to_owned())).unwrap();
        waits(&mut events, "Second").await;

        store.close();
        gate.notify_one();
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        assert_eq!(*prompts.lock().unwrap(), [r#"Message("First")"#], "a turn started that the file never got");
        let id = thread.id();
        // A closed store keeps the directory until the daemon is gone, which here is once the thread is.
        drop((thread, events, store));
        let reopening = async {
            loop {
                match Store::open(&directory.0) {
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => tokio::task::yield_now().await,
                    reopened => break reopened.unwrap(),
                }
            }
        };
        let reopened = tokio::time::timeout(Duration::from_secs(5), reopening).await.expect("the state was kept");
        let waiting = reopened.load(id).unwrap().thread.waiting;
        assert_eq!(waiting.iter().map(|message| message.text.as_str()).collect::<Vec<_>>(), ["Second"]);
    }

    /// Its first turn waits for `gate`; it starts a turn by itself whenever `bell` rings, and notes in `opened` what
    /// opened each turn.
    struct Ringing {
        gate: Arc<tokio::sync::Notify>,
        bell: Arc<tokio::sync::Notify>,
        opened: Opened,
    }

    impl Agent for Ringing {
        fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            let first = {
                let mut opened = self.opened.lock().unwrap();
                opened.push(format!("{start:?}"));
                opened.len() == 1
            };
            Box::pin(async move {
                turn.taken_up();
                if first {
                    self.gate.notified().await;
                }
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }

        fn wake(&mut self) -> crate::agent::WakeFuture<'_> {
            Box::pin(async {
                self.bell.notified().await;
                "Rang".to_owned()
            })
        }
    }

    type Opened = Arc<Mutex<Vec<String>>>;

    fn ringing(store: &Store) -> (Thread, [Arc<tokio::sync::Notify>; 2], Opened) {
        let (gate, bell, opened) = (Arc::default(), Arc::default(), Arc::default());
        let agent = Ringing { gate: Arc::clone(&gate), bell: Arc::clone(&bell), opened: Arc::clone(&opened) };
        (
            Thread::start(
                store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
                store.clone(),
                Box::new(agent),
                unlisted(),
                Account::new(false),
            ),
            [gate, bell],
            opened,
        )
    }

    #[tokio::test]
    async fn a_message_is_taken_only_once_the_file_has_it_whole_across_a_daemon_that_ends_at_once_without_closing() {
        use crate::store::tests::{Fault, Faults, failing_thread};
        // How the daemon ended with the message: in a write that went as the fault says, or with the message whole in
        // the file and no one told; and whether the message is then the thread's.
        let ends = [
            ("refused", Some(Fault::Refused), false),
            ("cut short", Some(Fault::CutShort(10)), false),
            ("written", Some(Fault::Succeeds), true),
            ("written untold", None, true),
        ];
        for (how, fault, taken) in ends {
            let directory = TestDirectory::new();
            let first = SendId::new().unwrap();
            // Dropped without the store's closing, as a daemon that ends leaves the file.
            let (sent, told) = {
                let store = Store::open(&directory.0).unwrap();
                let faults = Faults::new(Mutex::new(fault.into_iter().collect()));
                let stored = failing_thread(&directory, &store, 1, faults);
                match fault {
                    Some(_) => {
                        let record = Record::open(stored, unlisted());
                        let (_, mut events) = record.subscribe().unwrap();
                        (
                            record
                                .lock()
                                .wait(SentMessage { send_id: first, ..SentMessage::typed("First") })
                                .map(|added| added.is_some()),
                            events.try_recv().is_ok(),
                        )
                    }
                    None => {
                        let waiting = ThreadEvent::MessageWaiting {
                            agent: None,
                            item: ItemId(0),
                            text: "First".to_owned(),
                            send_id: Some(first),
                            selection: None,
                            attachments: Vec::new(),
                            held: false,
                            unattended: false,
                            scheduled_task: None,
                        };
                        let mut file = std::fs::OpenOptions::new().append(true).open(directory.thread_file(1)).unwrap();
                        std::io::Write::write_all(&mut file, &lithium_protocol::encode(&waiting)).unwrap();
                        (Ok(true), false)
                    }
                }
            };
            let cut_short = !std::fs::read(directory.thread_file(1)).unwrap().ends_with(b"\n");
            let store = Store::open(&directory.0).unwrap();
            let record = Record::open(store.resume(store.load(ThreadId(1)).unwrap()), unlisted());
            let again = record
                .lock()
                .wait(SentMessage { send_id: first, ..SentMessage::typed("First") })
                .map(|added| added.is_some());
            let waiting: Vec<_> = record.subscribe().unwrap().0.waiting.iter().map(|message| message.send_id).collect();
            let file = std::fs::read_to_string(directory.thread_file(1)).unwrap();

            assert_eq!(sent.is_ok(), taken, "{how}: the message was taken otherwise than the file had it");
            assert_eq!(told, taken && fault.is_some(), "{how}: the thread's followers were told otherwise");
            assert_eq!(cut_short, matches!(fault, Some(Fault::CutShort(_))), "{how}: the file ends otherwise");
            assert_eq!(again, Ok(!taken), "{how}: the message sent again was taken twice, or not at all");
            assert_eq!(waiting, [Some(first)], "{how}");
            assert_eq!(file.matches(&first.to_string()).count(), 1, "{how}: {file}");
        }
    }

    #[tokio::test]
    async fn an_agent_that_woke_while_a_message_waited_takes_its_own_turn_before_the_message_is_answered() {
        // Both are ready at once, so an even choice between them would pass a single round half the time.
        for _ in 0..20 {
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let (thread, [gate, bell], opened) = ringing(&store);
            let (_, mut events) = thread.subscribe().unwrap();
            thread.send(SentMessage::typed("First".to_owned())).unwrap();
            while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnStarted { .. }) {}

            bell.notify_one();
            thread.send(SentMessage::typed("Second".to_owned())).unwrap();
            waits(&mut events, "Second").await;
            gate.notify_one();
            let three_turns = async {
                let mut completed = 0;
                while completed < 3 {
                    completed += usize::from(matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }));
                }
            };
            let ended = tokio::time::timeout(Duration::from_secs(5), three_turns).await;

            assert!(ended.is_ok(), "the turns did not all run: {:?}", opened.lock().unwrap());
            assert_eq!(*opened.lock().unwrap(), [r#"Message("First")"#, "Woke", r#"Message("Second")"#]);
            let items = thread.subscribe().unwrap().0.items;
            let kinds: Vec<_> = items.iter().map(|item| (item.kind, item.text.as_str())).collect();
            assert_eq!(
                kinds,
                [
                    (ItemKind::UserMessage, "First"),
                    (ItemKind::AssistantText, "Answered"),
                    (ItemKind::Wake, "Rang"),
                    (ItemKind::AssistantText, "Answered"),
                    (ItemKind::UserMessage, "Second"),
                    (ItemKind::AssistantText, "Answered"),
                ]
            );
        }
    }

    // Closing the store waits for its writes, which need a thread of their own.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_that_wakes_once_the_store_has_closed_starts_no_turn() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, [_, bell], opened) = ringing(&store);

        store.close();
        bell.notify_one();
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        assert!(opened.lock().unwrap().is_empty(), "a turn started that the file never got");
        assert_eq!(thread.subscribe().unwrap().0.items, []);
    }

    struct Panicking {
        asked: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Agent for Panicking {
        fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }

        fn wake(&mut self) -> crate::agent::WakeFuture<'_> {
            self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                // Yielding first lets a thread that asked again at once be seen asking, rather than hang the test.
                tokio::task::yield_now().await;
                panic!("the agent lost its place");
            })
        }
    }

    #[tokio::test]
    async fn an_agent_that_panics_waiting_to_wake_still_answers_and_is_asked_again_only_after_a_turn() {
        use std::sync::atomic::Ordering::SeqCst;
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let asked = Arc::<std::sync::atomic::AtomicUsize>::default();
        let agent = Panicking { asked: Arc::clone(&asked) };
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(agent),
            unlisted(),
            Account::new(false),
        );
        let (_, mut events) = thread.subscribe().unwrap();
        let asked_at_least = |times| {
            let asked = Arc::clone(&asked);
            async move {
                while asked.load(SeqCst) < times {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                asked.load(SeqCst)
            }
        };

        let before = asked_at_least(1).await;
        thread.send(SentMessage::typed("First".to_owned())).unwrap();
        let answered = async {
            while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
            asked_at_least(2).await
        };
        let after = tokio::time::timeout(Duration::from_secs(5), answered).await;

        assert_eq!((before, after), (1, Ok(2)), "the agent was asked to wake again before it took a turn");
        let items = thread.subscribe().unwrap().0.items;
        assert_eq!(items.iter().map(|item| item.text.as_str()).collect::<Vec<_>>(), ["First", "Answered"]);
    }

    /// Takes a message into the turn as soon as it is offered one, unless it is [`UNREAD`], which its program never takes
    /// in; its turns run until the user interrupts them.
    struct Steered {
        given: Arc<Mutex<Vec<String>>>,
    }

    const UNREAD: &str = "Unread";

    impl Agent for Steered {
        fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                if let TurnStart::Message(text) = start {
                    self.given.lock().unwrap().push(text.to_owned());
                }
                turn.handing_over()?;
                let reply = turn.start_item(ItemKind::AssistantText, "Working");
                loop {
                    match turn.from_user().await {
                        FromUser::Interrupt => break,
                        FromUser::Steer(message) => {
                            if let Some(steer) = turn.steer(message) {
                                self.given.lock().unwrap().push(format!("steered {}", steer.text));
                                if steer.text != UNREAD {
                                    turn.steered(message);
                                }
                            }
                        }
                        FromUser::ReadNow(message) => turn.restart_with(message),
                        _ => {}
                    }
                }
                turn.complete(reply);
                Ok(())
            })
        }
    }

    async fn steering(store: &Store) -> (Thread, Arc<Mutex<Vec<String>>>, Changes, ItemId) {
        let given = Arc::new(Mutex::new(Vec::new()));
        let agent = Steered { given: Arc::clone(&given) };
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Thread::start(stored, store.clone(), Box::new(agent), unlisted(), Account::new(false));
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send(SentMessage::typed("First".to_owned())).unwrap();
        let mut turn = None;
        loop {
            match events.recv().await.unwrap() {
                ThreadEvent::TurnStarted { message, .. } => turn = Some(message),
                ThreadEvent::ItemStarted { .. } => break,
                _ => {}
            }
        }
        (thread, given, events, turn.unwrap())
    }

    async fn turn_ends(events: &mut Changes) -> Vec<ItemId> {
        let mut started = Vec::new();
        loop {
            match events.recv().await.unwrap() {
                ThreadEvent::TurnStarted { message, .. } => started.push(message),
                ThreadEvent::TurnCompleted { .. } => return started,
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn a_message_sent_into_the_running_turn_joins_it_and_is_never_given_again() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, given, mut events, turn) = steering(&store).await;

        thread.send(SentMessage { steer: Some(turn), ..SentMessage::typed("Second".to_owned()) }).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::Steered { .. }) {}
        thread.send(SentMessage { steer: Some(turn), ..SentMessage::typed("/compact".to_owned()) }).unwrap();
        thread.interrupt(turn);
        let started = turn_ends(&mut events).await;
        let command = thread.subscribe().unwrap().0.running_turn;
        thread.interrupt(command.unwrap());
        let started = [started, turn_ends(&mut events).await].concat();
        let ended = thread.stop().await;
        let closed = store.close();
        drop((thread, store));
        let store = Store::open(&directory.0).unwrap();
        let loaded = Record::open(store.resume(store.load(ThreadId(1)).unwrap()), unlisted()).subscribe().unwrap().0;

        assert_eq!(*given.lock().unwrap(), ["First", "steered Second", "/compact"]);
        assert_eq!(started, [command.unwrap()], "a turn other than the command's started after the first");
        let users: Vec<_> = loaded
            .items
            .iter()
            .filter(|item| item.kind == ItemKind::UserMessage)
            .map(|item| item.text.as_str())
            .collect();
        assert_eq!(users, ["First", "Second", "/compact"]);
        assert!(loaded.waiting.is_empty(), "a message waits again: {:?}", loaded.waiting);
        assert!(ended && closed);
    }

    #[tokio::test]
    async fn the_agent_is_given_a_waiting_message_as_edited_and_never_one_removed() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, given, events, turn) = steering(&store).await;

        thread.send(SentMessage::typed("Second".to_owned())).unwrap();
        thread.send(SentMessage::typed("Third".to_owned())).unwrap();
        let waiting: Vec<ItemId> = thread.subscribe().unwrap().0.waiting.iter().map(|message| message.id).collect();
        thread.edit_waiting(waiting[0], "Second, edited".to_owned()).unwrap();
        thread.remove_waiting(waiting[1]).unwrap();
        assert!(thread.edit_waiting(turn, "First, edited".to_owned()).is_err());
        assert!(thread.remove_waiting(turn).is_err());
        let ended = thread.stop().await;
        let closed = store.close();
        drop((thread, store, events));
        let store = Store::open(&directory.0).unwrap();
        let thread = Thread::start(
            store.resume(store.load(ThreadId(1)).unwrap()),
            store.clone(),
            Box::new(Steered { given: Arc::clone(&given) }),
            unlisted(),
            Account::new(false),
        );
        let (snapshot, mut events) = thread.subscribe().unwrap();
        let next = snapshot.running_turn;
        let next = match next {
            Some(next) => next,
            None => loop {
                if let ThreadEvent::TurnStarted { message, .. } = events.recv().await.unwrap() {
                    break message;
                }
            },
        };
        thread.interrupt(next);
        turn_ends(&mut events).await;

        assert_eq!(*given.lock().unwrap(), ["First", "Second, edited"]);
        let texts: Vec<_> = thread.subscribe().unwrap().0.items.into_iter().map(|item| item.text.clone()).collect();
        assert!(
            texts.contains(&"First".to_owned()) && !texts.iter().any(|text| text.starts_with("Third")),
            "{texts:?}"
        );
        assert!(thread.subscribe().unwrap().0.waiting.is_empty());
        assert!(ended && closed && thread.stop().await);
    }

    #[tokio::test]
    async fn a_message_the_agent_holds_unread_is_answered_next_once_sent_now_and_no_other_is_held() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, given, mut events, turn) = steering(&store).await;
        thread.send(SentMessage::typed("Queued".to_owned())).unwrap();
        thread.send(SentMessage { steer: Some(turn), ..SentMessage::typed(UNREAD.to_owned()) }).unwrap();
        let unread = loop {
            if let ThreadEvent::Steering { message } = events.recv().await.unwrap() {
                break message;
            }
        };

        thread.send_now(unread, turn);
        turn_ends(&mut events).await;
        let answered = loop {
            if let ThreadEvent::TurnStarted { message, .. } = events.recv().await.unwrap() {
                break message;
            }
        };
        let waiting = thread.subscribe().unwrap().0.waiting;
        assert!(thread.stop().await);

        assert_eq!(answered, unread, "the message sent now was not the next answered");
        assert_eq!(*given.lock().unwrap(), ["First", "steered Unread", UNREAD]);
        assert!(matches!(&waiting[..], [queued] if queued.text == "Queued" && !queued.held), "{waiting:?}");
    }

    #[tokio::test]
    async fn a_message_the_agent_had_yet_to_take_in_as_the_daemon_stopped_is_answered_once_it_comes_back() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, given, mut events, turn) = steering(&store).await;
        thread.send(SentMessage { steer: Some(turn), ..SentMessage::typed(UNREAD.to_owned()) }).unwrap();
        let unread = loop {
            if let ThreadEvent::Steering { message } = events.recv().await.unwrap() {
                break message;
            }
        };
        assert!(thread.edit_waiting(unread, "Changed".to_owned()).is_err(), "the agent's program has it as it was");
        assert!(thread.stop().await && store.close());
        drop((thread, store, events));

        let store = Store::open(&directory.0).unwrap();
        let stored = store.resume(store.load(ThreadId(1)).unwrap());
        let agent = Steered { given: Arc::clone(&given) };
        let thread = Thread::start(stored, store.clone(), Box::new(agent), unlisted(), Account::new(false));
        let mut events = thread.subscribe().unwrap().1;
        while thread.subscribe().unwrap().0.running_turn != Some(unread) {
            events.recv().await.unwrap();
        }

        assert_eq!(*given.lock().unwrap(), ["First", "steered Unread", "Unread"]);
        assert!(thread.subscribe().unwrap().0.waiting.is_empty());
        assert!(thread.stop().await && store.close());
    }

    struct Listening {
        heard: Arc<Mutex<Vec<FromUser>>>,
        fails_when_interrupted: bool,
    }

    impl Agent for Listening {
        fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let _request = turn.ask("Bash ls", None, None, AcceptedAnswers::default()).await;
                loop {
                    let action = turn.from_user().await;
                    self.heard.lock().unwrap().push(action.clone());
                    if action == FromUser::Interrupt {
                        return match self.fails_when_interrupted {
                            true => Err(TurnFailed("The agent's program stopped.".to_owned())),
                            false => Ok(()),
                        };
                    }
                }
            })
        }
    }

    #[tokio::test]
    async fn only_the_waiting_operation_receives_a_private_reply() {
        use crate::private_prompt::{PrivatePrompt, ask};
        use lithium_protocol::SecretValue;

        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let agent = Listening { heard: heard.clone(), fails_when_interrupted: false };
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Thread::start(stored, store.clone(), Box::new(agent), unlisted(), Account::new(false));
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send(SentMessage::typed("Set up")).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::Asked { .. }) {}

        let marker = "private-test-value";
        let prompt = PrivatePrompt { title: "Key".into(), description: "Store in .env".into(), secret: true };
        let answer = async {
            while !matches!(events.recv().await.unwrap(), ThreadEvent::PrivateRequest { request: Some(_) }) {}
            let request = thread.subscribe().unwrap().0.private_request.unwrap();
            thread.reply_privately(request.id, Some(SecretValue(marker.to_owned())));
        };
        let (result, ()) = tokio::join!(ask(&thread, prompt), answer);
        assert_eq!(result.unwrap().as_deref(), Some(marker));
        thread.interrupt_running();
        loop {
            let event = events.recv().await.unwrap();
            assert!(!serde_json::to_string(&event).unwrap().contains(marker));
            if matches!(event, ThreadEvent::TurnCompleted { .. }) {
                break;
            }
        }
        assert_eq!(*heard.lock().unwrap(), [FromUser::Interrupt]);
        assert!(thread.stop().await && store.close());
        assert!(!directory.changes(thread.id().0).iter().any(|line| line.contains(marker)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_agent_hears_what_the_user_did_in_the_order_the_record_has_it() {
        answer_and_interrupt_at_once(false).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_that_ends_on_hearing_the_interrupt_ends_as_interrupted() {
        answer_and_interrupt_at_once(true).await;
    }

    async fn answer_and_interrupt_at_once(fails_when_interrupted: bool) {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let agent = Listening { heard: heard.clone(), fails_when_interrupted };
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Arc::new(Thread::start(stored, store.clone(), Box::new(agent), unlisted(), Account::new(false)));
        let (_, mut events) = thread.subscribe().unwrap();

        let (ask_answer, next_request) = std::sync::mpsc::channel::<ItemId>();
        let start_race = Arc::new(std::sync::Barrier::new(2));
        let (finished, done) = std::sync::mpsc::channel();
        let answering = std::thread::spawn({
            let (thread, start_race) = (thread.clone(), start_race.clone());
            move || {
                while let Ok(request) = next_request.recv() {
                    start_race.wait();
                    thread.answer(request, Answer::Allow);
                    finished.send(()).unwrap();
                }
            }
        });

        // The two meet in a window of a few instructions, which enough rounds are all but certain to hit.
        for _ in 0..3000 {
            thread.send(SentMessage::typed("List".to_owned())).unwrap();
            let (mut turn, mut request) = (None, None);
            while request.is_none() {
                match events.recv().await.unwrap() {
                    ThreadEvent::TurnStarted { message, .. } => turn = Some(message),
                    ThreadEvent::Asked { item, .. } => request = Some(item),
                    _ => {}
                }
            }
            let (turn, request) = (turn.unwrap(), request.unwrap());
            heard.lock().unwrap().clear();
            ask_answer.send(request).unwrap();
            start_race.wait();
            thread.interrupt(turn);
            done.recv().expect("the answering thread stopped");
            while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}

            let (answered, ended) = thread
                .read(|record| {
                    let mut items = record.items.iter().rev();
                    let answer = items.clone().find(|item| item.id == request).unwrap();
                    let end = items.find(|item| item.kind != ItemKind::PermissionRequest);
                    (answer.state == ItemState::Complete, end.map(|item| item.kind))
                })
                .unwrap();
            let heard = heard.lock().unwrap().clone();
            let expected: &[FromUser] = if answered {
                &[FromUser::Answer { request, answer: Answer::Allow }, FromUser::Interrupt]
            } else {
                &[FromUser::Interrupt]
            };
            assert_eq!(heard, expected, "the agent heard otherwise than the record has it");
            assert_eq!(ended, Some(ItemKind::Interruption), "the turn did not end as interrupted");
        }
        drop(ask_answer);
        answering.join().unwrap();
    }

    struct Questioning {
        heard: Arc<Mutex<Vec<FromUser>>>,
    }

    impl Agent for Questioning {
        fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let _request = turn.ask("Bash ls", None, None, AcceptedAnswers::default()).await;
                let choice =
                    |label: &str| lithium_protocol::Choice { label: label.to_owned(), description: String::new() };
                let question = Question {
                    header: "Library".to_owned(),
                    text: "Which library?".to_owned(),
                    choices: vec![choice("date-fns"), choice("Luxon")],
                    several: false,
                };
                let _questions = turn.ask_questions(vec![question]);
                loop {
                    let action = turn.from_user().await;
                    self.heard.lock().unwrap().push(action.clone());
                    if action == FromUser::Interrupt {
                        return Ok(());
                    }
                }
            })
        }
    }

    #[tokio::test]
    async fn only_replies_that_fit_reach_questions_and_only_answers_reach_requests() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let agent = Box::new(Questioning { heard: heard.clone() });
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            agent,
            unlisted(),
            Account::new(false),
        );
        let (_, mut events) = thread.subscribe().unwrap();
        let asked = async |events: &mut Changes| {
            while !matches!(events.recv().await.unwrap(), ThreadEvent::Questioned { .. }) {}
        };

        thread.send(SentMessage::typed("First".to_owned())).unwrap();
        asked(&mut events).await;
        let (request, questions) = (ItemId(1), ItemId(2));
        thread.answer(questions, Answer::Allow);
        thread.reply(request, 0, vec![Reply::Chose(vec![0])]);
        let unfit = [
            (0, vec![Reply::Chose(vec![2])]),
            (0, vec![Reply::Chose(vec![0, 1])]),
            (0, vec![Reply::Wrote(" ".into())]),
            (0, vec![Reply::Chose(vec![1]), Reply::Chose(vec![0])]),
            (1, vec![Reply::Chose(vec![0])]),
        ];
        for (first, replies) in unfit {
            thread.reply(questions, first, replies);
        }
        let open = thread.subscribe().unwrap().0.items.iter().filter(|item| item.state == ItemState::Open).count();
        thread.reply(questions, 0, vec![Reply::Chose(vec![1])]);
        // A second reply that would fit, to a question replied to already.
        thread.reply(questions, 0, vec![Reply::Chose(vec![0])]);
        thread.interrupt(ItemId(0));
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
        thread.send(SentMessage::typed("Second".to_owned())).unwrap();
        asked(&mut events).await;
        thread.interrupt(ItemId(4));
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}

        assert_eq!(open, 2, "something the user did not mean was answered");
        let replied = FromUser::Reply { questions, replies: vec![Reply::Chose(vec![1])] };
        assert_eq!(*heard.lock().unwrap(), [replied, FromUser::Interrupt, FromUser::Interrupt]);
        let items = thread.subscribe().unwrap().0.items;
        let states: Vec<_> = items.iter().map(|item| (item.kind, item.state)).collect();
        assert_eq!(
            states,
            [
                (ItemKind::UserMessage, ItemState::Complete),
                (ItemKind::PermissionRequest, ItemState::Failed),
                (ItemKind::Question, ItemState::Complete),
                (ItemKind::Interruption, ItemState::Complete),
                (ItemKind::UserMessage, ItemState::Complete),
                (ItemKind::PermissionRequest, ItemState::Failed),
                (ItemKind::Question, ItemState::Failed),
                (ItemKind::Interruption, ItemState::Complete),
            ]
        );
    }

    #[tokio::test]
    async fn an_interrupt_naming_a_message_that_waits_never_stops_its_turn() {
        // The turn before ends as the interrupt comes, so whether it would carry forward is down to which the thread's
        // task notices first; enough tries make a carried interrupt all but certain to show.
        for _ in 0..40 {
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let (thread, gate, _) = gated(&store);
            let (_, mut events) = thread.subscribe().unwrap();
            thread.send(SentMessage::typed("First".to_owned())).unwrap();
            thread.send(SentMessage::typed("Second".to_owned())).unwrap();
            let second = waits(&mut events, "Second").await;

            gate.notify_one();
            thread.interrupt(second);
            let mut completed = 0;
            while completed < 2 {
                completed += usize::from(matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }));
            }

            let items = thread.subscribe().unwrap().0.items;
            let kinds: Vec<_> = items.iter().map(|item| (item.kind, item.state)).collect();
            assert!(!kinds.iter().any(|(kind, _)| *kind == ItemKind::Interruption), "{items:#?}");
        }
    }

    /// Says when it is dropped, as dropping an agent ends its program.
    struct Running {
        dropped: Option<oneshot::Sender<()>>,
    }

    impl Agent for Running {
        fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let _call = turn.start_item(ItemKind::ToolCall, "Bash sleep 60");
                std::future::pending().await
            })
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.dropped.take().map(|dropped| dropped.send(()));
        }
    }

    #[tokio::test]
    async fn a_thread_deleted_as_its_turn_runs_stops_its_agent_and_takes_no_more_changes() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (dropped, is_dropped) = oneshot::channel();
        let agent = Box::new(Running { dropped: Some(dropped) });
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            agent,
            unlisted(),
            Account::new(false),
        );
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send(SentMessage::typed("First".to_owned())).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::ItemStarted { kind: ItemKind::ToolCall, .. }) {}

        thread.delete(store.clone()).await.unwrap();
        thread.stop().await;
        let mut is_dropped = is_dropped;
        let agent_dropped = is_dropped.try_recv().is_ok();
        thread.send(SentMessage::typed("After".to_owned())).unwrap();
        thread.interrupt(ItemId(0));
        let after = tokio::time::timeout(Duration::from_secs(5), events.recv()).await;

        assert!(agent_dropped, "the deleted thread's agent was not dropped by the time it was stopped");
        assert_eq!(after, Ok(Err(broadcast::error::RecvError::Closed)), "the deleted thread's changes did not end");
        assert!(!directory.thread_file(1).exists(), "the thread's file is still there");
        assert!(thread.subscribe().is_none(), "the deleted thread can be opened");
        assert!(thread.delete(store.clone()).await.is_err(), "the thread was deleted twice");
        assert!(store.close(), "the store does not say the disk has every change");
    }

    #[tokio::test]
    async fn a_follower_hears_the_thread_after_another_leaves_and_so_does_one_who_follows_once_all_have_left() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(crate::TestAgent::new(Duration::ZERO)),
            unlisted(),
            Account::new(false),
        );
        let reply = async |events: &mut Changes| {
            loop {
                let event = tokio::time::timeout(Duration::from_secs(5), events.recv()).await;
                if let ThreadEvent::TurnCompleted { .. } =
                    event.expect("the follower heard no end of the turn").unwrap()
                {
                    break;
                }
            }
        };
        let ((_, first), (_, mut second)) = (thread.subscribe().unwrap(), thread.subscribe().unwrap());

        drop(first);
        thread.send(SentMessage::typed("First".to_owned())).unwrap();
        reply(&mut second).await;
        drop(second);
        let (_, mut third) = thread.subscribe().unwrap();
        thread.send(SentMessage::typed("Second".to_owned())).unwrap();
        reply(&mut third).await;
    }

    /// Writes faster than text is told, pauses, then uses a tool and writes on.
    struct Streaming(Arc<tokio::sync::Notify>);

    impl Agent for Streaming {
        fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let write = |turn: &mut Turn, pieces: [&str; 4]| {
                    let reply = turn.start_item(ItemKind::AssistantText, pieces[0]);
                    pieces[1..].iter().for_each(|piece| turn.append(&reply, piece));
                    reply
                };
                let before = write(turn, ["I ", "will ", "look", "."]);
                self.0.notified().await;
                turn.append(&before, " Now");
                turn.append(&before, ".");
                turn.say(ItemKind::ToolCall, "ls");
                let after = write(turn, ["It ", "is ", "all ", "here."]);
                turn.complete(before);
                turn.complete(after);
                Ok(())
            })
        }
    }

    /// Text held back that is never told, or told after what came next, leaves a reply that reads as if it were right.
    #[tokio::test]
    async fn a_follower_is_told_the_whole_of_a_reply_as_it_pauses_and_before_whatever_comes_after_it() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let go_on = Arc::new(tokio::sync::Notify::new());
        let agent = Box::new(Streaming(go_on.clone()));
        let thread = Thread::start(stored, store.clone(), agent, unlisted(), Account::new(false));
        let (mut held, mut events) = thread.subscribe().unwrap();
        thread.send(SentMessage::typed("Look".to_owned())).unwrap();
        let mut until = async |found: &dyn Fn(&Snapshot) -> bool| {
            while !found(&held) {
                let event = tokio::time::timeout(Duration::from_secs(5), events.recv()).await;
                held.apply(&event.expect("the follower was left without the rest").unwrap());
            }
            held.items.iter().map(|item| item.text.clone()).collect::<Vec<_>>()
        };

        let paused = until(&|held| held.items.last().is_some_and(|item| item.text.ends_with('.'))).await;
        assert_eq!(paused, ["Look", "I will look."]);

        go_on.notify_one();
        let called = until(&|held| held.items.iter().any(|item| item.kind == ItemKind::ToolCall)).await;
        assert_eq!(called, ["Look", "I will look. Now.", "ls"]);

        let ended = until(&|held| held.turns.len() == held.turn_ends.len() && !held.turns.is_empty()).await;
        assert_eq!(ended, ["Look", "I will look. Now.", "ls", "It is all here."]);
    }

    /// Set aside while its file lacks a change, or shown before it is read back, a conversation comes up short of
    /// what was said, and nothing tells the user.
    #[tokio::test]
    async fn a_conversation_set_aside_once_no_one_follows_comes_back_whole_and_carries_on() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(crate::TestAgent::new(Duration::ZERO)),
            unlisted(),
            Account::new(false),
        );
        let said = |thread: &Snapshot| thread.items.iter().map(|item| item.text.clone()).collect::<Vec<_>>();
        let reply = crate::test_agent::REPLY;

        exchange(&thread, "First").await;
        assert!(thread.record.peek().log.aside().is_some(), "an idle thread no one follows kept its conversation");
        let (opened, following) = thread.subscribe().unwrap();
        exchange(&thread, "Second").await;
        assert!(thread.record.peek().log.aside().is_none(), "a followed thread's conversation was set aside");
        drop(following);
        exchange(&thread, "Third").await;

        assert_eq!(said(&opened), ["First", reply]);
        let whole = thread.snapshot().unwrap();
        assert_eq!(said(&whole), ["First", reply, "Second", reply, "Third", reply]);
        assert_eq!(whole.items, store.load(thread.id()).unwrap().thread.items);
    }

    #[tokio::test]
    async fn where_a_deleted_threads_folder_stands_reaches_no_one() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let list = ListSender::new(16);
        let mut listed = list.subscribe();
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(crate::TestAgent::new(Duration::ZERO)),
            list,
            Account::new(false),
        );
        thread.delete(store.clone()).await.unwrap();
        thread.stop().await;
        while listed.try_recv().is_ok() {}

        thread.set_head(Some(Head::Branch("main".to_owned())));

        assert_eq!(listed.try_recv(), Err(broadcast::error::TryRecvError::Empty), "the list heard of a deleted thread");
    }

    /// Its program, handed the first message, begins a turn by itself before taking the message up, once `gate` lets
    /// it; that turn and every later one answer at once.
    struct Overtaken {
        gate: Arc<tokio::sync::Notify>,
        opened: Opened,
        began: bool,
    }

    impl Agent for Overtaken {
        fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let first = self.opened.lock().unwrap().is_empty();
                if first {
                    turn.handing_over()?;
                }
                self.opened.lock().unwrap().push(format!("{start:?}"));
                if first {
                    self.gate.notified().await;
                    if turn.woke_first() {
                        self.began = true;
                        return Ok(());
                    }
                }
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }

        fn wake(&mut self) -> crate::agent::WakeFuture<'_> {
            Box::pin(async {
                if !std::mem::take(&mut self.began) {
                    std::future::pending::<()>().await;
                }
                "Began".to_owned()
            })
        }
    }

    async fn overtaken(
        store: &Store,
        folder: &str,
        origin: &Origin,
    ) -> (Thread, Arc<tokio::sync::Notify>, Opened, Changes) {
        let (gate, opened) = (Arc::<tokio::sync::Notify>::default(), Opened::default());
        let agent = Overtaken { gate: Arc::clone(&gate), opened: Arc::clone(&opened), began: false };
        let thread = Thread::start(
            store.create("test", folder, origin, SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(agent),
            unlisted(),
            Account::new(false),
        );
        let (_, events) = thread.subscribe().unwrap();
        thread.send(SentMessage::typed("First".to_owned())).unwrap();
        while opened.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        (thread, gate, opened, events)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_deleted_between_a_hand_over_and_its_take_up_leaves_nothing_to_load() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, _gate, _, mut events) = overtaken(&store, "/", &Origin::default()).await;
        let file = std::fs::read_to_string(directory.thread_file(thread.id().0)).unwrap();

        thread.delete(store.clone()).await.unwrap();
        let ended = thread.stop().await;
        let closed = store.close();
        drop((thread, store));
        let mut loaded = Vec::new();
        Store::open(&directory.0).unwrap().load_threads(|thread| loaded.push(thread.is_ok())).unwrap();

        assert!(file.contains("handed_over"), "the hand-over was not recorded before the deletion: {file}");
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, ThreadEvent::TurnStarted { .. }), "a turn opened for the message handed over");
        }
        assert!(ended && closed);
        assert_eq!(loaded, Vec::<bool>::new(), "a thread was left to load");
    }

    fn shown(thread: &Thread) -> Vec<(ItemKind, String)> {
        thread.subscribe().unwrap().0.items.into_iter().map(|item| (item.kind, item.text.clone())).collect()
    }

    #[tokio::test]
    async fn a_turn_set_aside_as_the_agent_woke_first_leaves_no_trace_and_its_message_is_answered_after() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, gate, opened, mut events) = overtaken(&store, "/", &Origin::default()).await;

        let waiting = thread.subscribe().unwrap().0.waiting;
        gate.notify_one();
        let mut completed = 0;
        while completed < 2 {
            completed += usize::from(matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }));
        }

        assert_eq!(waiting.iter().map(|message| message.text.as_str()).collect::<Vec<_>>(), ["First"]);
        assert_eq!(*opened.lock().unwrap(), [r#"Message("First")"#, "Woke", r#"Message("First")"#]);
        let answered = |text: &str| (ItemKind::AssistantText, text.to_owned());
        assert_eq!(
            shown(&thread),
            [
                (ItemKind::Wake, "Began".to_owned()),
                answered("Answered"),
                (ItemKind::UserMessage, "First".to_owned()),
                answered("Answered")
            ]
        );
    }

    #[tokio::test]
    async fn a_message_being_handed_over_can_be_interrupted_and_its_turn_is_then_not_set_aside() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, gate, opened, mut events) = overtaken(&store, "/", &Origin::default()).await;

        thread.interrupt(ItemId(0));
        gate.notify_one();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}

        assert_eq!(*opened.lock().unwrap(), [r#"Message("First")"#]);
        let items = shown(&thread);
        assert!(
            matches!(&items[..], [(ItemKind::UserMessage, sent), (ItemKind::AssistantText, reply), (ItemKind::Interruption, _)]
            if sent == "First" && reply == "Answered"),
            "{items:?}"
        );
    }

    #[tokio::test]
    async fn a_message_handed_over_before_the_agent_woke_is_answered_though_its_folder_goes_meanwhile() {
        let (directory, folder) = (TestDirectory::new(), TestDirectory::new());
        std::fs::create_dir_all(&folder.0).unwrap();
        let store = Store::open(&directory.0).unwrap();
        let (thread, gate, opened, mut events) =
            overtaken(&store, folder.0.to_str().unwrap(), &Origin::default()).await;

        std::fs::remove_dir(&folder.0).unwrap();
        gate.notify_one();
        let mut completed = 0;
        while completed < 2 {
            completed += usize::from(matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }));
        }

        assert_eq!(*opened.lock().unwrap(), [r#"Message("First")"#, "Woke", r#"Message("First")"#]);
        let answered = |text: &str| (ItemKind::AssistantText, text.to_owned());
        let conversation = [
            (ItemKind::Wake, "Began".to_owned()),
            answered("Answered"),
            (ItemKind::UserMessage, "First".to_owned()),
            answered("Answered"),
        ];
        assert_eq!(shown(&thread), conversation);
    }

    // Closing the store waits for its writes, which need a thread of their own.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_handed_over_as_the_daemon_stopped_is_never_given_again_and_says_so() {
        let made = Worktree { path: "/".to_owned(), branch: "lithium-1".to_owned(), repository: "/.git".to_owned() };
        let started_at = Some("0123456789abcdef0123456789abcdef01234567".to_owned());
        for origin in [Origin::default(), Origin { worktree: Some(made), started_at, ..Origin::default() }] {
            let worktree = origin.worktree.as_ref();
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let (thread, gate, _, _) = overtaken(&store, "/", &origin).await;
            let id = thread.id();
            thread.send(SentMessage::typed("Second".to_owned())).unwrap();
            store.close();
            // Lets the agent's turn end, and with it the thread's hold on the store.
            gate.notify_one();
            drop((thread, store));

            let reopening = async {
                loop {
                    match Store::open(&directory.0) {
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => tokio::task::yield_now().await,
                        reopened => break reopened.unwrap(),
                    }
                }
            };
            let store = tokio::time::timeout(Duration::from_secs(5), reopening).await.expect("the state was kept");
            let loaded = store.load(id).unwrap();
            let read = crate::store::read_thread(id, &std::fs::read(directory.thread_file(id.0)).unwrap()).unwrap();
            assert_eq!((read.worktree, &read), (worktree.is_some(), &loaded.thread), "in a worktree: {worktree:?}");
            assert!(loaded.handed.is_some(), "the hand-over was not read back, in a worktree: {worktree:?}");
            assert_eq!(loaded.origin, origin, "in a worktree: {worktree:?}");
            let stored = store.resume(loaded);
            let (gate, opened) = (Arc::<tokio::sync::Notify>::default(), Opened::default());
            let agent = Ringing { gate: Arc::clone(&gate), bell: Arc::default(), opened: Arc::clone(&opened) };
            let reopened = Thread::start(stored, store.clone(), Box::new(agent), unlisted(), Account::new(false));
            let (_, mut events) = reopened.subscribe().unwrap();
            gate.notify_one();
            while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}

            assert_eq!(*opened.lock().unwrap(), [r#"Message("Second")"#], "the message handed over was given again");
            assert_eq!(
                shown(&reopened),
                [
                    (ItemKind::UserMessage, "First".to_owned()),
                    (ItemKind::Failure, HANDED_BEFORE_STOPPING.to_owned()),
                    (ItemKind::UserMessage, "Second".to_owned()),
                    (ItemKind::AssistantText, "Answered".to_owned()),
                ]
            );
        }
    }

    struct Saying {
        said: std::collections::VecDeque<(Settings, Vec<Limit>)>,
    }

    impl Agent for Saying {
        fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            let (settings, limits) = self.said.pop_front().unwrap_or_default();
            Box::pin(async move {
                turn.settings(settings);
                turn.account().hear(limits);
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }
    }

    fn saying(store: &Store, account: &Account, said: Vec<(Settings, Vec<Limit>)>) -> Thread {
        let agent = Saying { said: said.into() };
        Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(agent),
            unlisted(),
            account.clone(),
        )
    }

    async fn exchange(thread: &Thread, text: &str) {
        let mut events = thread.events().unwrap();
        thread.send(SentMessage::typed(text.to_owned())).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
    }

    fn settings(model: &str, mode: &str) -> Settings {
        Settings { model: Setting::new(model), mode: Setting::new(mode), runtime_mode: None, plan: false }
    }

    fn window(minutes: u32) -> Window {
        Window { minutes: std::num::NonZeroU32::new(minutes).unwrap(), models: None }
    }

    fn limit(minutes: u32, used: Option<u8>) -> Limit {
        let used = used.map(|used| UsedPercent::try_from(used).unwrap());
        Limit::new(window(minutes), used, Some(1_800_000_000)).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_a_thread_runs_on_is_recorded_once_for_each_change_and_is_there_when_it_is_opened_again() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let said = vec![
            (settings("model one", "default"), Vec::new()),
            (settings("model one", "default"), Vec::new()),
            (Settings { mode: Setting::new("plan"), ..Settings::default() }, Vec::new()),
            (Settings::default(), Vec::new()),
        ];
        let thread = saying(&store, &Account::new(false), said);
        assert_eq!(thread.subscribe().unwrap().0.settings, Settings::default(), "the thread knew settings no one said");
        for text in ["First", "Second", "Third", "Fourth"] {
            exchange(&thread, text).await;
        }

        assert_eq!(
            thread.subscribe().unwrap().0.settings,
            settings("model one", "plan"),
            "settings that say nothing replaced some"
        );
        let file = String::from_utf8(std::fs::read(directory.thread_file(thread.id().0)).unwrap()).unwrap();
        assert_eq!(file.matches("settings_changed").count(), 2, "not once a change:\n{file}");
        assert_eq!(store.load(thread.id()).unwrap().thread.settings, settings("model one", "plan"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn limits_heard_in_a_turn_are_shown_in_every_thread_of_the_account_and_are_never_recorded() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let account = Account::new(true);
        let said = vec![
            (Settings::default(), vec![limit(300, Some(12)), limit(10_080, Some(40))]),
            (Settings::default(), vec![limit(10_080, Some(41)), limit(300, None)]),
            (Settings::default(), vec![limit(1440, Some(30)), limit(1440, Some(20))]),
            (Settings::default(), Vec::new()),
        ];
        let heard = saying(&store, &account, said);
        let other = saying(&store, &account, Vec::new());
        assert_eq!(other.subscribe().unwrap().0.limits, Limits::NotYetKnown);
        let before = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        for text in ["First", "Second", "Third", "Fourth"] {
            exchange(&heard, text).await;
        }

        let Limits::Heard { windows } = other.subscribe().unwrap().0.limits else {
            panic!("the other thread heard nothing")
        };
        let shown: Vec<_> = windows.iter().map(|window| window.limit.clone()).collect();
        let expected = [limit(300, None), limit(10_080, Some(41)), limit(1440, Some(30))];
        assert_eq!(shown, expected, "not merged by window in the order first heard");
        assert!(windows.iter().all(|window| window.heard >= before), "not stamped when heard: {windows:?}");
        assert_eq!(heard.subscribe().unwrap().0.limits, other.subscribe().unwrap().0.limits);
        let later = saying(&store, &account, Vec::new());
        assert_eq!(
            later.subscribe().unwrap().0.limits,
            other.subscribe().unwrap().0.limits,
            "a thread started later shows none"
        );
        let file = String::from_utf8(std::fs::read(directory.thread_file(heard.id().0)).unwrap()).unwrap();
        assert!(!file.contains("limits"), "the limits were recorded:\n{file}");
        assert_eq!(store.load(heard.id()).unwrap().thread.limits, Limits::NotYetKnown);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_that_goes_gives_up_its_place_among_those_that_show_its_accounts_limits() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let account = Account::new(true);
        let threads = [(); 3].map(|()| saying(&store, &account, Vec::new()));
        let [kept, dropped, deleted] = threads;
        let record = Arc::downgrade(&dropped.record);

        drop(dropped);
        deleted.delete(store.clone()).await.unwrap();

        let until = async |gone: &dyn Fn() -> bool| {
            let started = std::time::Instant::now();
            while !gone() {
                assert!(started.elapsed() < std::time::Duration::from_secs(10), "something still holds the thread");
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        // The answering task also holds the subscription until it hears the thread has gone.
        until(&|| record.upgrade().is_none()).await;
        assert_eq!(account.followers(), 1, "the account still holds a thread that went");
        drop(kept);
        until(&|| account.followers() == 0).await;
    }

    /// Beside another conversation of the thread's, an account looks as right as its own would, and its limits are not
    /// the ones the next message meets.
    #[tokio::test]
    async fn a_pooled_account_is_shown_only_beside_the_conversation_a_proxy_said_it_of() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let subscriptions = Arc::<crate::account::Subscriptions>::default();
        let seated = move |name: &str, conversation| {
            let account = subscriptions.account(name, Limits::NoSource { pool: Some(Pool::of("proxy")) });
            Seated { agent: Box::new(Keeps(conversation)), account, chooses: false }
        };
        let stored = store.create("one", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let first = seated("one", "first");
        let seating: Seating = Arc::new(move |name, _, _| Some(seated(name, "second")));
        let thread = Thread::seated(stored, store, first, seating, unlisted());
        let _following = thread.events().unwrap();
        let on = || thread.subscribe().unwrap().0.limits.pool().unwrap().account;
        let [ada, grace] = [(); 2].map(|()| Some(SendId::new().unwrap()));

        exchange(&thread, "To the first").await;
        let about_first = thread.proxied().unwrap();
        thread.set_pooled_account(about_first.clone(), ada);
        assert_eq!(on(), ada);

        let mut events = thread.events().unwrap();
        let to_second = SentMessage { agent: Some("two".to_owned()), ..SentMessage::typed("To the second") };
        thread.send(to_second).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
        assert_eq!(on(), None, "the first conversation's account was shown beside the second");
        thread.set_pooled_account(about_first, ada);
        assert_eq!(on(), None, "a late answer about the first conversation was shown beside the second");
        thread.set_pooled_account(thread.proxied().unwrap(), grace);
        assert_eq!(on(), grace);
    }

    #[test]
    fn a_title_the_user_gives_while_one_is_written_stands() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let record =
            Record::open(store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(), unlisted());
        let sent = SendId::new().unwrap();
        record.lock().wait(SentMessage { send_id: sent, ..SentMessage::typed("Fix the flaky test") }).unwrap();

        let titling = {
            let state = &mut *record.lock();
            state.titling.begin(&mut state.log, sent).expect("the thread's first message was not titled")
        };
        record.peek().organize(OrganizeAction::Rename("Flaky test".to_owned()), crate::projects::now()).unwrap();
        let titled = crate::naming::TitleOutcome::Renamed { title: "Flaky Test Fix".to_owned() };
        let given = {
            let state = &mut *record.peek();
            state.titling.titled(&mut state.log, titling.request, &titled)
        };

        let thread = record.subscribe().unwrap().0;
        assert!(!given, "the title written was given");
        assert_eq!((thread.title().as_ref(), thread.titling), ("Flaky test", false));
    }
}
