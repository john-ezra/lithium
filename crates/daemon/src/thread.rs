use crate::account::{Account, Following};
use crate::agent::{
    self, Agent, CANNOT_REWIND, Conversation, EndedFuture, Ending, Fork, FromUser, NotRewound, Opening, Start, Turn,
    TurnFailed,
};
use crate::checkpoint::Checkpoints;
use crate::delegation;
use crate::naming::{Said, TitledFrom, Titling};
use crate::store::{Activity, Journal, Store, StoredThread, Unrecorded};
use crate::subagents::Natives;
use crate::watch::{self, WatchRead};
use lithium_protocol::{
    Answer, Attachment, BackgroundCommand, CommandList, Context, DelegatedFrom, ForkedFrom, Head, Input, IssueLink,
    Item, ItemId, ItemKind, ItemState, Limits, Organize, Project, ProjectId, PullRequestLink, PullRequestSnapshot,
    PullRequestWatch, Question, Remembered, Reply, Retitled, RuntimeMode, Selection, SendId, Settings, Takes, Task,
    TaskStatus, TerminalNumber, Thread as Snapshot, ThreadEvent, ThreadId, ThreadState, ThreadSummary, TurnEnd,
    WaitingMessage, Writer,
};
use std::collections::{HashMap, HashSet};
use std::io;
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::Instant;

/// A client further behind than this is sent a fresh snapshot instead.
const EVENT_BACKLOG: usize = 1024;

/// Each change goes here before the thread's own clients hear of it.
pub(crate) type Listing = broadcast::Sender<ListChange>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ListChange {
    Listed(ThreadSummary),
    Unlisted(ThreadId),
    Project(Project),
    /// Sent once each of the project's threads was deleted.
    ProjectGone(ProjectId),
    /// Keyed by the agent's name.
    Remembered(String, Remembered),
    /// The agent's name and the folder.
    Commands(String, String, CommandList),
    NewThreads(RuntimeMode, Option<String>),
    Accounts,
    Writer(Writer),
}

pub(crate) const STOP_WITHIN: Duration = Duration::from_secs(5);

const STOPPED_DURING: &str = "The daemon stopped during this turn, so it ended here.";

const HANDED_BEFORE_STOPPING: &str = "The daemon stopped after handing this message to the agent, so it does not know whether the agent took it, and \
     has not sent it again.";

const INTERRUPTED: &str = "You interrupted this turn.";

const INTERRUPT_FIRST: &str = "Interrupt the current turn before reverting checkpoints.";

const PROVIDERS_OWN: &str = "a subagent's conversation is its provider's own, and cannot be forked";

/// As T3 Code titles one until its first message does.
const SIDE_CHAT: &str = "Side chat";

/// Carried out between turns by the task that answers the thread's messages.
struct Rewinding {
    rewind: Rewind,
    said: oneshot::Sender<Result<(), String>>,
}

struct Rewind {
    message: ItemId,
    files: bool,
}

pub struct Thread {
    id: ThreadId,
    /// `None` for a thread kept before starts were named.
    started_by: Option<SendId>,
    record: Arc<Record>,
    waiting: mpsc::UnboundedSender<()>,
    rewinds: mpsc::UnboundedSender<Rewinding>,
    /// Held until the thread is deleted; the future returns once nothing the agent started still runs.
    ending: Mutex<Option<(tokio::task::JoinHandle<()>, EndedFuture)>>,
    limits: Mutex<Option<Following>>,
}

pub struct Sent {
    pub text: String,
    pub send_id: SendId,
    pub selection: Option<Selection>,
    /// The item that opened the running turn this message steers.
    pub steer: Option<ItemId>,
    /// Already kept by the store.
    pub attachments: Vec<Attachment>,
    pub unattended: bool,
}

#[cfg(test)]
impl Sent {
    pub(crate) fn typed(text: impl Into<String>) -> Self {
        let send_id = SendId::new().unwrap();
        Self { text: text.into(), send_id, selection: None, steer: None, attachments: Vec::new(), unattended: false }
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
        list: Listing,
        account: Account,
    ) -> Self {
        Self::start_with(stored, store, agent, list, account, None, Natives::none(), false)
    }

    /// With `setting_up`, the project's setup command is about to run, and no message is given to the agent until
    /// [`Self::begin_setup`] says whether the agent waits for it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_with(
        stored: StoredThread,
        store: Store,
        agent: Box<dyn Agent>,
        list: Listing,
        account: Account,
        checkpoints: Option<Checkpoints>,
        natives: Natives,
        setting_up: bool,
    ) -> Self {
        let (id, handed, started_by) = (stored.thread.id, stored.handed, stored.thread.started_by);
        let native_child = stored.thread.delegated_from.as_ref().is_some_and(|from| from.native);
        let record = Arc::new(Record { natives, ..Record::open(stored, list) });
        record.end_setup_cut_short(setting_up);
        let limits = account.follow(&record);
        if let Some(turn) = Turn::left_running(record.clone(), store.clone(), account.clone()) {
            // A subagent's child says it was cut short, as its task does once its parent is served.
            turn.finish(match native_child {
                true => Ending::Interrupted(crate::subagents::CUT_SHORT.to_owned()),
                false => Ending::Failed(TurnFailed(STOPPED_DURING.to_owned())),
            });
        }
        let handed = record.next_waiting().filter(|message| Some(message.id) == handed);
        if let Some((turn, _)) = handed
            .and_then(|message| Turn::begin(record.clone(), store.clone(), account.clone(), &Opening::Message(message)))
        {
            turn.finish(Ending::Failed(TurnFailed(HANDED_BEFORE_STOPPING.to_owned())));
        }
        // For tasks that ended as the daemon stopped, before the agent was told of them; the answering task below finds
        // the wake.
        record.wake_unless_settled();
        let ((waiting, waits), (rewinds, rewound)) = (mpsc::unbounded_channel(), mpsc::unbounded_channel());
        let ended = agent.ended(id);
        let answering = Answering { record: record.clone(), store, account, checkpoints };
        let answering = tokio::spawn(answer(answering, agent, waits, rewound));
        Self {
            id,
            started_by,
            record,
            waiting,
            rewinds,
            ending: Mutex::new(Some((answering, ended))),
            limits: Mutex::new(Some(limits)),
        }
    }

    pub fn id(&self) -> ThreadId {
        self.id
    }

    pub fn started_by(&self) -> Option<SendId> {
        self.started_by
    }

    /// `None` once the thread is deleted.
    pub fn subscribe(&self) -> Option<(Snapshot, Changes)> {
        self.record.subscribe()
    }

    /// What a follower is first shown, for one who only reads it. `None` once the thread is deleted.
    pub(crate) fn snapshot(&self) -> Option<Snapshot> {
        let shown = self.record.inherited();
        self.record.shown(shown, &self.record.lock())
    }

    /// The whole thread, its conversation read back from its file first where it was set aside. `read` runs under the
    /// thread's lock, so it should be quick. `None` once the thread is deleted.
    pub(crate) fn read<R>(&self, read: impl FnOnce(&Snapshot) -> R) -> Option<R> {
        let state = self.record.lock();
        state.events.as_ref()?;
        Some(read(&state.thread))
    }

    /// All of the thread but its conversation, which is left where it is: `read` must read none of its items, which
    /// may be set aside as [`Snapshot::rest`] says. It runs under the thread's lock, so it should be quick. `None` once
    /// the thread is deleted.
    pub(crate) fn glance<R>(&self, read: impl FnOnce(&Snapshot) -> R) -> Option<R> {
        let state = self.record.peek();
        state.events.as_ref()?;
        Some(read(&state.thread))
    }

    pub fn events(&self) -> Option<Changes> {
        self.record.follow(&mut self.record.peek())
    }

    /// `watcher` is told each change from now on, under the thread's lock, so it must be quick and ask the thread
    /// nothing. It is dropped once the thread is deleted.
    pub(crate) fn watch(&self, watcher: impl Fn(&ThreadEvent) + Send + 'static) {
        if let Some(followers) = &mut self.record.peek().events {
            followers.watchers.push(Box::new(watcher));
        }
    }

    pub fn project(&self) -> ProjectId {
        self.record.peek().thread.project
    }

    /// An absolute path.
    pub fn folder(&self) -> String {
        self.record.peek().thread.folder.clone()
    }

    pub(crate) fn runs_on(&self) -> (String, Settings) {
        let state = self.record.peek();
        (state.thread.agent.clone(), state.thread.settings.clone())
    }

    pub(crate) fn selection(&self) -> Option<Selection> {
        self.record.selection()
    }

    /// A message sent with no choice runs on what the thread holds.
    pub(crate) fn select(&self, selection: Selection) {
        self.record.select(selection);
    }

    pub(crate) fn task(&self, id: u32) -> Option<Task> {
        self.record.peek().thread.task(id).cloned()
    }

    pub(crate) fn runs_of(&self, native: &str) -> Vec<Task> {
        self.record.runs_of(native)
    }

    pub(crate) fn unended_tasks(&self) -> Vec<Task> {
        self.record.peek().thread.tasks.iter().filter(|task| task.ended.is_none()).cloned().collect()
    }

    pub(crate) fn delegated_from(&self) -> Option<DelegatedFrom> {
        self.record.peek().thread.delegated_from.clone()
    }

    /// Where a fork made as `at` says carries on from. For a reply, it is one of the agent's that the thread shows, its
    /// own or one it was forked with, and its turn must have ended. The error is in words for the user.
    pub(crate) fn fork_point(&self, at: ForkAt) -> Result<ForkPoint, String> {
        let (holder, from) = match at {
            ForkAt::Reply(reply) => {
                let holder = self.record.holder(reply).ok_or_else(|| "that reply is not in this thread".to_owned())?;
                let from = holder.fork_from(reply)?;
                (holder, from)
            }
            ForkAt::SideChat => (self.record.clone(), self.record.side_chat_from()?),
        };
        holder.point(from).ok_or_else(|| "that thread has been deleted".to_owned())
    }

    /// Where the fork forked from this thread as `from` says carries on from now; `None` once the thread is deleted or
    /// where it no longer has the turn forked at, as after a rewind.
    pub(crate) fn point_of(&self, from: &ForkedFrom) -> Option<ForkPoint> {
        self.record.point(from.clone())
    }

    /// Set once, as a fork is served: from then on it shows what it was forked with ahead of its own items, and is given
    /// an agent `remake` makes from where it carries on from whenever it is about to take its first turn of its own.
    pub(crate) fn fork(&self, point: &ForkPoint, remake: Remake) {
        let forked = Forked { source: point.source.clone(), from: point.from.clone(), remake };
        let _ = self.record.forked.set(forked);
    }

    pub(crate) fn open_task_of(&self, child: ThreadId) -> Option<u32> {
        let state = self.record.peek();
        let open = |task: &&Task| task.machine.is_none() && task.child == child && task.ended.is_none();
        state.thread.tasks.iter().find(open).map(|task| task.id)
    }

    pub(crate) fn start_task(
        &self,
        request: Option<&str>,
        task: impl FnOnce(u32, Option<ItemId>) -> Task,
    ) -> Result<Begun, String> {
        self.record.start_task(request, task)
    }

    pub(crate) fn end_task(&self, task: u32, status: TaskStatus, result: Attachment) {
        if self.record.end_tasks(vec![(task, status, result)], false) {
            self.woken(self.record.wake());
        }
    }

    pub(crate) fn end_unread(&self, task: u32, status: TaskStatus, result: Attachment) {
        if self.record.end_tasks(vec![(task, status, result)], true) {
            self.woken(self.record.wake());
        }
    }

    pub(crate) fn cut_tasks(&self, ended: Vec<(u32, TaskStatus, Attachment)>, unread: bool) {
        if self.record.end_tasks(ended, unread) {
            self.woken(self.record.wake_unless_settled());
        }
    }

    fn woken(&self, woken: bool) {
        if woken {
            // Fails only once the runtime is shutting down, which ends the thread's task.
            let _ = self.waiting.send(());
        }
    }

    pub(crate) fn deliver(&self, task: u32) {
        self.record.deliver(task);
    }

    pub(crate) fn select_task(&self, task: u32, selection: Selection) {
        self.record.select_task(task, selection);
    }

    pub(crate) fn progress(&self, task: u32, progress: String) {
        self.record.progress(task, progress);
    }

    /// Marks it delivered so that its end wakes nothing, as when the thread is stopped or the agent cancels the task.
    pub(crate) fn dispose(&self, task: u32) {
        self.record.dispose(task);
    }

    pub(crate) fn disposed(&self, task: u32) -> bool {
        self.record.peek().thread.task(task).is_some_and(|task| task.ended.is_none() && task.delivered.is_some())
    }

    /// Counted from 1.
    pub(crate) fn ended_turn(&self, turn: ItemId) -> Option<usize> {
        let state = self.record.peek();
        let thread = &state.thread;
        let ended = thread.running_turn != Some(turn);
        thread.turns.iter().position(|opened| *opened == turn).filter(|_| ended).map(|at| at + 1)
    }

    pub(crate) fn settled(&self) -> bool {
        let state = self.record.peek();
        state.turn.is_none() && state.thread.waiting.is_empty()
    }

    pub(crate) fn working(&self) -> bool {
        Record::working_locked(&self.record.peek())
    }

    pub(crate) fn move_to(&self, project: ProjectId) -> Result<(), String> {
        self.record.move_to(project)
    }

    pub(crate) fn pull_requests(&self) -> Vec<PullRequestLink> {
        self.record.peek().thread.pull_requests.clone()
    }

    pub(crate) fn link_pull_request(&self, link: PullRequestLink) -> Result<bool, &'static str> {
        let mut state = self.record.peek();
        if state.thread.pull_requests.iter().any(|held| held.names(&link.host, &link.repository, link.number)) {
            return Ok(true);
        }
        let link = PullRequestLink { linked: Some(crate::projects::now()), ..link };
        match Record::publish_locked(&mut state, ThreadEvent::PullRequestLinked { link }) {
            true => Ok(false),
            false => Err("Lithium is stopping, so the link was not kept."),
        }
    }

    pub(crate) fn unlink_pull_request(&self, host: &str, repository: &str, number: u64) -> Result<bool, &'static str> {
        let mut state = self.record.peek();
        if !state.thread.pull_requests.iter().any(|held| held.names(host, repository, number)) {
            return Ok(false);
        }
        let unlinked =
            ThreadEvent::PullRequestUnlinked { host: host.to_owned(), repository: repository.to_owned(), number };
        match Record::publish_locked(&mut state, unlinked) {
            true => Ok(true),
            false => Err("Lithium is stopping, so the link was not taken away."),
        }
    }

    /// A thread's file that cannot take it loses only the read.
    pub(crate) fn pull_request_read(&self, host: &str, repository: &str, number: u64, snapshot: &PullRequestSnapshot) {
        let mut state = self.record.peek();
        let link = state.thread.pull_requests.iter().find(|link| link.names(host, repository, number));
        if link.is_none_or(|link| link.snapshot.as_ref() == Some(snapshot)) {
            return;
        }
        let (host, repository, snapshot) = (host.to_owned(), repository.to_owned(), snapshot.clone());
        Record::publish_locked(&mut state, ThreadEvent::PullRequestSynced { host, repository, number, snapshot });
    }

    /// A thread's file that cannot take it loses only the finding.
    pub(crate) fn find_pull_request(&self, found: Option<PullRequestLink>) {
        let mut state = self.record.peek();
        if state.thread.branch_pull_request != found {
            Record::publish_locked(&mut state, ThreadEvent::PullRequestFound { found: found.map(Box::new) });
        }
    }

    pub(crate) fn activity(&self) -> Activity {
        self.record.peek().activity
    }

    pub(crate) fn latest_item(&self) -> Option<ItemId> {
        self.record.lock().thread.items.last().map(|item| item.id)
    }

    pub(crate) fn commands_since(&self, since: Option<ItemId>) -> Vec<(ItemId, String)> {
        let state = self.record.lock();
        let items = &state.thread.items;
        let from = since.and_then(|since| items.iter().position(|item| item.id == since)).map_or(0, |at| at + 1);
        let completed = |item: &&Item| item.kind == ItemKind::ToolCall && item.state == ItemState::Complete;
        items[from..].iter().filter(completed).filter_map(|item| Some((item.id, command_of(item)?))).collect()
    }

    pub(crate) fn command(&self, item: ItemId) -> Option<String> {
        let state = self.record.lock();
        let call = state.thread.items.iter().rev().find(|held| held.id == item)?;
        (call.kind == ItemKind::ToolCall).then(|| command_of(call))?
    }

    pub(crate) fn begin_watch(
        &self,
        link: PullRequestLink,
        watch: PullRequestWatch,
        snapshot: Option<PullRequestSnapshot>,
    ) -> Result<(), &'static str> {
        let mut state = self.record.peek();
        if state.thread.place.settled.is_some() || state.thread.place.archived.is_some() {
            return Err("This thread is settled or archived, so it cannot watch pull requests.");
        }
        let (host, repository, number) = (link.host.clone(), link.repository.clone(), link.number);
        let linked = state.thread.pull_requests.iter().any(|held| held.names(&host, &repository, number));
        let link = PullRequestLink { linked: Some(crate::projects::now()), ..link };
        let synced = |snapshot| ThreadEvent::PullRequestSynced {
            host: host.clone(),
            repository: repository.clone(),
            number,
            snapshot,
        };
        let watched = ThreadEvent::PullRequestWatched {
            host: host.clone(),
            repository: repository.clone(),
            number,
            watch: Box::new(watch),
        };
        let kept = (linked || Record::publish_locked(&mut state, ThreadEvent::PullRequestLinked { link }))
            && snapshot.is_none_or(|snapshot| Record::publish_locked(&mut state, synced(snapshot)))
            && Record::publish_locked(&mut state, watched);
        kept.then_some(()).ok_or("Lithium is stopping, so the watch was not kept.")
    }

    pub(crate) fn change_watch(
        &self,
        host: &str,
        repository: &str,
        number: u64,
        change: impl FnOnce(&mut PullRequestWatch),
    ) -> Result<bool, &'static str> {
        let mut state = self.record.peek();
        let link = state.thread.pull_requests.iter().find(|link| link.names(host, repository, number));
        let Some(watch) = link.and_then(PullRequestLink::watching) else { return Ok(false) };
        let mut changed = watch.clone();
        change(&mut changed);
        if changed == *watch {
            return Ok(true);
        }
        let (host, repository) = (host.to_owned(), repository.to_owned());
        let watched = ThreadEvent::PullRequestWatched { host, repository, number, watch: Box::new(changed) };
        match Record::publish_locked(&mut state, watched) {
            true => Ok(true),
            false => Err("Lithium is stopping, so the change to the watch was not kept."),
        }
    }

    pub(crate) fn end_watches(&self) {
        Record::end_watches_locked(&mut self.record.peek());
    }

    pub(crate) fn read_watches(&self, reads: Vec<WatchRead>) {
        let mut state = self.record.peek();
        let mut news = Vec::new();
        for read in reads {
            let WatchRead { host, repository, number, started, watch, snapshot, news: found } = read;
            let Some(link) = state.thread.pull_requests.iter().find(|link| link.names(&host, &repository, number))
            else {
                continue;
            };
            if link.watching().is_none_or(|on| on.started != started) {
                continue;
            }
            let watched = link.watch.as_deref() != Some(&watch);
            if let Some(snapshot) = snapshot.filter(|snapshot| link.snapshot.as_ref() != Some(snapshot)) {
                let (host, repository) = (host.clone(), repository.clone());
                Record::publish_locked(
                    &mut state,
                    ThreadEvent::PullRequestSynced { host, repository, number, snapshot },
                );
            }
            if watched {
                let watch = Box::new(watch);
                Record::publish_locked(&mut state, ThreadEvent::PullRequestWatched { host, repository, number, watch });
            }
            news.extend(found);
        }
        let Some((text, summary)) = watch::wake(news) else { return };
        let (item, held) = (state.next_id(), Record::arrives_held(&state));
        let woken = ThreadEvent::WakeWaiting { item, text, tasks: Vec::new(), news: Some(summary), held };
        let queued = Record::publish_locked(&mut state, woken);
        if queued && !held {
            Record::ahead_of_held(&mut state, item);
        }
        Record::unsettle_locked(&mut state);
        drop(state);
        if queued {
            // Fails only once the runtime is shutting down, which ends the thread's task.
            let _ = self.waiting.send(());
        }
    }

    /// From when a message is to be handed to the agent, before the agent takes it up, until the turn ends.
    pub(crate) fn turn_running(&self) -> bool {
        self.record.peek().turn.is_some()
    }

    pub(crate) fn await_commands(&self, ids: &[String], awaited: bool) -> Vec<String> {
        self.record.await_commands(ids, awaited)
    }

    pub(crate) fn issues(&self) -> Vec<IssueLink> {
        self.record.peek().thread.issues.clone()
    }

    /// Recorded in the file before anyone is told. `None` where the file can no longer be written.
    pub(crate) fn link_issue(&self, link: IssueLink) -> Option<bool> {
        let mut state = self.record.peek();
        if state.thread.issues.iter().any(|held| held.names(&link.team, &link.key)) {
            return Some(true);
        }
        Record::publish_locked(&mut state, ThreadEvent::IssueLinked { link }).then_some(false)
    }

    /// `None` where the file can no longer be written.
    pub(crate) fn unlink_issue(&self, team: &str, key: &str) -> Option<Option<IssueLink>> {
        let mut state = self.record.peek();
        let Some(held) = state.thread.issues.iter().find(|held| held.names(team, key)).cloned() else {
            return Some(None);
        };
        let event = ThreadEvent::IssueUnlinked { team: held.team.clone(), key: held.key.clone() };
        Record::publish_locked(&mut state, event).then_some(Some(held))
    }

    /// Not recorded in the thread's file: where the folder stands is Git's to say.
    pub fn set_head(&self, head: Option<Head>) {
        let mut state = self.record.peek();
        if state.thread.head != head {
            Record::tell_locked(&mut state, ThreadEvent::HeadChanged { head });
        }
    }

    /// A terminal may say it has ended after the next of its number has begun, so the thread counts those of each number
    /// that run. Not recorded in the file, since a terminal runs only while the daemon does.
    pub fn terminal_running(&self, number: TerminalNumber, running: bool) {
        let mut state = self.record.peek();
        let count = state.terminals.entry(number).or_default();
        *count = if running { *count + 1 } else { count.saturating_sub(1) };
        let running = *count > 0;
        if !running {
            state.terminals.remove(&number);
        }
        if state.thread.terminals.contains(&number) != running {
            Record::tell_locked(&mut state, ThreadEvent::Terminal { number, running });
        }
    }

    pub fn hold_summary(&self) -> Option<HeldSummary<'_>> {
        let state = self.record.peek();
        state.events.is_some().then_some(HeldSummary(state))
    }

    /// A message whose `send_id` the thread holds already is one sent again, and changes nothing, whatever its text.
    /// The message is taken only once the thread's file has it, before anyone is told it waits; on error, in words for
    /// the user, nothing of it is in the thread. A thread deleted, or whose daemon is stopping, takes nothing and says
    /// nothing here, as its clients are told of that otherwise. Returns whether the message is new to the thread.
    pub fn send(&self, sent: Sent) -> Result<bool, String> {
        let Sent { text, send_id, selection, steer, attachments, unattended } = sent;
        let Some(added) = self.record.wait(text, send_id, selection, attachments, unattended)? else {
            return Ok(false);
        };
        // Fails only once the runtime is shutting down, which ends the thread's task.
        let _ = self.waiting.send(());
        if let Some(turn) = steer {
            self.send_now(added, turn);
        }
        Ok(true)
    }

    pub fn send_now(&self, message: ItemId, turn: ItemId) {
        self.record.offer(message, turn);
    }

    pub fn edit_waiting(&self, message: ItemId, text: String) -> Result<(), String> {
        self.record.change_waiting(message, ThreadEvent::WaitingEdited { item: message, text })
    }

    pub fn remove_waiting(&self, message: ItemId) -> Result<(), String> {
        self.record.change_waiting(message, ThreadEvent::WaitingRemoved { item: message })
    }

    pub fn move_waiting(&self, message: ItemId, before: Option<ItemId>) -> Result<(), String> {
        self.record.move_waiting(message, before)
    }

    /// So that the agent starts on the branch the thread's worktree is named for it.
    pub(crate) fn name_branch_from(&self, naming: oneshot::Sender<FirstMessage>) {
        self.record.peek().naming_branch = Some(naming);
    }

    pub(crate) fn release(&self, notice: Option<String>) {
        let mut state = self.record.peek();
        (state.naming, state.notice) = (false, notice);
        drop(state);
        // Fails only once the runtime is shutting down, which ends the thread's task.
        let _ = self.waiting.send(());
    }

    /// Opens the thread's [`ItemKind::Setup`]. `None` where the thread keeps nothing more, as once it is deleted; else
    /// the item, and what says the user stopped the command or, dropped, that the thread is gone.
    pub(crate) fn begin_setup(
        &self,
        name: &str,
        command: Attachment,
        waits: bool,
    ) -> Option<(ItemId, oneshot::Receiver<()>)> {
        let mut state = self.record.lock();
        state.events.as_ref()?;
        let item = state.next_id();
        let started = ThreadEvent::ItemStarted { item, kind: ItemKind::Setup, text: name.to_owned(), at: None };
        if !Record::publish_locked(&mut state, started) {
            return None;
        }
        Record::publish_locked(&mut state, ThreadEvent::InputGiven { item, input: Input::Command { command } });
        let (stop, stopped) = oneshot::channel();
        state.setup = Some(SettingUp { item: Some(item), waits, stop: Some(stop) });
        drop(state);
        // Fails only once the runtime is shutting down, which ends the thread's task.
        let _ = self.waiting.send(());
        Some((item, stopped))
    }

    pub(crate) fn setup_printed(&self, lines: Vec<String>) {
        let mut state = self.record.peek();
        if state.setup.as_ref().is_some_and(|setup| setup.item.is_some()) {
            Record::tell_locked(&mut state, ThreadEvent::SetupPrinted { lines });
        }
    }

    /// `failed` says why in words for the user, as "exited with 1". Where the agent waited for a command that failed
    /// and the user did not stop it, the next message's turn fails without the agent, as T3 Code fails the run that
    /// waited, whether that message waits now or comes after, as a new thread's first does once the client hears the
    /// thread has started.
    pub(crate) fn end_setup(&self, item: ItemId, attachments: Vec<Attachment>, failed: Option<&str>, stopped: bool) {
        let mut state = self.record.lock();
        let Some(setup) = state.setup.take_if(|setup| setup.item == Some(item)) else { return };
        Record::tell_locked(&mut state, ThreadEvent::SetupPrinted { lines: Vec::new() });
        for attachment in attachments {
            Record::publish_locked(&mut state, ThreadEvent::AttachmentAdded { item, attachment });
        }
        let ended = match failed {
            Some(_) => ThreadEvent::ItemFailed { item, at: None },
            None => ThreadEvent::ItemCompleted { item, at: None },
        };
        Record::publish_locked(&mut state, ended);
        if let Some(why) = failed.filter(|_| setup.waits && !stopped) {
            state.setup_failed = Some(format!(
                "The setup command {why}, so this message was not given to the agent. Send it again to start the agent \
                 without the setup."
            ));
        }
        drop(state);
        // Fails only once the runtime is shutting down, which ends the thread's task.
        let _ = self.waiting.send(());
    }

    /// For a setup left to run again that will not, so that the agent is given its messages.
    pub(crate) fn release_setup(&self) {
        let released = self.record.peek().setup.take_if(|setup| setup.item.is_none()).is_some();
        if released {
            // Fails only once the runtime is shutting down, which ends the thread's task.
            let _ = self.waiting.send(());
        }
    }

    /// Whether the daemon stopped as a setup the agent waited for ran, so that it runs again before the agent starts.
    pub(crate) fn setup_pending(&self) -> bool {
        self.record.peek().setup.as_ref().is_some_and(|setup| setup.item.is_none())
    }

    pub(crate) fn stop_setup(&self) {
        let mut state = self.record.peek();
        if let Some(stop) = state.setup.as_mut().and_then(|setup| setup.stop.take()) {
            let _ = stop.send(());
        }
    }

    pub(crate) fn title(&self) -> String {
        self.record.peek().thread.title().into_owned()
    }

    pub(crate) fn begin_title_again(&self) -> Option<Titling> {
        let mut state = self.record.lock();
        state.events.as_ref()?;
        let said = state.thread.items.iter().filter(|item| item.state != ItemState::Open);
        let said = said.filter_map(|item| {
            let user = match item.kind {
                ItemKind::UserMessage => true,
                ItemKind::AssistantText => false,
                _ => return None,
            };
            Some(Said { user, text: item.text.clone(), attachments: item.attachments.clone() })
        });
        let from = TitledFrom::Conversation(said.collect());
        Some(Titling { request: Record::start_titling(&mut state), from })
    }

    pub(crate) fn begin_title(&self, send_id: SendId) -> Option<Titling> {
        self.record.begin_title(send_id)
    }

    pub(crate) fn is_titling(&self, request: u64) -> bool {
        self.record.peek().titling == Some(request)
    }

    pub(crate) fn titled(&self, request: u64, came_to: &Retitled) -> bool {
        self.record.titled(request, came_to)
    }

    pub fn organize(&self, change: Organize) -> Result<(), String> {
        self.record.organize(change, crate::projects::now())
    }

    /// An interrupt of a turn that has ended, or has yet to start, changes nothing, then or later.
    pub fn interrupt(&self, turn: ItemId) {
        self.record.interrupt(Some(turn), false);
    }

    pub fn interrupt_holding(&self, turn: ItemId) {
        self.record.interrupt(Some(turn), true);
    }

    pub fn interrupt_running(&self) {
        self.record.interrupt(None, false);
    }

    pub fn hold_waiting(&self) {
        Record::hold_locked(&mut self.record.peek());
    }

    pub fn resume(&self) {
        if Record::release_locked(&mut self.record.peek(), |_| true) {
            // Fails only once the runtime is shutting down, which ends the thread's task.
            let _ = self.waiting.send(());
        }
    }

    pub(crate) fn withdraw_waiting(&self) {
        self.record.withdraw();
    }

    pub fn answer(&self, item: ItemId, answer: Answer) {
        self.record.answer(item, answer);
    }

    /// On error nothing was deleted, and the thread goes on as it was. [`Self::stop`] then ends its agent.
    pub async fn delete(&self, store: Store) -> io::Result<()> {
        let record = self.record.clone();
        tokio::task::spawn_blocking(move || record.delete(&store)).await.map_err(io::Error::other)??;
        self.limits.lock().expect("the thread's place is taken once").take();
        Ok(())
    }

    /// For a deleted thread. Returns once nothing the agent started still runs, with whether that is known.
    pub async fn stop(&self) -> bool {
        let ending = self.ending.lock().expect("the thread's ending is taken once").take();
        let Some((answering, ended)) = ending else { return true };
        answering.abort();
        // Once the task has ended, the agent has been dropped, and starts nothing more.
        let _ = answering.await;
        ended.await
    }

    pub fn reply(&self, item: ItemId, question: u32, reply: Reply) {
        self.record.reply(item, question, reply);
    }

    pub fn seen(&self, turn: ItemId) {
        self.record.see(Some(turn));
    }

    pub fn mark_unread(&self) {
        self.record.see(None);
    }

    /// On error, in words for the user, the thread, its folder, and the provider's conversation are as they were,
    /// unless the error says otherwise.
    pub async fn rewind(&self, message: ItemId, files: bool) -> Result<(), String> {
        if self.turn_running() {
            return Err(INTERRUPT_FIRST.to_owned());
        }
        let (said, saying) = oneshot::channel();
        // The task that answers ends only with the thread or its store, when nothing more of it changes.
        let gone = || "the daemon is no longer answering this thread".to_owned();
        self.rewinds.send(Rewinding { rewind: Rewind { message, files }, said }).map_err(|_| gone())?;
        saying.await.map_err(|_| gone())?
    }
}

struct Answering {
    record: Arc<Record>,
    store: Store,
    account: Account,
    checkpoints: Option<Checkpoints>,
}

async fn answer(
    answering: Answering,
    mut agent: Box<dyn Agent>,
    mut waits: mpsc::UnboundedReceiver<()>,
    mut rewinds: mpsc::UnboundedReceiver<Rewinding>,
) {
    let Answering { record, store, account, checkpoints } = answering;
    let folder = record.peek().thread.folder.clone();
    // An agent that panicked as it waited to wake is not asked again until it has taken a turn.
    let mut listening = true;
    // How many turns the thread had when the last turn here ended and its checkpoint was made, or found not makeable,
    // as it would be again before the next turn.
    let mut checkpointed = None;
    // What a rewind, a checkpoint, and a turn wait on is boxed, since a task is as large as its largest wait, and every
    // thread has this one from the daemon's start.
    loop {
        let opening = tokio::select! {
            // A rewind comes first, since a turn would otherwise be rewound with the rest; then what the agent started
            // already, since a message it has yet to be given would reach it only in the middle of that turn.
            biased;
            Some(Rewinding { rewind: asked, said }) = rewinds.recv() => {
                let (checkpoints, folder) = (checkpoints.as_ref(), Path::new(&folder));
                let rewound = rewind(&record, &account, &mut agent, checkpoints, folder, asked);
                let _ = said.send(Box::pin(rewound).await);
                continue;
            }
            woke = agent::wake(agent.as_mut()), if listening => match woke {
                Some(why) => Opening::Woke(why),
                None => {
                    listening = false;
                    continue;
                }
            },
            message = waiting(&record, &mut waits) => match message {
                Some(message) => Opening::Message(message),
                None => return,
            },
        };
        // Read before the turn begins, since a turn the agent started counts from then.
        let turns = record.turns();
        // As T3 Code settles a fork's conversation as its first message goes, so that it carries on from where the
        // thread forked from stands then, and a side chat hears all that thread has done since its starting point.
        if turns == 0
            && matches!(opening, Opening::Message(_))
            && let Some(reforked) = record.reforked()
        {
            agent = reforked;
        }
        // The turn begins before its checkpoint is made, so that a stop or a change of the message while the checkpoint
        // is made meets a running turn, and not a message chosen before it.
        let Some((mut turn, interrupted)) = Turn::begin(record.clone(), store.clone(), account.clone(), &opening)
        else {
            return;
        };
        if let Some(checkpoints) = &checkpoints
            && checkpointed != Some(turns)
        {
            Box::pin(checkpoints.before_turn(Path::new(&folder), turns)).await;
        }
        // A turn the agent started is its own already, and runs whether or not the file can be written or its folder is
        // there.
        let ending = match (opening.start(), record.refusal(&folder)) {
            (Start::Message(_), Some(refused)) => refused,
            (start, _) => Box::pin(run(agent::run_turn(agent.as_mut(), start, &mut turn), interrupted)).await,
        };
        listening = true;
        if turn.is_set_aside() {
            continue;
        }
        turn.finish(ending);
        if let Some(checkpoints) = &checkpoints {
            let turns = record.turns();
            Box::pin(checkpoints.after_turn(Path::new(&folder), turns)).await;
            checkpointed = Some(turns);
        }
    }
}

async fn rewind(
    record: &Record,
    account: &Account,
    agent: &mut Box<dyn Agent>,
    checkpoints: Option<&Checkpoints>,
    folder: &Path,
    Rewind { message, files }: Rewind,
) -> Result<(), String> {
    let (kept, turns) = record.rewindable(message)?;
    if !agent.rewinds() {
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
    let rolled_back = match (kept == 0).then(|| record.reforked()).flatten() {
        Some(reforked) => {
            *agent = reforked;
            Ok(())
        }
        None => agent::rewind(agent.as_mut(), message, kept).await,
    };
    if let Err(not) = rolled_back {
        let (why, advice) = match not {
            NotRewound::Failed(why) => (why, " Try again; if it keeps failing, check the provider."),
            NotRewound::Cannot(why) => (why, ""),
        };
        let why = account.hidden(why.trim_end_matches('.'));
        return Err(format!("The provider could not roll back this conversation: {why}.{advice}"));
    }
    if let Some(checkpoints) = restoring
        && let Err(why) = checkpoints.restore(folder, kept).await
    {
        let why = why.trim_end_matches('.');
        return Err(format!(
            "The provider rolled back this conversation, but its files could not be reverted, so the thread was not \
             rewound: {why}."
        ));
    }
    if !record.rewound(message) {
        let undone = match restoring {
            Some(checkpoints) => checkpoints.undo_restore(folder).await,
            None => Ok(()),
        };
        let unsaved = "This conversation cannot be saved now, so it was not rewound";
        return Err(match undone {
            Ok(()) => format!("{unsaved}."),
            Err(why) => format!("{unsaved}, and {why}."),
        });
    }
    if let Some(checkpoints) = checkpoints {
        checkpoints.rewound(folder, kept, turns, restoring.is_some()).await;
    }
    Ok(())
}

const NO_CHECKPOINT: &str =
    "The daemon has no checkpoint of the folder from before this message, so its files cannot be reverted.";

/// Where the turn `turn` opened ends among the thread's items: at the item that opened the next, or at their end.
fn turn_end(thread: &Snapshot, turn: ItemId) -> Option<usize> {
    let at = thread.turns.iter().position(|opening| *opening == turn)?;
    match thread.turns.get(at + 1) {
        Some(next) => thread.items.iter().position(|item| item.id == *next),
        None => Some(thread.items.len()),
    }
}

async fn waiting(record: &Record, waits: &mut mpsc::UnboundedReceiver<()>) -> Option<WaitingMessage> {
    loop {
        if let Some(message) = record.first_to_answer() {
            return Some(message);
        }
        // Outside the task's budget, so that an agent whose wake spends all of it each time, reading without pause,
        // cannot hold off a message that has been sent: Tokio's channels wait while no budget is left.
        tokio::task::unconstrained(waits.recv()).await?;
    }
}

async fn run(running: impl Future<Output = Result<(), TurnFailed>>, mut interrupted: oneshot::Receiver<()>) -> Ending {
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
            outcome = &mut running => {
                // An agent that ended on hearing the interrupt heard it after the signal was sent, though this may have
                // looked for the signal, in the same poll, before it was.
                let interrupted = deadline.is_some() || interrupted.try_recv().is_ok();
                return match (interrupted, outcome) {
                    (true, _) => Ending::Interrupted(INTERRUPTED.to_owned()),
                    (false, Ok(())) => Ending::Completed,
                    (false, Err(failed)) => Ending::Failed(failed),
                };
            }
            () = stopped => {
                // The agent ends as its future is dropped, which for one with a program of its own takes time.
                return Ending::Interrupted(format!(
                    "You interrupted this turn. The agent had not stopped {} seconds after being asked, so the daemon \
                     ended the turn without it, and is stopping the agent.",
                    STOP_WITHIN.as_secs()
                ));
            }
        }
    }
}

fn keeps_the_program(text: &str, attachments: &[Attachment]) -> bool {
    attachments.is_empty() && ["/compact", "/logout"].contains(&text.trim().to_lowercase().as_str())
}

/// Given in the middle of a turn, a command would take the place of the turn's task.
fn is_command(text: &str) -> bool {
    let rest = text.trim().strip_prefix('/').unwrap_or_default();
    let name = rest.split(char::is_whitespace).next().unwrap_or_default();
    !name.is_empty() && name.chars().all(|character| character.is_ascii_alphanumeric() || "_:-".contains(character))
}

/// Whole where the conversation keeps it, else its opening; a call kept before calls' inputs were gives the call's
/// line.
fn command_of(item: &Item) -> Option<String> {
    match &item.input {
        Some(Input::Command { command: Attachment::Inline { text, .. } }) => Some(text.clone()),
        Some(Input::Command { command: Attachment::Stored { preview: Some(opening), .. } }) => Some(opening.clone()),
        Some(Input::Command { .. }) | None => Some(item.text.clone()),
        Some(Input::Edit { .. } | Input::Tool { .. }) => None,
    }
}

pub(crate) enum Begun {
    New(Task),
    /// The call's key named this task already.
    Again(Task),
}

/// The summary stays as it is, and nothing is sent to the list, while this lives.
pub struct HeldSummary<'a>(Held<'a>);

impl HeldSummary<'_> {
    pub fn summary(&self) -> &ThreadSummary {
        &self.0.summary
    }
}

/// Every change passes through here under one lock, so the file records changes in the order they were made, and a
/// subscriber's snapshot and the events it then receives never overlap or leave a gap.
pub(crate) struct Record {
    /// Shared with each follower, which lets the conversation go as it leaves.
    state: Arc<Mutex<State>>,
    natives: Natives,
    /// A fork's, once it is served.
    forked: OnceLock<Forked>,
}

/// Makes a fork's agent, which carries on the conversation given it.
pub(crate) type Remake = Box<dyn Fn(Conversation) -> Box<dyn Agent> + Send + Sync>;

/// What a fork shows ahead of its own items, unless it is a side chat, which shows none: those of the thread it was
/// forked from, through the end of the turn it was forked at, read whenever they are shown, so that they are kept once,
/// in that thread's file, and go with it.
struct Forked {
    source: Arc<Record>,
    from: ForkedFrom,
    remake: Remake,
}

/// How a fork is asked for.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ForkAt {
    /// Through the end of the turn this reply of the agent's came in.
    Reply(ItemId),
    SideChat,
}

/// What a fork shows ahead of its own, as [`Forked`] says: the items, the turns they make up, and the ends of those
/// that ended, each oldest first.
#[derive(Default)]
struct Shown {
    items: Vec<Item>,
    turns: Vec<ItemId>,
    turn_ends: Vec<TurnEnd>,
}

/// Where a fork carries on from: the end of a turn of a thread's own, or, for a side chat started before any turn of
/// the thread's ended whole, nothing of it.
pub(crate) struct ForkPoint {
    source: Arc<Record>,
    pub(crate) from: ForkedFrom,
    /// The thread's items through that point, oldest first, which a fork other than a side chat shows ahead of its own.
    pub(crate) items: Vec<Item>,
    /// A side chat's: what the thread has shown since that point, through what runs now, oldest first.
    pub(crate) since: Option<Vec<Item>>,
    /// As [`crate::agent::Fork::native`] says.
    pub(crate) native: Option<(String, Option<String>)>,
    pub(crate) agent: String,
    pub(crate) folder: String,
    pub(crate) project: ProjectId,
    pub(crate) selection: Option<Selection>,
}

impl ForkPoint {
    /// The fork's own items are numbered from it, after those it shows of the thread forked from.
    pub(crate) fn first_item(&self) -> u64 {
        match self.from.side_chat {
            true => 0,
            false => self.items.iter().map(|item| item.id.0 + 1).max().unwrap_or(0),
        }
    }

    /// What the fork's agent takes up.
    pub(crate) fn conversation(&self) -> Conversation {
        let history = self.from.turn.map(|_| crate::handoff::history(self));
        let note = self.since.as_deref().map(|since| crate::handoff::side_chat(self.from.thread, since));
        Conversation::Forked(Fork { native: self.native.clone(), history, note })
    }
}

struct State {
    thread: Snapshot,
    /// The thread's items are set aside, as [`Snapshot::rest`] says, and its file holds them all.
    resting: bool,
    /// How many times they have been set aside, so that a conversation read back outside the lock is known to be the
    /// one still set aside.
    rests: u64,
    next_item: u64,
    journal: Journal,
    /// `None` once the thread is deleted, which ends the events of each subscriber.
    events: Option<Followers>,
    /// As last sent to `list`.
    summary: ThreadSummary,
    list: Listing,
    /// Only a turn this daemon started.
    turn: Option<Running>,
    /// Handed to the agent and yet to be taken up: the agent's already, through any turn set aside before the agent
    /// takes it. The file records the handing once, however many adapters the agent writes the message to.
    handed: Option<ItemId>,
    /// Of each number, the terminals that said they run and have yet to say they ended.
    terminals: HashMap<TerminalNumber, usize>,
    /// It and every message that waited before it are not given to the agent.
    withdrawn: Option<ItemId>,
    titling: Option<u64>,
    next_title: u64,
    naming_branch: Option<oneshot::Sender<FirstMessage>>,
    /// Keeps the waiting messages from the agent while the branch is named, held or not.
    naming: bool,
    notice: Option<String>,
    setup: Option<SettingUp>,
    /// Given as the failure of the next message's turn.
    setup_failed: Option<String>,
    activity: Activity,
    /// The commands the agent waits for that its program stopped listing while no turn ran. They are shown still, since
    /// the agent is woken to their end only as its next turn begins.
    ended: Vec<String>,
    /// What its agent last kept.
    kept: Option<String>,
    /// By the item that opened each turn, as [`crate::agent::Turn::mark`] marked its end.
    marks: HashMap<ItemId, String>,
}

/// Those told of a thread's changes.
#[derive(Default)]
struct Followers {
    channel: Channel,
    watchers: Vec<Watcher>,
}

type Watcher = Box<dyn Fn(&ThreadEvent) + Send>;

/// Made as the first follows and dropped as the last goes: a channel allocates its whole backlog at once, some quarter
/// of a megabyte, which a thread nobody follows would hold for nothing.
type Channel = Option<broadcast::Sender<ThreadEvent>>;

impl Followers {
    fn tell(&self, event: ThreadEvent) {
        self.watchers.iter().for_each(|watcher| watcher(&event));
        if let Some(channel) = &self.channel {
            // No followers is not a failure: the record still holds the change.
            let _ = channel.send(event);
        }
    }
}

/// A thread's changes from when it was followed, which end once the thread is deleted.
pub struct Changes {
    events: broadcast::Receiver<ThreadEvent>,
    thread: Weak<Mutex<State>>,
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
        let mut state = Held(state);
        // To follow takes this lock, so a count of one is this follower alone.
        if let Some(followers) = &mut state.events
            && followers.channel.as_ref().is_some_and(|channel| channel.receiver_count() == 1)
        {
            followers.channel = None;
        }
    }
}

/// A thread's state, locked. As it is let go, the thread's conversation is set aside unless something needs it.
struct Held<'a>(MutexGuard<'a, State>);

impl Deref for Held<'_> {
    type Target = State;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.settle();
    }
}

pub(crate) type FirstMessage = (String, Vec<Attachment>);

/// The project's setup command, from before it runs until it has ended.
struct SettingUp {
    /// `None` until it runs.
    item: Option<ItemId>,
    /// Keeps the waiting messages from the agent, held or not.
    waits: bool,
    stop: Option<oneshot::Sender<()>>,
}

/// What the record takes in, it hands over under the same lock, so the agent hears in the record's order, and hears
/// nothing the record refused.
struct Running {
    to_agent: mpsc::UnboundedSender<FromUser>,
    /// `None` once the user has interrupted.
    interrupt: Option<oneshot::Sender<()>>,
    /// Until the agent takes it up, when the turn opens in the conversation.
    pending: Option<ItemId>,
}

impl State {
    fn next_id(&mut self) -> ItemId {
        let id = ItemId(self.next_item);
        self.next_item += 1;
        id
    }

    /// Whether the conversation stays in memory: while a turn or the project's setup runs, while anyone follows the
    /// thread, and while it watches a pull request, which reads its commands at each look. [`Snapshot::rest`] says
    /// what else keeps it.
    fn needed(&self) -> bool {
        let followed = self.events.as_ref().is_some_and(|followers| followers.channel.is_some());
        self.turn.is_some() || self.setup.is_some() || followed || self.thread.watched().next().is_some()
    }

    /// Sets the conversation aside unless something needs it. Only once the file has every change recorded: until
    /// then the items held here are the only whole copy. From then on the file has every item, since each change to
    /// one is made with the conversation read back.
    fn settle(&mut self) {
        if !self.resting && !self.needed() && self.journal.caught_up() && self.thread.rest() {
            (self.resting, self.rests) = (true, self.rests + 1);
        }
    }
}

impl Record {
    fn open(stored: StoredThread, list: Listing) -> Self {
        let StoredThread { thread, next_item, journal, activity, kept, rested, .. } = stored;
        let events = Some(Followers::default());
        let summary = ThreadSummary { active: activity.sent_or_made(), ..thread.summary() };
        // No one following the list is not a failure.
        let _ = list.send(ListChange::Listed(summary.clone()));
        Self {
            state: Arc::new(Mutex::new(State {
                thread,
                resting: rested,
                rests: 0,
                next_item,
                journal,
                events,
                summary,
                list,
                turn: None,
                handed: None,
                terminals: HashMap::new(),
                withdrawn: None,
                titling: None,
                next_title: 0,
                naming_branch: None,
                naming: false,
                notice: None,
                setup: None,
                setup_failed: None,
                activity,
                ended: Vec::new(),
                kept,
                marks: HashMap::new(),
            })),
            natives: Natives::none(),
            forked: OnceLock::new(),
        }
    }

    /// The thread a fork shows items of, and the turn it shows them through; `None` for a side chat or no fork.
    fn inherits(&self) -> Option<(&Arc<Self>, ItemId)> {
        let Forked { source, from, .. } = self.forked.get()?;
        Some((source, from.turn.filter(|_| !from.side_chat)?))
    }

    /// What a fork shows ahead of its own, as [`Forked`] says; nothing for a thread that shows none, or once the thread
    /// it was forked from no longer has it.
    fn inherited(&self) -> Shown {
        let Some((source, turn)) = self.inherits() else { return Shown::default() };
        source.through(turn).unwrap_or_default()
    }

    /// For a fork about to take its first turn of its own: an agent that carries on from where the thread it was
    /// forked from stands now; `None` for no fork, and once that thread is gone or no longer has the turn forked at.
    fn reforked(&self) -> Option<Box<dyn Agent>> {
        let Forked { source, from, remake } = self.forked.get()?;
        Some(remake(source.point(from.clone())?.conversation()))
    }

    /// What it shows, what it was forked with first, through the end of the turn `turn` opened; `None` once it is
    /// deleted, or where it has no such turn.
    fn through(&self, turn: ItemId) -> Option<Shown> {
        let mut shown = self.inherited();
        let state = self.lock();
        state.events.as_ref()?;
        let thread = &state.thread;
        let (at, end) = (thread.turns.iter().position(|opening| *opening == turn)?, turn_end(thread, turn)?);
        let turns = &thread.turns[..=at];
        shown.items.extend_from_slice(&thread.items[..end]);
        shown.turns.extend_from_slice(turns);
        shown.turn_ends.extend(thread.turn_ends.iter().filter(|end| turns.contains(&end.turn)).cloned());
        Some(shown)
    }

    /// The thread whose own item `item` is, of this one and those it shows items of.
    fn holder(self: &Arc<Self>, item: ItemId) -> Option<Arc<Self>> {
        if self.lock().thread.items.iter().any(|own| own.id == item) {
            return Some(self.clone());
        }
        let (source, turn) = self.inherits()?;
        source.through(turn)?.items.iter().any(|shown| shown.id == item).then_some(())?;
        source.holder(item)
    }

    /// What a fork through the end of the turn the agent's reply `reply` came in is forked from, once that turn has ended.
    fn fork_from(&self, reply: ItemId) -> Result<ForkedFrom, String> {
        let state = self.lock();
        let thread = &state.thread;
        if thread.delegated_from.as_ref().is_some_and(|from| from.native) {
            return Err(PROVIDERS_OWN.to_owned());
        }
        let at = thread.items.iter().position(|item| item.id == reply);
        let Some(at) = at.filter(|at| thread.items[*at].kind == ItemKind::AssistantText) else {
            return Err("only a reply of the agent's can be forked from".to_owned());
        };
        let openings: HashSet<ItemId> = thread.turns.iter().copied().collect();
        let turn = thread.items[..at].iter().rev().find(|item| openings.contains(&item.id)).map(|item| item.id);
        let title = format!("{} fork", thread.title());
        match turn {
            Some(turn) if thread.running_turn == Some(turn) => {
                Err("its turn is still running; fork from it once the turn ends".to_owned())
            }
            Some(turn) => Ok(ForkedFrom { thread: thread.id, turn: Some(turn), title, side_chat: false }),
            None => Err("that reply answered no turn of this thread's".to_owned()),
        }
    }

    /// What a side chat beside this thread is forked from: the end of its last turn that ended whole, as T3 Code starts
    /// one from the latest that completed, or nothing where none has.
    fn side_chat_from(&self) -> Result<ForkedFrom, String> {
        let state = self.lock();
        let thread = &state.thread;
        if thread.delegated_from.as_ref().is_some_and(|from| from.native) {
            return Err(PROVIDERS_OWN.to_owned());
        }
        if thread.forked_from.as_ref().is_some_and(|from| from.side_chat) {
            return Err("a side chat cannot start a side chat of its own".to_owned());
        }
        let cut = |item: &Item| matches!(item.kind, ItemKind::Failure | ItemKind::Interruption);
        let whole = thread.turns.iter().rev().copied().find(|turn| {
            let start = thread.items.iter().position(|item| item.id == *turn);
            let items = start.zip(turn_end(thread, *turn)).map(|(start, end)| &thread.items[start..end]);
            thread.running_turn != Some(*turn) && items.is_some_and(|items| !items.iter().any(cut))
        });
        Ok(ForkedFrom { thread: thread.id, turn: whole, title: SIDE_CHAT.to_owned(), side_chat: true })
    }

    /// As `from` says, from this thread as it stands now.
    fn point(self: &Arc<Self>, from: ForkedFrom) -> Option<ForkPoint> {
        let items = match from.turn {
            Some(turn) => self.through(turn)?.items,
            None => Vec::new(),
        };
        let since = match from.side_chat {
            true => Some(self.since(from.turn)?),
            false => None,
        };
        let state = self.peek();
        state.events.as_ref()?;
        let thread = &state.thread;
        let native = from.turn.and_then(|turn| {
            // With no mark, only a conversation that ends with this turn is carried on whole.
            let whole = thread.turns.last() == Some(&turn) && thread.running_turn.is_none();
            let kept = state.kept.clone()?;
            match state.marks.get(&turn) {
                Some(mark) => Some((kept, Some(mark.clone()))),
                None => whole.then_some((kept, None)),
            }
        });
        Some(ForkPoint {
            source: self.clone(),
            from,
            items,
            since,
            native,
            agent: thread.agent.clone(),
            folder: thread.folder.clone(),
            project: thread.project,
            selection: thread.selection.clone(),
        })
    }

    /// What it shows after the end of the turn `turn` opened, or, with no turn, all it shows; `None` once it is deleted,
    /// or where it has no such turn.
    fn since(&self, turn: Option<ItemId>) -> Option<Vec<Item>> {
        let mut since = match turn {
            Some(_) => Vec::new(),
            None => self.inherited().items,
        };
        let state = self.lock();
        state.events.as_ref()?;
        let thread = &state.thread;
        let start = match turn {
            Some(turn) => turn_end(thread, turn)?,
            None => 0,
        };
        since.extend_from_slice(&thread.items[start..]);
        Some(since)
    }

    pub(crate) fn id(&self) -> ThreadId {
        self.peek().thread.id
    }

    /// The thread with its conversation, read back from its file first where it was set aside: for whatever reads an
    /// item or changes one. Blocks on the disk then, but reads outside the lock, which a long conversation would
    /// otherwise hold for as long as it takes to read, from everything else that needs the thread. One that cannot be
    /// read stays set aside, to be read at the next asking.
    fn lock(&self) -> Held<'_> {
        let mut state = self.peek();
        // A deleted thread's file is gone.
        while state.resting && state.events.is_some() {
            let (id, rests, lines) = (state.thread.id, state.rests, state.journal.whole_lines());
            drop(state);
            let read = Store::conversation(id, &lines);
            state = self.peek();
            // Read back by another and set aside again meanwhile, perhaps changed since this read.
            if !state.resting || state.events.is_none() || state.rests != rests {
                continue;
            }
            match read {
                Ok(items) => (state.thread.items, state.resting) = (items, false),
                Err(why) => {
                    eprintln!("lithiumd: cannot read the conversation of thread {}: {why}", id.0);
                    break;
                }
            }
        }
        state
    }

    /// The thread as it is held, its conversation perhaps set aside as [`Snapshot::rest`] says: for whatever reads no
    /// item and changes none. One set aside has no item open.
    fn peek(&self) -> Held<'_> {
        // Nothing panics while the lock is held except on a bug that already corrupted the thread.
        Held(self.state.lock().expect("the thread record is consistent"))
    }

    /// `None` once the thread is deleted.
    fn follow(&self, state: &mut State) -> Option<Changes> {
        let channel = &mut state.events.as_mut()?.channel;
        let events = match channel {
            Some(channel) => channel.subscribe(),
            None => {
                let (made, events) = broadcast::channel(EVENT_BACKLOG);
                *channel = Some(made);
                events
            }
        };
        Some(Changes { events, thread: Arc::downgrade(&self.state) })
    }

    pub(crate) fn natives(&self) -> &Natives {
        &self.natives
    }

    pub(crate) fn latest_item(&self) -> Option<ItemId> {
        self.lock().thread.items.last().map(|item| item.id)
    }

    pub(crate) fn running_turn(&self) -> Option<ItemId> {
        self.peek().thread.running_turn
    }

    pub(crate) fn selection(&self) -> Option<Selection> {
        self.peek().thread.selection.clone()
    }

    pub(crate) fn select(&self, selection: Selection) {
        let mut state = self.peek();
        if state.thread.selection.as_ref().is_some_and(|held| *held != selection) {
            Self::publish_locked(&mut state, ThreadEvent::Selected { selection });
        }
    }

    /// Returns whether it was recorded, which it is unless the store has closed.
    pub(crate) fn publish(&self, event: ThreadEvent) -> bool {
        Self::publish_locked(&mut self.lock(), event)
    }

    /// A turn the agent started opens in the conversation at once; a message's, once the agent takes the message up.
    pub(crate) fn begin_turn(
        &self,
        opening: &Opening,
    ) -> Option<(ItemId, mpsc::UnboundedReceiver<FromUser>, oneshot::Receiver<()>)> {
        let mut state = self.lock();
        let (item, pending) = match opening {
            Opening::Message(_) if state.journal.closed() => return None,
            Opening::Message(message) => (message.id, Some(message.id)),
            Opening::Woke(text) => {
                let item = state.next_id();
                if !Self::publish_locked(&mut state, ThreadEvent::Woke { item, text: text.clone(), at: None }) {
                    return None;
                }
                (item, None)
            }
        };
        let ((to_agent, from_user), (interrupt, interrupted)) = (mpsc::unbounded_channel(), oneshot::channel());
        state.turn = Some(Running { to_agent, interrupt: Some(interrupt), pending });
        let ended = std::mem::take(&mut state.ended);
        if !ended.is_empty() {
            let went = |command: &BackgroundCommand| command.id.as_ref().is_some_and(|id| ended.contains(id));
            let commands = state.thread.commands.iter().filter(|command| !went(command)).cloned().collect();
            Self::tell_locked(&mut state, ThreadEvent::Commands { commands });
        }
        Some((item, from_user, interrupted))
    }

    pub(crate) fn take_up(&self) {
        let mut state = self.lock();
        if let Some(message) = state.turn.as_mut().and_then(|turn| turn.pending.take()) {
            state.handed = state.handed.filter(|handed| *handed != message);
            Self::publish_locked(&mut state, ThreadEvent::TurnStarted { message, at: None });
            if let Some(text) = state.notice.take() {
                let item = state.next_id();
                let notice = ThreadEvent::ItemStarted { item, kind: ItemKind::Notice, text, at: None };
                Self::publish_locked(&mut state, notice);
                Self::publish_locked(&mut state, ThreadEvent::ItemCompleted { item, at: None });
            }
        }
    }

    fn handed(state: &State) -> bool {
        state.turn.as_ref().is_some_and(|turn| turn.pending.is_some() && turn.pending == state.handed)
    }

    pub(crate) fn hand_over(&self, selection: Option<&Selection>) -> Result<(), TurnFailed> {
        let mut state = self.peek();
        let Some(message) = state.turn.as_ref().and_then(|turn| turn.pending) else {
            return Ok(());
        };
        if !Self::handed(&state) {
            if Self::interrupted(&state) {
                return Err(TurnFailed(INTERRUPTED.to_owned()));
            }
            state.journal.hand_over(message).map_err(|reason| agent::unsaved(&reason))?;
            state.handed = Some(message);
        }
        if let Some(selection) = selection
            && state.thread.selection.as_ref().is_some_and(|held| held != selection)
        {
            Self::publish_locked(&mut state, ThreadEvent::Selected { selection: selection.clone() });
        }
        Ok(())
    }

    /// The message still waits, and is the agent's still if it was handed it.
    pub(crate) fn set_aside(&self) -> bool {
        let mut state = self.peek();
        let untouched = state.turn.as_ref().is_some_and(|turn| turn.pending.is_some() && turn.interrupt.is_some());
        if untouched {
            state.turn = None;
            // The turn ends with no event of its own that would say its start is over.
            if state.thread.starting.is_some() {
                Self::tell_locked(&mut state, ThreadEvent::Starting { starting: None });
            }
        }
        untouched
    }

    /// Also the number of the folder's checkpoint once they had all ended.
    pub(crate) fn turns(&self) -> usize {
        self.peek().thread.turns.len()
    }

    fn rewindable(&self, message: ItemId) -> Result<(usize, usize), String> {
        let state = self.lock();
        if state.turn.is_some() {
            return Err(INTERRUPT_FIRST.to_owned());
        }
        let thread = &state.thread;
        let users = thread.items.iter().any(|item| {
            item.id == message && item.kind == ItemKind::UserMessage && thread.woken_by(message).next().is_none()
        });
        let kept = thread.turns.iter().position(|turn| *turn == message).filter(|_| users);
        let kept = kept.ok_or_else(|| "That message did not open a turn of this conversation.".to_owned())?;
        Ok((kept, thread.turns.len()))
    }

    fn rewound(&self, message: ItemId) -> bool {
        Self::publish_locked(&mut self.lock(), ThreadEvent::Rewound { message })
    }

    pub(crate) fn end_turn(&self) {
        let mut state = self.lock();
        state.turn = None;
        Self::publish_locked(&mut state, ThreadEvent::TurnCompleted { at: None });
        Self::wake_locked(&mut state);
    }

    /// A task the agent named `request` already is returned instead. The error says why the file could not take it.
    pub(crate) fn start_task(
        &self,
        request: Option<&str>,
        task: impl FnOnce(u32, Option<ItemId>) -> Task,
    ) -> Result<Begun, String> {
        let mut state = self.lock();
        let held = state.thread.tasks.iter().find(|held| request.is_some() && held.request.as_deref() == request);
        if let Some(held) = held {
            return Ok(Begun::Again(held.clone()));
        }
        let id = u32::try_from(state.thread.tasks.len() + 1).map_err(|_| "the thread has delegated too many tasks")?;
        let task =
            Task { started: Some(crate::projects::now()), ..task(id, state.thread.items.last().map(|item| item.id)) };
        let started = ThreadEvent::TaskStarted { task: Box::new(task.clone()) };
        match state.journal.record_whole(&started) {
            Ok(()) => {}
            Err(Unrecorded::Closed) => return Err("the daemon is stopping".to_owned()),
            Err(Unrecorded::Failed(why)) => return Err(why),
        }
        Self::tell_locked(&mut state, started);
        Ok(Begun::New(task))
    }

    /// A subagent the provider ran is delivered as it ends, since the agent heard of its end from its provider, unless
    /// the provider left its end `unread`.
    fn end_tasks(&self, ended: Vec<(u32, TaskStatus, Attachment)>, unread: bool) -> bool {
        let mut state = self.peek();
        let mut told = false;
        for (task, status, result) in ended {
            let Some(native) = state.thread.task(task).filter(|task| task.ended.is_none()).map(Task::is_native) else {
                continue;
            };
            Self::publish_locked(
                &mut state,
                ThreadEvent::TaskEnded { task, status, result, at: Some(crate::projects::now()) },
            );
            match native && !unread {
                true => drop(Self::publish_locked(&mut state, ThreadEvent::TaskDelivered { task })),
                false => told = true,
            }
        }
        told
    }

    pub(crate) fn runs_of(&self, native: &str) -> Vec<Task> {
        let state = self.peek();
        state.thread.tasks.iter().filter(|task| task.native.as_deref() == Some(native)).cloned().collect()
    }

    fn select_task(&self, task: u32, selection: Selection) {
        let mut state = self.peek();
        if state.thread.task(task).is_some_and(|task| task.ended.is_none()) {
            Self::publish_locked(&mut state, ThreadEvent::TaskSelected { task, selection });
        }
    }

    fn progress(&self, task: u32, progress: String) {
        let mut state = self.peek();
        if state.thread.task(task).is_some_and(|task| task.ended.is_none()) {
            Self::tell_locked(&mut state, ThreadEvent::TaskProgressed { task, progress });
        }
    }

    fn deliver(&self, task: u32) {
        let mut state = self.peek();
        if state.thread.task(task).is_some_and(|task| task.ended.is_some() && task.delivered.is_none()) {
            Self::publish_locked(&mut state, ThreadEvent::TaskDelivered { task });
        }
    }

    fn dispose(&self, task: u32) {
        let mut state = self.peek();
        if state.thread.task(task).is_some_and(|task| task.delivered.is_none()) {
            Self::publish_locked(&mut state, ThreadEvent::TaskDelivered { task });
        }
    }

    pub(crate) fn wake(&self) -> bool {
        let mut state = self.peek();
        state.turn.is_none() && Self::wake_locked(&mut state)
    }

    /// Its agent is told with the next message instead, as [`Self::wait`] does.
    pub(crate) fn wake_unless_settled(&self) -> bool {
        let mut state = self.peek();
        state.turn.is_none() && state.thread.place.settled.is_none() && Self::wake_locked(&mut state)
    }

    fn wake_locked(state: &mut State) -> bool {
        let ended: Vec<&Task> =
            state.thread.tasks.iter().filter(|task| task.ended.is_some() && task.delivered.is_none()).collect();
        if ended.is_empty() {
            return false;
        }
        let (text, tasks) = (delegation::wake_text(&ended), ended.iter().map(|task| task.id).collect());
        let (item, held) = (state.next_id(), Self::arrives_held(state));
        let woken = Self::publish_locked(state, ThreadEvent::WakeWaiting { item, text, tasks, news: None, held });
        if woken && !held {
            Self::ahead_of_held(state, item);
        }
        Self::unsettle_locked(state);
        woken
    }

    fn interrupted(state: &State) -> bool {
        state.turn.as_ref().is_some_and(|turn| turn.interrupt.is_none())
    }

    pub(crate) fn end(&self, item: ItemId, event: ThreadEvent) {
        let mut state = self.lock();
        if state.thread.items.iter().rev().any(|open| open.id == item && open.state == ItemState::Open) {
            Self::publish_locked(&mut state, event);
        }
    }

    /// A setup the daemon stopped during ends failed. Where no turn has opened since and a message waits, the agent
    /// was waiting for it, so it is left to run again first, as T3 Code prepares a run again that a restart cut short.
    fn end_setup_cut_short(&self, setting_up: bool) {
        let mut state = self.peek();
        let thread = &state.thread;
        let open = thread.items.iter().position(|item| item.kind == ItemKind::Setup && item.state == ItemState::Open);
        let again = open.is_some_and(|at| {
            !thread.items[at..].iter().any(|item| thread.turns.contains(&item.id)) && thread.next_waiting().is_some()
        });
        if let Some(at) = open {
            let item = state.thread.items[at].id;
            let text = "The daemon stopped while the setup command ran.".to_owned();
            let attachment = Attachment::Inline { media_type: "text/plain".to_owned(), text };
            Self::publish_locked(&mut state, ThreadEvent::AttachmentAdded { item, attachment });
            Self::publish_locked(&mut state, ThreadEvent::ItemFailed { item, at: None });
        }
        if setting_up || again {
            state.setup = Some(SettingUp { item: None, waits: true, stop: None });
        }
    }

    pub(crate) fn end_open(&self, ending: impl Fn(ItemId, ItemKind) -> ThreadEvent) {
        let mut state = self.lock();
        let open: Vec<_> = state
            .thread
            .items
            .iter()
            // A setup command runs beside the turns, and ends as it does.
            .filter(|item| item.state == ItemState::Open && item.kind != ItemKind::Setup)
            .map(|item| (item.id, item.kind))
            .collect();
        for (item, kind) in open {
            Self::publish_locked(&mut state, ending(item, kind));
        }
    }

    fn open_asking(state: &State) -> Vec<ItemId> {
        let open = |item: &&Item| item.kind.asks_the_user() && item.state == ItemState::Open;
        state.thread.items.iter().filter(open).map(|item| item.id).collect()
    }

    fn answerable(state: &State, id: ItemId) -> Option<&Item> {
        let open = |item: &&Item| item.id == id && item.kind.asks_the_user() && item.state == ItemState::Open;
        state.thread.items.iter().rev().find(open).filter(|_| !Self::interrupted(state))
    }

    fn interrupt(&self, turn: Option<ItemId>, hold: bool) {
        let mut state = self.lock();
        // A subagent's child shows what its provider runs, which the user does not interrupt from here.
        if state.thread.delegated_from.as_ref().is_some_and(|from| from.native) {
            return;
        }
        let pending = state.turn.as_ref().and_then(|running| running.pending);
        if turn.is_some_and(|turn| state.thread.running_turn != Some(turn) && pending != Some(turn)) {
            return;
        }
        if hold && state.turn.as_ref().is_some_and(|running| running.interrupt.is_some()) {
            Self::hold_locked(&mut state);
        }
        let Some(interrupt) = state.turn.as_mut().and_then(|running| running.interrupt.take()) else {
            return;
        };
        for item in Self::open_asking(&state) {
            Self::publish_locked(&mut state, ThreadEvent::ItemFailed { item, at: None });
        }
        // An agent whose turn is ending as this comes no longer listens, and its turn ends as it would have.
        let _ = interrupt.send(());
        Self::tell_agent(&state, FromUser::Interrupt);
    }

    fn answer(&self, item: ItemId, answer: Answer) {
        let mut state = self.lock();
        let fits = Self::answerable(&state, item)
            .and_then(|item| item.request.as_ref())
            .is_some_and(|request| answer.fits(request));
        if fits && Self::publish_locked(&mut state, ThreadEvent::Answered { item, answer: answer.clone(), at: None }) {
            Self::tell_agent(&state, FromUser::Answer { request: item, answer });
        }
    }

    fn reply(&self, item: ItemId, question: u32, reply: Reply) {
        let mut state = self.lock();
        let Some(questions) = Self::answerable(&state, item).and_then(|item| item.questions.as_ref()) else { return };
        let mut replies = questions.replies.clone();
        let last = replies.len() + 1 == questions.asked.len();
        if !questions.takes(question, &reply)
            || !Self::publish_locked(&mut state, ThreadEvent::Replied { item, reply: reply.clone(), at: None })
        {
            return;
        }
        if last {
            replies.push(reply);
            Self::tell_agent(&state, FromUser::Reply { questions: item, replies });
        }
    }

    fn see(&self, turn: Option<ItemId>) {
        let mut state = self.peek();
        let ended = state.thread.ended;
        if ended.is_some() && turn.is_none_or(|turn| ended == Some(turn)) && turn != state.thread.seen {
            Self::publish_locked(&mut state, ThreadEvent::Seen { turn });
        }
    }

    fn tell_agent(state: &State, action: FromUser) {
        if let Some(running) = &state.turn {
            let _ = running.to_agent.send(action);
        }
    }

    pub(crate) fn ask(&self, text: String, call: Option<ItemId>, input: Option<Attachment>, takes: Takes) -> ItemId {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, ThreadEvent::Asked { item, text, call, input, takes, at: None });
        Self::fail_if_interrupted(&mut state, item);
        item
    }

    pub(crate) fn ask_questions(&self, questions: Vec<Question>) -> ItemId {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, ThreadEvent::Questioned { item, questions, at: None });
        Self::fail_if_interrupted(&mut state, item);
        item
    }

    fn fail_if_interrupted(state: &mut State, item: ItemId) {
        if Self::interrupted(state) {
            Self::publish_locked(state, ThreadEvent::ItemFailed { item, at: None });
        }
    }

    /// A message the agent was handed already is its own, as before a turn the agent woke for, and is never refused.
    fn refusal(&self, folder: &str) -> Option<Ending> {
        let mut state = self.peek();
        if Self::handed(&state) {
            return None;
        }
        let message = state.turn.as_ref().and_then(|turn| turn.pending);
        if message.is_some_and(|message| state.withdrawn.is_some_and(|last| message.0 <= last.0)) {
            let why = "The task this thread works on was stopped, so this message was not sent to the agent.";
            return Some(Ending::Interrupted(why.to_owned()));
        }
        if Self::interrupted(&state) {
            return Some(Ending::Interrupted(INTERRUPTED.to_owned()));
        }
        if let Some(why) = message.and_then(|_| state.setup_failed.take()) {
            return Some(Ending::Failed(TurnFailed(why)));
        }
        drop(state);
        (!Path::new(folder).is_dir()).then(|| {
            Ending::Failed(TurnFailed(format!(
                "The folder this thread works in, {folder}, is not there, so the message was not sent to the agent. \
                 Messages are answered again once it is back."
            )))
        })
    }

    fn withdraw(&self) {
        let mut state = self.peek();
        if let Some(last) = state.thread.waiting.last() {
            state.withdrawn = Some(last.id);
        }
    }

    /// For the agent alone: no client is sent it, and the thread does not hold it.
    pub(crate) fn keep(&self, kept: &str) {
        let mut state = self.peek();
        state.journal.keep(kept);
        state.kept = Some(kept.to_owned());
    }

    pub(crate) fn mark(&self, turn: ItemId, cursor: &str) {
        self.peek().marks.insert(turn, cursor.to_owned());
    }

    /// Only a change is written, so each is written once however often the provider says the same.
    pub(crate) fn settle(&self, said: Settings) {
        let mut state = self.peek();
        let held = &state.thread.settings;
        let (mode, runtime_mode, plan) = match said.mode {
            Some(mode) => (Some(mode), said.runtime_mode, said.plan),
            None => (held.mode.clone(), held.runtime_mode, held.plan),
        };
        let settings = Settings { model: said.model.or_else(|| held.model.clone()), mode, runtime_mode, plan };
        if settings != *held {
            Self::publish_locked(&mut state, ThreadEvent::SettingsChanged { settings });
        }
    }

    /// Not recorded in the thread's file: limits are the account's, which the daemon does not keep.
    pub(crate) fn show_limits(&self, limits: &Limits) {
        let mut state = self.peek();
        if state.thread.limits != *limits {
            Self::tell_locked(&mut state, ThreadEvent::LimitsChanged { limits: limits.clone() });
        }
    }

    /// Not recorded in the thread's file: the provider says it again in the next turn.
    pub(crate) fn show_context(&self, context: Context) {
        let mut state = self.peek();
        if state.thread.context != Some(context) {
            Self::tell_locked(&mut state, ThreadEvent::ContextChanged { context });
        }
    }

    /// Not recorded in the thread's file, as a provider starts only while the daemon runs.
    pub(crate) fn show_starting(&self, starting: Option<&str>) {
        let mut state = self.peek();
        if state.thread.starting.as_deref() != starting {
            let starting = starting.map(str::to_owned);
            Self::tell_locked(&mut state, ThreadEvent::Starting { starting });
        }
    }

    /// Not recorded in the thread's file, as they run only while the provider's program does. One the agent waits for
    /// is waited for while it is among them, and stays shown past them until the thread's next turn begins, where none
    /// runs.
    pub(crate) fn show_commands(&self, mut commands: Vec<BackgroundCommand>) {
        let mut state = self.peek();
        let idle = state.turn.is_none();
        let (mut shown, mut ended) = (Vec::new(), Vec::new());
        for was in state.thread.commands.iter().filter(|was| was.awaited) {
            match commands.iter_mut().find(|command| command.id == was.id) {
                Some(command) => command.awaited = true,
                None if idle => {
                    ended.extend(was.id.clone());
                    shown.push(was.clone());
                }
                None => {}
            }
        }
        shown.append(&mut commands);
        state.ended = ended;
        if state.thread.commands != shown {
            Self::tell_locked(&mut state, ThreadEvent::Commands { commands: shown });
        }
    }

    /// The provider's program has ended, and every command with it.
    pub(crate) fn end_commands(&self) {
        let mut state = self.peek();
        state.ended.clear();
        if !state.thread.commands.is_empty() {
            Self::tell_locked(&mut state, ThreadEvent::Commands { commands: Vec::new() });
        }
    }

    /// Those of `ids` that can be waited for, which are now waited for or not as `awaited` says.
    pub(crate) fn await_commands(&self, ids: &[String], awaited: bool) -> Vec<String> {
        let mut state = self.peek();
        let (mut commands, mut matched) = (state.thread.commands.clone(), Vec::new());
        for command in &mut commands {
            if let Some(id) = command.id.as_ref().filter(|id| ids.contains(id)) {
                command.awaited = awaited;
                matched.push(id.clone());
            }
        }
        if !awaited {
            // One shown past its end was shown only because it was waited for.
            let went = |id: &String| matched.contains(id) && state.ended.contains(id);
            commands.retain(|command| !command.id.as_ref().is_some_and(went));
            state.ended.retain(|id| !matched.contains(id));
        }
        if state.thread.commands != commands {
            Self::tell_locked(&mut state, ThreadEvent::Commands { commands });
        }
        matched
    }

    pub(crate) fn start(&self, starting: impl FnOnce(ItemId) -> ThreadEvent) -> ItemId {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, starting(item));
        item
    }

    fn wait(
        &self,
        text: String,
        send_id: SendId,
        selection: Option<Selection>,
        attachments: Vec<Attachment>,
        unattended: bool,
    ) -> Result<Option<ItemId>, String> {
        let mut state = self.lock();
        if state.thread.holds(send_id) {
            return Ok(None);
        }
        if state.thread.place.archived.is_some() {
            return Err("this thread is archived, and takes no message until it is unarchived".to_owned());
        }
        // The agent hears first of tasks it was not told of, as a settled thread's agent is not when the daemon comes
        // back.
        if state.turn.is_none() {
            Self::wake_locked(&mut state);
        }
        // Only a choice the agent takes is kept.
        let selection = selection.filter(|_| state.thread.selection.is_some());
        let (item, held, send_id) = (ItemId(state.next_item), Self::arrives_held(&state), Some(send_id));
        let first = state.naming_branch.is_some().then(|| (text.clone(), attachments.clone()));
        let waiting = ThreadEvent::MessageWaiting { item, text, send_id, selection, attachments, held, unattended };
        match state.journal.record_whole(&waiting) {
            Ok(()) => {}
            Err(Unrecorded::Closed) => return Ok(None),
            Err(Unrecorded::Failed(why)) => return Err(why),
        }
        state.next_id();
        state.activity = state.activity.resumed_at(crate::projects::now(), unattended);
        state.journal.activity(state.activity);
        Self::tell_locked(&mut state, waiting);
        if !held {
            Self::ahead_of_held(&mut state, item);
        }
        Self::unsettle_locked(&mut state);
        if let (Some(naming), Some(first)) = (state.naming_branch.take(), first) {
            state.naming = naming.send(first).is_ok();
        }
        Ok(Some(item))
    }

    fn arrives_held(state: &State) -> bool {
        state.turn.is_some() && state.thread.holds_queue()
    }

    /// A move the file cannot take leaves it last, as it came.
    fn ahead_of_held(state: &mut State, item: ItemId) {
        let first = state.thread.waiting.iter().find(|waiting| waiting.held).map(|waiting| waiting.id);
        if let Some(before) = first {
            Self::publish_locked(state, ThreadEvent::WaitingMoved { item, before: Some(before) });
        }
    }

    /// Not a message that is the agent's already, handed or being given by the running turn, nor one withdrawn, which
    /// is not to be given at all.
    fn hold_locked(state: &mut State) {
        let pending = state.turn.as_ref().and_then(|running| running.pending);
        let withdrawn = state.withdrawn;
        let holds = |waiting: &&WaitingMessage| {
            !waiting.held
                && Some(waiting.id) != pending
                && Some(waiting.id) != state.handed
                && withdrawn.is_none_or(|last| waiting.id.0 > last.0)
        };
        let items: Vec<ItemId> = state.thread.waiting.iter().filter(holds).map(|waiting| waiting.id).collect();
        if !items.is_empty() {
            Self::publish_locked(state, ThreadEvent::Held { items });
        }
    }

    /// Nobody reviews a message no person wrote, so it is not kept held.
    pub(crate) fn release_unattended(&self) {
        Self::release_locked(&mut self.peek(), |waiting| waiting.unattended);
    }

    fn release_locked(state: &mut State, which: impl Fn(&WaitingMessage) -> bool) -> bool {
        let released = |waiting: &&WaitingMessage| waiting.held && which(waiting);
        let items: Vec<ItemId> = state.thread.waiting.iter().filter(released).map(|waiting| waiting.id).collect();
        !items.is_empty() && Self::publish_locked(state, ThreadEvent::Released { items })
    }

    fn end_watches_locked(state: &mut State) {
        let ended: Vec<ThreadEvent> = (state.thread.pull_requests.iter())
            .filter_map(|link| {
                let watch = Box::new(PullRequestWatch { ended: true, ..link.watching()?.clone() });
                let (host, repository, number) = (link.host.clone(), link.repository.clone(), link.number);
                Some(ThreadEvent::PullRequestWatched { host, repository, number, watch })
            })
            .collect();
        for event in ended {
            Self::publish_locked(state, event);
        }
    }

    fn unsettle_locked(state: &mut State) {
        if state.thread.place.settled.is_some() {
            Self::publish_locked(state, ThreadEvent::Unsettled);
        }
    }

    fn working_locked(state: &State) -> bool {
        // A message's turn runs from when the message is to be handed to the agent, before the thread says it does.
        state.turn.is_some() || state.thread.running_turn.is_some() || !state.thread.waiting.is_empty()
    }

    fn move_to(&self, project: ProjectId) -> Result<(), String> {
        let state = &mut self.peek();
        if state.thread.project == project {
            return Ok(());
        }
        if Self::working_locked(state) {
            return Err("it still has work in progress. Finish or stop it first.".to_owned());
        }
        let event = ThreadEvent::ProjectChanged { project };
        match state.journal.record_whole(&event) {
            Ok(()) => {}
            Err(Unrecorded::Closed) => return Err("the daemon is stopping".to_owned()),
            Err(Unrecorded::Failed(why)) => return Err(why),
        }
        Self::tell_locked(state, event);
        Ok(())
    }

    fn organize(&self, change: Organize, now: u64) -> Result<(), String> {
        Self::organize_locked(&mut self.peek(), change, now)
    }

    fn organize_locked(state: &mut State, change: Organize, now: u64) -> Result<(), String> {
        let thread = &state.thread;
        let place = thread.place;
        // A message's turn runs from when the message is to be handed to the agent, before the thread says it does.
        let running = state.turn.is_some() || thread.running_turn.is_some();
        let event = match change {
            Organize::Rename(title) => {
                let title = title.trim();
                if title.is_empty() {
                    return Err("a thread's title cannot be empty".to_owned());
                }
                (title != thread.title()).then(|| ThreadEvent::Renamed { title: title.to_owned() })
            }
            Organize::Archive if place.archived.is_some() => return Err("it is archived already".to_owned()),
            Organize::Unarchive => match place.archived {
                Some(_) => Some(ThreadEvent::Unarchived),
                None => return Err("it is not archived".to_owned()),
            },
            _ if place.archived.is_some() => return Err("it is archived: unarchive it first".to_owned()),
            Organize::Pin => place.pinned.is_none().then_some(ThreadEvent::Pinned { at: now }),
            Organize::Unpin => place.pinned.is_some().then_some(ThreadEvent::Unpinned),
            Organize::Settle if thread.state() == ThreadState::Asking => {
                return Err("it is waiting on an approval or question. Answer it before settling.".to_owned());
            }
            Organize::Settle if running => return Err("it is still running. Stop it before settling.".to_owned()),
            Organize::Settle if !thread.waiting.is_empty() => {
                return Err("it has a queued message. Send it or remove it from the queue before settling.".to_owned());
            }
            Organize::Settle => place.settled.is_none().then_some(ThreadEvent::Settled { at: now }),
            Organize::Unsettle => place.settled.is_some().then_some(ThreadEvent::Unsettled),
            Organize::Archive if running || !thread.waiting.is_empty() => {
                return Err("it is still running. Stop it before archiving.".to_owned());
            }
            Organize::Archive if thread.tasks.iter().any(|task| task.ended.is_none()) => {
                return Err("it has running delegated tasks. Wait for them or cancel them before archiving.".to_owned());
            }
            Organize::Archive => Some(ThreadEvent::Archived { at: now }),
        };
        let Some(event) = event else { return Ok(()) };
        match state.journal.record_whole(&event) {
            Ok(()) => {}
            Err(Unrecorded::Closed) => return Err("the daemon is stopping".to_owned()),
            Err(Unrecorded::Failed(why)) => return Err(why),
        }
        let ends_watches = matches!(event, ThreadEvent::Settled { .. } | ThreadEvent::Archived { .. });
        let renamed = matches!(event, ThreadEvent::Renamed { .. });
        Self::tell_locked(state, event);
        if ends_watches {
            Self::end_watches_locked(state);
        }
        // A title the user gives stands over one being written.
        if renamed {
            Self::stop_titling(state);
        }
        Ok(())
    }

    fn begin_title(&self, send_id: SendId) -> Option<Titling> {
        let mut state = self.lock();
        let thread = &state.thread;
        if thread.renamed.is_some() || thread.delegated_from.is_some() || state.events.is_none() {
            return None;
        }
        let items = thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage);
        let items = items.map(|item| (item.send_id, &item.text, &item.attachments));
        let waiting = thread.waiting.iter().map(|message| (message.send_id, &message.text, &message.attachments));
        let mut sent = None;
        for (named, text, attachments) in items.chain(waiting) {
            match named == Some(send_id) {
                true => sent = Some((text, attachments)),
                false if !keeps_the_program(text, attachments) => return None,
                false => {}
            }
        }
        let (text, attachments) = sent.filter(|(text, attachments)| !keeps_the_program(text, attachments))?;
        let from = TitledFrom::First { text: text.clone(), attachments: attachments.clone() };
        Some(Titling { request: Self::start_titling(&mut state), from })
    }

    fn start_titling(state: &mut State) -> u64 {
        let request = state.next_title;
        state.next_title += 1;
        state.titling = Some(request);
        if !state.thread.titling {
            Self::tell_locked(state, ThreadEvent::Titling { running: true });
        }
        request
    }

    fn stop_titling(state: &mut State) {
        state.titling = None;
        if state.thread.titling {
            Self::tell_locked(state, ThreadEvent::Titling { running: false });
        }
    }

    fn titled(&self, request: u64, came_to: &Retitled) -> bool {
        let mut state = self.peek();
        if state.titling != Some(request) || state.events.is_none() {
            return false;
        }
        if let Retitled::Renamed { title } = came_to {
            Self::publish_locked(&mut state, ThreadEvent::Titled { title: title.clone() });
        }
        Self::stop_titling(&mut state);
        true
    }

    /// Not the agent's already: neither handed to the agent, before a turn that answers it takes it up, nor withdrawn.
    fn users_waiting(state: &State, message: ItemId) -> Option<&WaitingMessage> {
        let given =
            state.turn.as_ref().is_some_and(|turn| turn.pending == Some(message)) || state.handed == Some(message);
        let withdrawn = state.withdrawn.is_some_and(|last| message.0 <= last.0);
        let waits = state.thread.users_waiting(message) && !given && !withdrawn;
        waits.then(|| state.thread.waiting.iter().find(|waiting| waiting.id == message)).flatten()
    }

    fn offer(&self, message: ItemId, turn: ItemId) {
        let state = self.peek();
        let Some(running) = &state.turn else { return };
        let taken_up = running.pending.is_none() && state.thread.running_turn == Some(turn);
        let Some(waiting) = Self::users_waiting(&state, message) else { return };
        if taken_up && running.interrupt.is_some() && !is_command(&waiting.text) {
            let _ = running.to_agent.send(FromUser::Steer(message));
        }
    }

    /// Once the file has the change whole, the message is the agent's, part of the turn, and never given again.
    pub(crate) fn steer(&self, message: ItemId) -> Option<WaitingMessage> {
        let mut state = self.lock();
        let running = state.turn.as_ref()?;
        if running.pending.is_some() || running.interrupt.is_none() {
            return None;
        }
        let waiting = Self::users_waiting(&state, message)?.clone();
        let steered = timed(ThreadEvent::Steered { message, at: None });
        state.journal.record_whole(&steered).ok()?;
        Self::tell_locked(&mut state, steered);
        Some(waiting)
    }

    /// Only once the file has the change whole, so that a daemon that comes back never gives the agent what the user
    /// changed.
    fn change_waiting(&self, message: ItemId, change: ThreadEvent) -> Result<(), String> {
        Self::change_waiting_locked(&mut self.peek(), message, change)
    }

    fn change_waiting_locked(state: &mut State, message: ItemId, change: ThreadEvent) -> Result<(), String> {
        if Self::users_waiting(state, message).is_none() {
            return Err("the message is not queued".to_owned());
        }
        match state.journal.record_whole(&change) {
            Ok(()) => {}
            Err(Unrecorded::Closed) => return Err("the daemon is stopping".to_owned()),
            Err(Unrecorded::Failed(why)) => return Err(why),
        }
        Self::tell_locked(state, change);
        Ok(())
    }

    fn move_waiting(&self, message: ItemId, before: Option<ItemId>) -> Result<(), String> {
        let mut state = self.peek();
        if before.is_some_and(|before| before == message || Self::users_waiting(&state, before).is_none()) {
            return Err("the message it was to go before is not queued".to_owned());
        }
        let waiting = &state.thread.waiting;
        let next = waiting.iter().skip_while(|waiting| waiting.id != message).nth(1).map(|waiting| waiting.id);
        if next == before && Self::users_waiting(&state, message).is_some() {
            return Ok(());
        }
        Self::change_waiting_locked(&mut state, message, ThreadEvent::WaitingMoved { item: message, before })
    }

    fn next_waiting(&self) -> Option<WaitingMessage> {
        self.peek().thread.next_waiting().cloned()
    }

    fn first_to_answer(&self) -> Option<WaitingMessage> {
        let state = self.peek();
        let setting_up = state.setup.as_ref().is_some_and(|setup| setup.waits);
        state.thread.next_waiting().filter(|_| !state.naming && !setting_up).cloned()
    }

    fn subscribe(&self) -> Option<(Snapshot, Changes)> {
        let shown = self.inherited();
        let mut state = self.lock();
        Some((self.shown(shown, &state)?, self.follow(&mut state)?))
    }

    /// The thread as a follower is first shown it, `inherited` ahead of its own; `None` once it is deleted.
    fn shown(&self, inherited: Shown, state: &State) -> Option<Snapshot> {
        state.events.as_ref()?;
        let Shown { items, turns, turn_ends } = inherited;
        let mut thread = state.thread.clone();
        thread.items.splice(0..0, items);
        thread.inherited_turns = turns;
        thread.turn_ends.splice(0..0, turn_ends);
        Some(thread)
    }

    fn delete(&self, store: &Store) -> io::Result<()> {
        let mut state = self.peek();
        if state.events.is_none() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "it has been deleted already"));
        }
        store.delete(state.thread.id, &state.journal)?;
        // Before its events end, as a change is told to the list before the thread's clients.
        let _ = state.list.send(ListChange::Unlisted(state.thread.id));
        state.events = None;
        state.turn = None;
        // Dropping its stop tells the command that the thread is gone.
        state.setup = None;
        Ok(())
    }

    fn publish_locked(state: &mut State, event: ThreadEvent) -> bool {
        let event = timed(event);
        // Recorded before any client hears of it, so a client never sees a change the file lacks, bar appended text the
        // journal is still holding back. Once the store has closed, a change goes nowhere.
        if !state.journal.record(&event) {
            return false;
        }
        Self::tell_locked(state, event);
        true
    }

    fn tell_locked(state: &mut State, event: ThreadEvent) {
        // A thread deleted has told its clients and the list its last.
        if state.events.is_none() {
            return;
        }
        state.thread.apply(&event);
        // Most changes, such as appended text, leave the summary as it was, and are told apart from those that do
        // without building one.
        let summary = &state.summary;
        if state.thread.state() != summary.state
            || state.thread.project != summary.project
            || state.thread.title() != summary.title
            || state.thread.head != summary.head
            || state.thread.unseen() != summary.unseen
            || state.thread.place != summary.place
            || state.thread.titling != summary.titling
            || state.thread.pull_request_badge() != summary.pull_request
            || state.thread.tasks_running() != summary.tasks_running
            || state.thread.commands_running() != summary.commands_running
            || state.activity.sent_or_made() != summary.active
            || !state
                .thread
                .remote_children()
                .eq(summary.remote_children.iter().map(|child| (&*child.machine, child.thread)))
        {
            state.summary = ThreadSummary { active: state.activity.sent_or_made(), ..state.thread.summary() };
            // Before the thread's clients, any of whom may change another thread the moment they hear of this.
            let _ = state.list.send(ListChange::Listed(state.summary.clone()));
        }
        if let Some(followers) = &state.events {
            followers.tell(event);
        }
    }
}

/// The clock is read here alone, as the change is recorded, so that the thread's file keeps the time and a thread read
/// back from it holds the same.
fn timed(mut event: ThreadEvent) -> ThreadEvent {
    if let Some(at) = event.at_mut() {
        *at = Some(crate::projects::now());
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::TurnFuture;
    use crate::store::tests::TestDirectory;
    use crate::store::{Origin, Store, Worktree};
    use lithium_protocol::{Limit, Setting, ThreadState, Used, Window};

    fn unlisted() -> Listing {
        broadcast::channel(1).0
    }

    /// Its first turn starts a tool call and never ends, heeding no interrupt; its later turns answer at once.
    struct Stuck {
        turns: u32,
    }

    impl Agent for Stuck {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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
    struct Keeps;

    impl Agent for Keeps {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                turn.keep("kept");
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
        let source = Thread::start(stored, store.clone(), Box::new(Keeps), unlisted(), Account::new(false));
        exchange(&source, "Before the fork").await;
        let reply = source.subscribe().unwrap().0.items[1].id;
        let point = source.fork_point(ForkAt::Reply(reply)).unwrap();
        let stored = store
            .create_fork("test", "/", &Origin::default(), SendId::new().unwrap(), &point.from, point.first_item())
            .unwrap();
        let fork = Thread::start(stored, store.clone(), Box::new(Keeps), unlisted(), Account::new(false));
        let given = Arc::new(Mutex::new(None));
        let remake: Remake = Box::new({
            let given = given.clone();
            move |conversation| {
                *given.lock().unwrap() = Some(conversation);
                Box::new(Keeps)
            }
        });
        fork.fork(&point, remake);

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
        thread.terminal_running(one, true);
        thread.terminal_running(two, true);
        thread.terminal_running(one, true);
        thread.terminal_running(one, false);
        let after_one = thread.subscribe().unwrap().0.terminals;
        thread.terminal_running(one, false);

        assert_eq!(after_one, [one, two], "the thread said a terminal ended while another of its number ran");
        let told: Vec<ThreadEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        let running = |number, running| ThreadEvent::Terminal { number, running };
        assert_eq!(told, [running(one, true), running(two, true), running(one, false)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_turn_whose_agent_stops_late_but_in_time_ends_as_the_agent_ends_it() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Thread::start(stored, store.clone(), Box::new(Slow), unlisted(), Account::new(false));
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send(Sent::typed("First".to_owned())).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::ItemStarted { kind: ItemKind::AssistantText, .. }) {}

        let asked = Instant::now();
        thread.interrupt(ItemId(0));
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
        let ended = asked.elapsed();

        assert_eq!(ended, STOP_WITHIN - Duration::from_secs(1), "the turn did not end when the agent stopped");
        let conversation = thread.subscribe().unwrap().0.items;
        let conversation: Vec<_> = conversation.iter().map(|item| (item.kind, item.text.as_str())).collect();
        assert_eq!(
            conversation,
            [
                (ItemKind::UserMessage, "First"),
                (ItemKind::AssistantText, "Answered"),
                (ItemKind::Interruption, "You interrupted this turn."),
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_turn_whose_agent_does_not_stop_when_interrupted_is_ended_by_the_daemon_in_time() {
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
        thread.send(Sent::typed("First".to_owned())).unwrap();
        thread.send(Sent::typed("Second".to_owned())).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::ItemStarted { kind: ItemKind::ToolCall, .. }) {}

        let asked = Instant::now();
        thread.interrupt(ItemId(0));
        let turns_end = async {
            while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
            let ended = asked.elapsed();
            while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
            ended
        };
        let ended = tokio::time::timeout(STOP_WITHIN * 2, turns_end).await.expect("the stuck turn never ended");

        assert_eq!(ended, STOP_WITHIN, "the turn was not ended when its agent's time to stop ran out");
        let conversation = thread.subscribe().unwrap().0.items;
        let conversation: Vec<_> =
            conversation.iter().map(|item| (item.kind, item.text.as_str(), item.state)).collect();
        let why = "You interrupted this turn. The agent had not stopped 5 seconds after being asked, so the daemon \
                   ended the turn without it, and is stopping the agent.";
        assert_eq!(
            conversation,
            [
                (ItemKind::UserMessage, "First", ItemState::Complete),
                (ItemKind::ToolCall, "Bash sleep 60", ItemState::Failed),
                (ItemKind::Interruption, why, ItemState::Complete),
                (ItemKind::UserMessage, "Second", ItemState::Complete),
                (ItemKind::AssistantText, "Answered", ItemState::Complete),
            ]
        );
    }

    #[tokio::test]
    async fn a_change_made_after_the_store_closes_is_neither_applied_nor_sent() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let send_id = SendId::new().unwrap();
        let record = Record::open(store.create("test", "/", &Origin::default(), send_id).unwrap(), unlisted());
        let (_, mut events) = record.subscribe().unwrap();

        store.close();
        record.publish(ThreadEvent::TurnCompleted { at: None });
        record.start(|item| ThreadEvent::ItemStarted {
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
        fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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
        thread.send(Sent::typed("First".to_owned())).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnStarted { .. }) {}
        thread.send(Sent::typed("Second".to_owned())).unwrap();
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
        fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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
                                .wait("First".to_owned(), first, None, Vec::new(), false)
                                .map(|added| added.is_some()),
                            events.try_recv().is_ok(),
                        )
                    }
                    None => {
                        let waiting = ThreadEvent::MessageWaiting {
                            item: ItemId(0),
                            text: "First".to_owned(),
                            send_id: Some(first),
                            selection: None,
                            attachments: Vec::new(),
                            held: false,
                            unattended: false,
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
            let again = record.wait("First".to_owned(), first, None, Vec::new(), false).map(|added| added.is_some());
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
            thread.send(Sent::typed("First".to_owned())).unwrap();
            while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnStarted { .. }) {}

            bell.notify_one();
            thread.send(Sent::typed("Second".to_owned())).unwrap();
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
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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
        thread.send(Sent::typed("First".to_owned())).unwrap();
        let answered = async {
            while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
            asked_at_least(2).await
        };
        let after = tokio::time::timeout(Duration::from_secs(5), answered).await;

        assert_eq!((before, after), (1, Ok(2)), "the agent was asked to wake again before it took a turn");
        let items = thread.subscribe().unwrap().0.items;
        assert_eq!(items.iter().map(|item| item.text.as_str()).collect::<Vec<_>>(), ["First", "Answered"]);
    }

    /// Always ready to read more between turns, as an agent whose program writes without pause, and never wakes.
    struct Flooding;

    impl Agent for Flooding {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }

        fn wake(&mut self) -> crate::agent::WakeFuture<'_> {
            // Each read of a pipe that always has more takes from the task's budget, and waits only once it is spent.
            Box::pin(async {
                loop {
                    tokio::task::consume_budget().await;
                }
            })
        }
    }

    #[tokio::test]
    async fn a_message_is_answered_however_much_the_agent_reads_between_turns() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(Flooding),
            unlisted(),
            Account::new(false),
        );
        let (_, mut events) = thread.subscribe().unwrap();
        // Long enough for the thread to be waiting for a message as the agent reads.
        tokio::time::sleep(Duration::from_millis(20)).await;

        thread.send(Sent::typed("First".to_owned())).unwrap();
        let answered = async { while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {} };

        assert!(tokio::time::timeout(Duration::from_secs(5), answered).await.is_ok(), "the message was never answered");
    }

    /// Takes a message into the turn as soon as it is offered one; its turns run until the user interrupts them.
    struct Steered {
        given: Arc<Mutex<Vec<String>>>,
    }

    impl Agent for Steered {
        fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                if let Start::Message(text) = start {
                    self.given.lock().unwrap().push(text.to_owned());
                }
                turn.handing_over()?;
                let reply = turn.start_item(ItemKind::AssistantText, "Working");
                loop {
                    match turn.from_user().await {
                        FromUser::Interrupt => break,
                        FromUser::Steer(message) => {
                            if let Some(message) = turn.steer(message) {
                                self.given.lock().unwrap().push(format!("steered {}", message.text));
                            }
                        }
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
        thread.send(Sent::typed("First".to_owned())).unwrap();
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

        thread.send(Sent { steer: Some(turn), ..Sent::typed("Second".to_owned()) }).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::Steered { .. }) {}
        thread.send(Sent { steer: Some(turn), ..Sent::typed("/compact".to_owned()) }).unwrap();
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

        thread.send(Sent::typed("Second".to_owned())).unwrap();
        thread.send(Sent::typed("Third".to_owned())).unwrap();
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
        let texts: Vec<_> = thread.subscribe().unwrap().0.items.into_iter().map(|item| item.text).collect();
        assert!(
            texts.contains(&"First".to_owned()) && !texts.iter().any(|text| text.starts_with("Third")),
            "{texts:?}"
        );
        assert!(thread.subscribe().unwrap().0.waiting.is_empty());
        assert!(ended && closed && thread.stop().await);
    }

    struct Listening {
        heard: Arc<Mutex<Vec<FromUser>>>,
        fails_when_interrupted: bool,
    }

    impl Agent for Listening {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let _request = turn.ask("Bash ls", None, None, Takes::default()).await;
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

        // The two meet in a window of a few instructions, which enough rounds are all but certain to hit.
        for _ in 0..3000 {
            thread.send(Sent::typed("List".to_owned())).unwrap();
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
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let answering = std::thread::spawn({
                let (thread, barrier) = (thread.clone(), barrier.clone());
                move || {
                    barrier.wait();
                    thread.answer(request, Answer::Allow);
                }
            });
            barrier.wait();
            thread.interrupt(turn);
            answering.join().unwrap();
            while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}

            let items = thread.subscribe().unwrap().0.items;
            let answered = items.iter().any(|item| item.id == request && item.state == ItemState::Complete);
            let heard = heard.lock().unwrap().clone();
            let expected: &[FromUser] = if answered {
                &[FromUser::Answer { request, answer: Answer::Allow }, FromUser::Interrupt]
            } else {
                &[FromUser::Interrupt]
            };
            assert_eq!(heard, expected, "the agent heard otherwise than the record has it");
            let ended = items.iter().rev().find(|item| item.kind != ItemKind::PermissionRequest).map(|item| item.kind);
            assert_eq!(ended, Some(ItemKind::Interruption), "the turn did not end as interrupted");
        }
    }

    struct Questioning {
        heard: Arc<Mutex<Vec<FromUser>>>,
    }

    impl Agent for Questioning {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let _request = turn.ask("Bash ls", None, None, Takes::default()).await;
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

        thread.send(Sent::typed("First".to_owned())).unwrap();
        asked(&mut events).await;
        let (request, questions) = (ItemId(1), ItemId(2));
        thread.answer(questions, Answer::Allow);
        thread.reply(request, 0, Reply::Chose(vec![0]));
        let unfit = [(0, Reply::Chose(vec![2])), (0, Reply::Chose(vec![0, 1])), (0, Reply::Wrote(" ".into()))];
        for (question, reply) in unfit.into_iter().chain([(1, Reply::Chose(vec![0]))]) {
            thread.reply(questions, question, reply);
        }
        let open = thread.subscribe().unwrap().0.items.iter().filter(|item| item.state == ItemState::Open).count();
        thread.reply(questions, 0, Reply::Chose(vec![1]));
        // A second reply that would fit, to a question replied to already.
        thread.reply(questions, 0, Reply::Chose(vec![0]));
        thread.interrupt(ItemId(0));
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
        thread.send(Sent::typed("Second".to_owned())).unwrap();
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
            thread.send(Sent::typed("First".to_owned())).unwrap();
            thread.send(Sent::typed("Second".to_owned())).unwrap();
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
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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
        thread.send(Sent::typed("First".to_owned())).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::ItemStarted { kind: ItemKind::ToolCall, .. }) {}

        thread.delete(store.clone()).await.unwrap();
        thread.stop().await;
        let mut is_dropped = is_dropped;
        let agent_dropped = is_dropped.try_recv().is_ok();
        thread.send(Sent::typed("After".to_owned())).unwrap();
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
        thread.send(Sent::typed("First".to_owned())).unwrap();
        reply(&mut second).await;
        drop(second);
        let (_, mut third) = thread.subscribe().unwrap();
        thread.send(Sent::typed("Second".to_owned())).unwrap();
        reply(&mut third).await;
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
        assert!(thread.record.peek().resting, "an idle thread no one follows kept its conversation");
        let (opened, following) = thread.subscribe().unwrap();
        exchange(&thread, "Second").await;
        assert!(!thread.record.peek().resting, "a followed thread's conversation was set aside");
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
        let (list, mut listed) = broadcast::channel(16);
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(Flooding),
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
        fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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
        thread.send(Sent::typed("First".to_owned())).unwrap();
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
        thread.subscribe().unwrap().0.items.into_iter().map(|item| (item.kind, item.text)).collect()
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
        assert_eq!(
            shown(&thread),
            [
                (ItemKind::UserMessage, "First".to_owned()),
                (ItemKind::AssistantText, "Answered".to_owned()),
                (ItemKind::Interruption, "You interrupted this turn.".to_owned()),
            ]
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
        for origin in [Origin::default(), Origin { worktree: Some(made), started_at, project: None }] {
            let worktree = origin.worktree.as_ref();
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let (thread, gate, _, _) = overtaken(&store, "/", &origin).await;
            let id = thread.id();
            thread.send(Sent::typed("Second".to_owned())).unwrap();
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
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            let (settings, limits) = self.said.pop_front().unwrap_or_default();
            Box::pin(async move {
                turn.settings(settings);
                turn.limits(limits);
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
        thread.send(Sent::typed(text.to_owned())).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
    }

    fn settings(model: &str, mode: &str) -> Settings {
        Settings { model: Setting::new(model), mode: Setting::new(mode), runtime_mode: None, plan: false }
    }

    fn window(minutes: u32) -> Window {
        Window { minutes: std::num::NonZeroU32::new(minutes).unwrap(), models: None }
    }

    fn limit(minutes: u32, used: Option<u8>) -> Limit {
        let used = used.map(|used| Used::try_from(used).unwrap());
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

        assert_eq!(account.followers(), 1, "the account still holds a thread that went");
        let started = std::time::Instant::now();
        while record.upgrade().is_some() {
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "something still holds the thread");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        drop(kept);
        assert_eq!(account.followers(), 0);
    }

    struct Woken {
        list: Mutex<broadcast::Receiver<ListChange>>,
        told: Mutex<Option<Result<ListChange, broadcast::error::TryRecvError>>>,
    }

    impl std::task::Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }

        fn wake_by_ref(self: &Arc<Self>) {
            let mut told = self.told.lock().unwrap();
            if told.is_none() {
                *told = Some(self.list.lock().unwrap().try_recv());
            }
        }
    }

    /// A broadcast wakes those waiting on it inside its send, so this sees the list at the moment a follower of the
    /// thread is woken.
    fn listed_as_the_thread_is_heard(
        record: &Record,
        listed: broadcast::Receiver<ListChange>,
        change: impl FnOnce(),
    ) -> Result<ListChange, broadcast::error::TryRecvError> {
        let (_, mut events) = record.subscribe().unwrap();
        let woken = Arc::new(Woken { list: Mutex::new(listed), told: Mutex::new(None) });
        let waker = std::task::Waker::from(woken.clone());
        let mut hearing = pin!(events.recv());
        assert!(hearing.as_mut().poll(&mut std::task::Context::from_waker(&waker)).is_pending());

        change();

        woken.told.lock().unwrap().take().expect("the thread's follower was not woken")
    }

    #[test]
    fn the_list_is_told_of_a_change_before_the_threads_followers_hear_of_it() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (list, mut listed) = broadcast::channel(16);
        let record = Record::open(store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(), list);
        while listed.try_recv().is_ok() {}

        let told = listed_as_the_thread_is_heard(&record, listed, || {
            assert!(
                record.wait("Hello".to_owned(), SendId::new().unwrap(), None, Vec::new(), false).unwrap().is_some()
            );
        });

        let Ok(ListChange::Listed(summary)) = told else { panic!("the list had not been told: {told:?}") };
        assert_eq!((summary.title.as_str(), summary.state), ("Hello", ThreadState::Working));
    }

    #[test]
    fn the_list_is_told_of_a_deletion_before_the_threads_followers_hear_of_it() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (list, mut listed) = broadcast::channel(16);
        let record = Record::open(store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(), list);
        while listed.try_recv().is_ok() {}

        let told = listed_as_the_thread_is_heard(&record, listed, || record.delete(&store).unwrap());

        assert_eq!(told, Ok(ListChange::Unlisted(record.id())));
    }

    #[test]
    fn a_title_the_user_gives_while_one_is_written_stands() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let record =
            Record::open(store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(), unlisted());
        let sent = SendId::new().unwrap();
        record.wait("Fix the flaky test".to_owned(), sent, None, Vec::new(), false).unwrap();

        let titling = record.begin_title(sent).expect("the thread's first message was not titled");
        record.organize(Organize::Rename("Flaky test".to_owned()), 0).unwrap();
        let given = record.titled(titling.request, &Retitled::Renamed { title: "Flaky Test Fix".to_owned() });

        let thread = record.subscribe().unwrap().0;
        assert!(!given, "the title written was given");
        assert_eq!((thread.title().as_ref(), thread.titling), ("Flaky test", false));
    }
}
