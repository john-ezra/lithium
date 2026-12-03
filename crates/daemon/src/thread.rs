use crate::account::{Account, Following};
use crate::agent::{
    self, Agent, CANNOT_REWIND, EndedFuture, Ending, FromUser, NotRewound, Opening, Start, Turn, TurnFailed,
};
use crate::checkpoint::Checkpoints;
use crate::delegation;
use crate::naming::{Said, TitledFrom, Titling};
use crate::settle;
use crate::store::{Journal, Settling, Store, StoredThread, Unrecorded};
use crate::subagents::Natives;
use crate::watch::{self, WatchRead};
use lithium_protocol::{
    Answer, Attachment, BackgroundCommand, CommandList, Context, DelegatedFrom, Head, Input, IssueLink, Item, ItemId,
    ItemKind, ItemState, Limits, Organize, Project, ProjectId, PullRequestLink, PullRequestSnapshot, PullRequestWatch,
    Question, Remembered, Reply, Retitled, RuntimeMode, Selection, SendId, Settings, Takes, Task, TaskStatus,
    Thread as Snapshot, ThreadEvent, ThreadId, ThreadState, ThreadSummary, WaitingMessage, Writer,
};
use std::io;
use std::path::Path;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::Instant;

/// The most events a client may fall behind by before it is sent a fresh snapshot instead.
const EVENT_BACKLOG: usize = 1024;

/// Where each thread sends its summaries, and its deletion, to every client that follows the daemon's list, each
/// before the thread's own clients hear of it.
pub(crate) type Listing = broadcast::Sender<ListChange>;

/// A change to the daemon's list of threads and their projects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ListChange {
    /// A thread that started, or whose summary changed.
    Listed(ThreadSummary),
    /// A thread deleted, which nothing more comes of.
    Unlisted(ThreadId),
    /// A project added or renamed.
    Project(Project),
    /// A project removed, once each of its threads was deleted.
    ProjectGone(ProjectId),
    /// What is now remembered of the user's choices on the agent of this name, the agent last sent on.
    Remembered(String, Remembered),
    /// The commands and skills the agent of this name now offers in this folder, as its provider has just said.
    Commands(String, String, CommandList),
    /// What new threads start on where their project says nothing.
    NewThreads(RuntimeMode, Option<String>),
    /// An account added, changed, or removed, or whose limits its provider told of.
    Accounts,
    /// Who now writes the text Lithium has written for the user.
    Writer(Writer),
}

/// How long an interrupted agent has to stop before the daemon ends its turn without it.
pub(crate) const STOP_WITHIN: Duration = Duration::from_secs(5);

/// How a turn ends that a daemon that stopped left running.
const STOPPED_DURING: &str = "The daemon stopped during this turn, so it ended here.";

/// How the turn of a message ends that a daemon handed to the agent and stopped before the agent took it up.
const HANDED_BEFORE_STOPPING: &str = "The daemon stopped after handing this message to the agent, so it does not know whether the agent took it, and \
     has not sent it again.";

/// Why a turn the user interrupted ended, in words for the user.
const INTERRUPTED: &str = "You interrupted this turn.";

/// Why the conversation is not rewound while a turn runs, as T3 Code says it.
const INTERRUPT_FIRST: &str = "Interrupt the current turn before reverting checkpoints.";

/// A rewind the user asked for, which the task that answers the thread's messages carries out between turns, and what
/// it came to, which goes back to the asking.
struct Rewinding {
    message: ItemId,
    files: bool,
    said: oneshot::Sender<Result<(), String>>,
}

/// A thread the daemon serves, answered by one agent that runs one turn at a time, and may start one by itself.
pub struct Thread {
    id: ThreadId,
    /// What the start that made the thread was named by, if its file says.
    started_by: Option<SendId>,
    record: Arc<Record>,
    /// Tells the task that answers the thread's messages that a message waits.
    waiting: mpsc::UnboundedSender<()>,
    /// Hands that task each rewind the user asks for.
    rewinds: mpsc::UnboundedSender<Rewinding>,
    /// The task that answers the thread's messages, which holds the agent and any turn it is in, and what returns
    /// once nothing the agent started still runs, until the thread is deleted and they are ended.
    ending: Mutex<Option<(tokio::task::JoinHandle<()>, EndedFuture)>>,
    /// The thread's place among those that show its account's limits, which it gives up as it is deleted.
    limits: Mutex<Option<Following>>,
}

/// A message the user sends to a thread, as its client sent it.
pub struct Sent {
    pub text: String,
    /// The name its client sent it by.
    pub send_id: SendId,
    /// What its turn runs on, if the thread's agent takes such a choice.
    pub selection: Option<Selection>,
    /// The item that opened the running turn it is sent into, if it is sent into one.
    pub steer: Option<ItemId>,
    /// The files the user attached to it, which the store keeps already, and which the agent is handed with it.
    pub attachments: Vec<Attachment>,
    /// No person wrote it, as [`WaitingMessage::unattended`] says.
    pub unattended: bool,
}

#[cfg(test)]
impl Sent {
    /// The message `text`, named anew, on no choice, into no turn, and with nothing attached.
    pub(crate) fn typed(text: impl Into<String>) -> Self {
        let send_id = SendId::new().unwrap();
        Self { text: text.into(), send_id, selection: None, steer: None, attachments: Vec::new(), unattended: false }
    }
}

impl Thread {
    /// Starts answering the stored thread's messages with `agent`, first failing any turn the daemon was stopped in
    /// the middle of, and the turn of a message it had handed to the agent, which is never given again, and then
    /// answering the messages that wait. The thread's summary goes to `list` now and again whenever it changes, and it
    /// shows the limits of `account`, the account its agent runs under, which its agent's turns tell of. Must be called
    /// inside a Tokio runtime; the agent runs until the thread is dropped.
    #[cfg(test)]
    pub(crate) fn start(
        stored: StoredThread,
        store: Store,
        agent: Box<dyn Agent>,
        list: Listing,
        account: Account,
    ) -> Self {
        Self::start_with(stored, store, agent, list, account, None, Natives::none())
    }

    /// Starts the thread as [`Self::start`] does, keeping `checkpoints` of its folder at each turn, if given, and
    /// telling `natives` what its agent says of the subagents its provider runs.
    pub(crate) fn start_with(
        stored: StoredThread,
        store: Store,
        agent: Box<dyn Agent>,
        list: Listing,
        account: Account,
        checkpoints: Option<Checkpoints>,
        natives: Natives,
    ) -> Self {
        let (id, handed, started_by) = (stored.thread.id, stored.handed, stored.thread.started_by);
        let native_child = stored.thread.delegated_from.as_ref().is_some_and(|from| from.native);
        let record = Arc::new(Record { natives, ..Record::open(stored, list) });
        let limits = account.follow(&record);
        if let Some(turn) = Turn::left_running(record.clone(), store.clone(), account.clone()) {
            // A subagent's child says its subagent was cut short, as its task is, once its parent is served.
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
        // Tasks that ended as the daemon stopped, before the agent was told of them; the answering below finds it.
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

    /// What the start that made the thread was named by, unless the thread was kept before starts were named.
    pub fn started_by(&self) -> Option<SendId> {
        self.started_by
    }

    /// The thread as it stands, and every event that changes it from then on, which end once the thread is
    /// deleted; or `None` once it has been.
    pub fn subscribe(&self) -> Option<(Snapshot, broadcast::Receiver<ThreadEvent>)> {
        self.record.subscribe()
    }

    /// What `read` makes of the thread as it stands, which it reads under the thread's lock, so that it should be
    /// quick; or `None` once the thread is deleted.
    pub(crate) fn read<R>(&self, read: impl FnOnce(&Snapshot) -> R) -> Option<R> {
        let state = self.record.lock();
        state.events.as_ref()?;
        Some(read(&state.thread))
    }

    /// Every event that changes the thread from now on, or none once the thread is deleted.
    pub fn events(&self) -> Option<broadcast::Receiver<ThreadEvent>> {
        Some(self.record.lock().events.as_ref()?.subscribe())
    }

    /// The project the thread belongs to.
    pub fn project(&self) -> ProjectId {
        self.record.lock().thread.project
    }

    /// The absolute path of the folder the thread's agent works in.
    pub fn folder(&self) -> String {
        self.record.lock().thread.folder.clone()
    }

    /// The name of the agent the thread runs on, and what that agent runs on, as its provider last said.
    pub(crate) fn runs_on(&self) -> (String, Settings) {
        let state = self.record.lock();
        (state.thread.agent.clone(), state.thread.settings.clone())
    }

    /// What the user chose for the agent to run on, if the agent takes such a choice.
    pub(crate) fn selection(&self) -> Option<Selection> {
        self.record.selection()
    }

    /// Has the thread run on `selection` from now, if its agent takes such a choice, as an agent's launch of a thread
    /// with no message has it: what the thread holds is what a message sent with no choice runs on.
    pub(crate) fn select(&self, selection: Selection) {
        self.record.select(selection);
    }

    /// The task numbered `id` the thread's agent delegated, as it stands, if there is one.
    pub(crate) fn task(&self, id: u32) -> Option<Task> {
        self.record.lock().thread.task(id).cloned()
    }

    /// Each task of the subagent the agent's provider names `native`, one for each time it ran, in order.
    pub(crate) fn runs_of(&self, native: &str) -> Vec<Task> {
        self.record.runs_of(native)
    }

    /// The tasks the thread's agent delegated that have yet to end.
    pub(crate) fn unended_tasks(&self) -> Vec<Task> {
        self.record.lock().thread.tasks.iter().filter(|task| task.ended.is_none()).cloned().collect()
    }

    /// The task this thread was started for, if it is a child thread.
    pub(crate) fn delegated_from(&self) -> Option<DelegatedFrom> {
        self.record.lock().thread.delegated_from.clone()
    }

    /// The number of the task delegated to the thread `child` that has yet to end, if one has.
    pub(crate) fn open_task_of(&self, child: ThreadId) -> Option<u32> {
        let state = self.record.lock();
        let open = |task: &&Task| task.machine.is_none() && task.child == child && task.ended.is_none();
        state.thread.tasks.iter().find(open).map(|task| task.id)
    }

    /// Records that the thread's agent delegated a task, made by `task` of its number and of the thread's latest item,
    /// as [`Record::start_task`] says.
    pub(crate) fn start_task(
        &self,
        request: Option<&str>,
        task: impl FnOnce(u32, Option<ItemId>) -> Task,
    ) -> Result<Begun, String> {
        self.record.start_task(request, task)
    }

    /// Records that the task `task` ended as `status` says, with `result`, if it had not already, and, if no turn
    /// runs, has the agent told of it in a message of the daemon's, which is then answered.
    pub(crate) fn end_task(&self, task: u32, status: TaskStatus, result: Attachment) {
        if self.record.end_tasks(vec![(task, status, result)], false) {
            self.woken(self.record.wake());
        }
    }

    /// Records that the task `task` of a subagent the agent's provider runs ended, its provider leaving its end unread,
    /// so that the agent is told of it as of a delegated task's, as [`Self::end_task`] says.
    pub(crate) fn end_unread(&self, task: u32, status: TaskStatus, result: Attachment) {
        if self.record.end_tasks(vec![(task, status, result)], true) {
            self.woken(self.record.wake());
        }
    }

    /// Records that each task `ended` names was cut short as the daemon came back, as [`Self::end_task`] says of one,
    /// or with `unread`, as [`Self::end_unread`] does, telling the agent of them together, unless the user settled the
    /// thread, as [`Record::wake_unless_settled`] says.
    pub(crate) fn cut_tasks(&self, ended: Vec<(u32, TaskStatus, Attachment)>, unread: bool) {
        if self.record.end_tasks(ended, unread) {
            self.woken(self.record.wake_unless_settled());
        }
    }

    /// Has the answering find the wake just queued, if `woken`.
    fn woken(&self, woken: bool) {
        if woken {
            // Fails only once the runtime is shutting down, which ends the thread's task.
            let _ = self.waiting.send(());
        }
    }

    /// Records that the agent read what the task `task` came to, if it has ended and was not delivered before.
    pub(crate) fn deliver(&self, task: u32) {
        self.record.deliver(task);
    }

    /// Records that the subagent the task `task` runs as runs on `selection`, as its provider reports, if the task has
    /// yet to end.
    pub(crate) fn select_task(&self, task: u32, selection: Selection) {
        self.record.select_task(task, selection);
    }

    /// Tells the thread's clients what the subagent the task `task` runs as says it is doing now, as
    /// [`Task::progress`] says, if the task has yet to end.
    pub(crate) fn progress(&self, task: u32, progress: String) {
        self.record.progress(task, progress);
    }

    /// Records that the agent is not to be told what the task `task` comes to, unless it was told already, so that
    /// its end wakes nothing, as once the thread is stopped or the agent cancels the task.
    pub(crate) fn dispose(&self, task: u32) {
        self.record.dispose(task);
    }

    /// Whether the task `task` was disposed of before it ended, as [`Self::dispose`] says.
    pub(crate) fn disposed(&self, task: u32) -> bool {
        self.record.lock().thread.task(task).is_some_and(|task| task.ended.is_none() && task.delivered.is_some())
    }

    /// The number of the turn that the item `turn` opened, from 1, if the thread had that turn and it has ended.
    pub(crate) fn ended_turn(&self, turn: ItemId) -> Option<usize> {
        let state = self.record.lock();
        let thread = &state.thread;
        let ended = thread.running_turn != Some(turn);
        thread.turns.iter().position(|opened| *opened == turn).filter(|_| ended).map(|at| at + 1)
    }

    /// Whether the thread has ended all it was given: no turn runs, and no message waits.
    pub(crate) fn settled(&self) -> bool {
        let state = self.record.lock();
        state.turn.is_none() && state.thread.waiting.is_empty()
    }

    /// Whether the thread has work it has yet to end, as T3 Code counts it: a turn runs, or a message waits for one.
    pub(crate) fn working(&self) -> bool {
        Record::working_locked(&self.record.lock())
    }

    /// Moves the thread to the project `project`, once the thread's file holds the move, which the list and the
    /// thread's clients are then told; one of that project already is left as it is. The error says, for the user,
    /// why it was not moved, as a thread that [works](Self::working) is not, which T3 Code moves none of.
    pub(crate) fn move_to(&self, project: ProjectId) -> Result<(), String> {
        self.record.move_to(project)
    }

    /// The pull requests linked to the thread, in the order they were linked.
    pub(crate) fn pull_requests(&self) -> Vec<PullRequestLink> {
        self.record.lock().thread.pull_requests.clone()
    }

    /// Links the pull request `link` names to the thread, unless it is linked already, and says whether it was; or,
    /// for the agent, why the thread's file could not take it.
    pub(crate) fn link_pull_request(&self, link: PullRequestLink) -> Result<bool, &'static str> {
        let mut state = self.record.lock();
        if state.thread.pull_requests.iter().any(|held| held.names(&link.host, &link.repository, link.number)) {
            return Ok(true);
        }
        let link = PullRequestLink { linked: Some(crate::projects::now()), ..link };
        match Record::publish_locked(&mut state, ThreadEvent::PullRequestLinked { link }) {
            true => Ok(false),
            false => Err("Lithium is stopping, so the link was not kept."),
        }
    }

    /// Takes the link to the pull request `number` of `repository` on `host` away from the thread, if it is linked,
    /// and says whether it was; or, for the agent, why the thread's file could not take it.
    pub(crate) fn unlink_pull_request(&self, host: &str, repository: &str, number: u64) -> Result<bool, &'static str> {
        let mut state = self.record.lock();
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

    /// Records that the pull request `number` of `repository` on `host` was read as `snapshot`, if the thread links it
    /// and its link does not read so already. A thread's file that cannot take it loses only the read.
    pub(crate) fn pull_request_read(&self, host: &str, repository: &str, number: u64, snapshot: &PullRequestSnapshot) {
        let mut state = self.record.lock();
        let link = state.thread.pull_requests.iter().find(|link| link.names(host, repository, number));
        if link.is_none_or(|link| link.snapshot.as_ref() == Some(snapshot)) {
            return;
        }
        let (host, repository, snapshot) = (host.to_owned(), repository.to_owned(), snapshot.clone());
        Record::publish_locked(&mut state, ThreadEvent::PullRequestSynced { host, repository, number, snapshot });
    }

    /// Keeps `found` as the pull request of the thread's branch that nothing linked, or that it has none, unless the
    /// thread holds it so already. A thread's file that cannot take it loses only the finding.
    pub(crate) fn find_pull_request(&self, found: Option<PullRequestLink>) {
        let mut state = self.record.lock();
        if state.thread.branch_pull_request != found {
            Record::publish_locked(&mut state, ThreadEvent::PullRequestFound { found: found.map(Box::new) });
        }
    }

    /// What the thread's file keeps for settling it by itself.
    pub(crate) fn settling(&self) -> Settling {
        self.record.lock().settling
    }

    /// Settles the thread at `now`, as the user's own settling does, if its pull requests have ended so as to settle
    /// it by itself, as [`settle::ended`] says, with `claimed` saying whether another thread links the pull request
    /// found on its branch; and says whether it did. T3 Code also leaves a thread whose terminal runs a program, and
    /// one the user's own settling would be refused of: one that works, asks, or holds a message that waits.
    pub(crate) fn settle_when_ended(&self, now: u64, claimed: impl Fn(&PullRequestLink) -> bool) -> bool {
        let mut state = self.record.lock();
        let settled = state.thread.place.settled.is_some();
        if settled || state.terminals > 0 || !settle::ended(&state.thread, state.settling, claimed) {
            return false;
        }
        Record::organize_locked(&mut state, Organize::Settle, now).is_ok()
    }

    /// The thread's latest item, if it has any.
    pub(crate) fn latest_item(&self) -> Option<ItemId> {
        self.record.lock().thread.items.last().map(|item| item.id)
    }

    /// The command lines the agent ran in a shell by the tool calls that completed after the item `since`, or in the
    /// whole conversation without one, each with its call's item: each whole where it is kept in the conversation, and
    /// else its opening, or the call's line for a call kept before calls' inputs were.
    pub(crate) fn commands_since(&self, since: Option<ItemId>) -> Vec<(ItemId, String)> {
        let state = self.record.lock();
        let items = &state.thread.items;
        let from = since.and_then(|since| items.iter().position(|item| item.id == since)).map_or(0, |at| at + 1);
        let completed = |item: &&Item| item.kind == ItemKind::ToolCall && item.state == ItemState::Complete;
        items[from..].iter().filter(completed).filter_map(|item| Some((item.id, command_of(item)?))).collect()
    }

    /// The command line the agent ran in a shell by the tool call `item`, as [`Self::commands_since`] gives one, if
    /// `item` is such a call.
    pub(crate) fn command(&self, item: ItemId) -> Option<String> {
        let state = self.record.lock();
        let call = state.thread.items.iter().rev().find(|held| held.id == item)?;
        (call.kind == ItemKind::ToolCall).then(|| command_of(call))?
    }

    /// Begins `watch`, of the pull request `link` names, read as `snapshot` if it was read, linking it first unless it
    /// is linked; or says, for the agent, why the thread's file could not take it.
    pub(crate) fn begin_watch(
        &self,
        link: PullRequestLink,
        watch: PullRequestWatch,
        snapshot: Option<PullRequestSnapshot>,
    ) -> Result<(), &'static str> {
        let mut state = self.record.lock();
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

    /// Makes `change` to the watch of the linked pull request `number` of `repository` on `host`, if one is on, and
    /// says whether one was; or, for the agent, why the thread's file could not take the change.
    pub(crate) fn change_watch(
        &self,
        host: &str,
        repository: &str,
        number: u64,
        change: impl FnOnce(&mut PullRequestWatch),
    ) -> Result<bool, &'static str> {
        let mut state = self.record.lock();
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

    /// Ends every watch of the thread's that is on, as the user's stop does.
    pub(crate) fn end_watches(&self) {
        Record::end_watches_locked(&mut self.record.lock());
    }

    /// Records what reading the pull requests of `reads` found, each only while the watch it read is still on, and
    /// wakes the agent, in a message of the daemon's queued after the turns before it, with what they found that it
    /// is to be told of, as [`watch::wake`] puts it.
    pub(crate) fn read_watches(&self, reads: Vec<WatchRead>) {
        let mut state = self.record.lock();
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

    /// Whether a turn runs: one the agent began by itself, or one that answers a message, from when the message is
    /// to be handed to the agent, before the agent has taken it up, until the turn ends.
    pub(crate) fn turn_running(&self) -> bool {
        self.record.lock().turn.is_some()
    }

    /// The issues linked to the thread, in the order they were linked.
    pub(crate) fn issues(&self) -> Vec<IssueLink> {
        self.record.lock().thread.issues.clone()
    }

    /// Links `link` to the thread, recorded in its file before anyone is told, unless the thread holds a link to the
    /// same issue already, and says whether it held one: `None` where the file can no longer be written.
    pub(crate) fn link_issue(&self, link: IssueLink) -> Option<bool> {
        let mut state = self.record.lock();
        if state.thread.issues.iter().any(|held| held.names(&link.team, &link.key)) {
            return Some(true);
        }
        Record::publish_locked(&mut state, ThreadEvent::IssueLinked { link }).then_some(false)
    }

    /// Takes away the link to the issue `key` of `team`, recorded as a link is, and gives the link it took away, if
    /// the thread held one: `None` where the file can no longer be written.
    pub(crate) fn unlink_issue(&self, team: &str, key: &str) -> Option<Option<IssueLink>> {
        let mut state = self.record.lock();
        let Some(held) = state.thread.issues.iter().find(|held| held.names(team, key)).cloned() else {
            return Some(None);
        };
        let event = ThreadEvent::IssueUnlinked { team: held.team.clone(), key: held.key.clone() };
        Record::publish_locked(&mut state, event).then_some(Some(held))
    }

    /// Tells the thread's clients, and its summary, that Git says the thread's folder stands at `head`, if Git said
    /// otherwise before. Where the folder stands is what Git says now, which is not the thread's to keep, so it is
    /// not recorded in the thread's file.
    pub fn set_head(&self, head: Option<Head>) {
        let mut state = self.record.lock();
        if state.thread.head != head {
            Record::tell_locked(&mut state, ThreadEvent::HeadChanged { head });
        }
    }

    /// Takes it that one of the thread's terminals has begun to run, if `running`, or has ended, and tells the
    /// thread's clients whether a terminal runs for the thread, if it did not before. Each terminal tells both, in
    /// that order, but one may tell it has ended after the next has begun, so the thread counts those that run. A
    /// terminal runs only while the daemon does, so this is not recorded in the thread's file.
    pub fn terminal_running(&self, running: bool) {
        let mut state = self.record.lock();
        state.terminals = if running { state.terminals + 1 } else { state.terminals.saturating_sub(1) };
        let running = state.terminals > 0;
        if state.thread.terminal != running {
            Record::tell_locked(&mut state, ThreadEvent::Terminal { running });
        }
    }

    /// The thread as a list shows it now, held so: no change to it is made, and so none sent to the list, until
    /// the hold is let go; or `None` once the thread is deleted, when the list has been told it left.
    pub fn hold_summary(&self) -> Option<HeldSummary<'_>> {
        let state = self.record.lock();
        state.events.is_some().then_some(HeldSummary(state))
    }

    /// Adds the user's message `sent`, which its client named by its `send_id`, to the thread, where it waits until the turns
    /// before it complete; unless the thread holds the message of that name already, waiting or in the conversation,
    /// when the message is one sent again, and changes nothing, whatever its text. The message is taken only once the
    /// thread's file has it, before anyone is told it waits: the error says, for the user, why the file could not take
    /// it, when nothing of it is in the thread, or ever comes to be. A thread deleted, or whose daemon is stopping,
    /// takes nothing, and says nothing of it here, as its clients are told of that otherwise. With a `steer`, the
    /// message is sent into the turn that item opened, as [`Self::send_now`] says. While messages are held, one that
    /// comes as a turn runs is held with them, and one that comes while none runs goes ahead of them, as T3 Code
    /// queues a message behind a stopped turn and starts one at once on an idle thread. Says whether the message is
    /// new to the thread.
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

    /// Offers the user's waiting message `message` to the agent of the turn that the item `turn` opened, to take into
    /// that turn, if the turn runs, its agent has taken up what opened it, and the user has not interrupted it, and
    /// the message is not a command, which would replace the turn's task. A message the agent does not take, as one
    /// that cannot steer leaves it, waits for a turn of its own.
    pub fn send_now(&self, message: ItemId, turn: ItemId) {
        self.record.offer(message, turn);
    }

    /// Puts `text` in place of the text of the user's waiting message `message`, if the agent has yet to be given it;
    /// or says why not, for the user, changing nothing, as T3 Code refuses the edit of a run no longer queued.
    pub fn edit_waiting(&self, message: ItemId, text: String) -> Result<(), String> {
        self.record.change_waiting(message, ThreadEvent::WaitingEdited { item: message, text })
    }

    /// Takes the user's waiting message `message` out of those that wait, if the agent has yet to be given it, so that
    /// it is never sent; or says why not, for the user, changing nothing.
    pub fn remove_waiting(&self, message: ItemId) -> Result<(), String> {
        self.record.change_waiting(message, ThreadEvent::WaitingRemoved { item: message })
    }

    /// Moves the user's waiting message `message` just before the user's waiting message `before`, or, with none, to
    /// the end of those that wait, if the agent has yet to be given either; or says why not, for the user, changing
    /// nothing.
    pub fn move_waiting(&self, message: ItemId, before: Option<ItemId>) -> Result<(), String> {
        self.record.move_waiting(message, before)
    }

    /// Has the thread's first message, once it is sent, go to `naming`, and wait from the agent until
    /// [`Self::release`], so that the agent starts on the branch the thread's worktree is named for it, as T3 Code has
    /// it start.
    pub(crate) fn name_branch_from(&self, naming: oneshot::Sender<FirstMessage>) {
        self.record.lock().naming_branch = Some(naming);
    }

    /// Lets the agent have the messages that wait, the first with `notice` at the start of its turn, if any.
    pub(crate) fn release(&self, notice: Option<String>) {
        let mut state = self.record.lock();
        (state.naming, state.notice) = (false, notice);
        drop(state);
        // Fails only once the runtime is shutting down, which ends the thread's task.
        let _ = self.waiting.send(());
    }

    /// What the thread is about, as [`Snapshot::title`] says.
    pub(crate) fn title(&self) -> String {
        self.record.lock().thread.title().into_owned()
    }

    /// Has the thread's title written again from its conversation begun, in place of any being written, and returns
    /// what it is written from: the user's messages and the agent's replies, those still streaming left out; or
    /// `None` once the thread is deleted.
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

    /// Has the thread's title written from the user's message `send_id` begun, and returns what it is written from,
    /// if that is the first message of the thread, as T3 Code tells it: the first the user sent that is no command
    /// that keeps the agent's program, to a thread neither the user nor a delegating thread titled.
    pub(crate) fn begin_title(&self, send_id: SendId) -> Option<Titling> {
        self.record.begin_title(send_id)
    }

    /// Whether the title numbered `request` is still the one the thread asks for.
    pub(crate) fn is_titling(&self, request: u64) -> bool {
        self.record.lock().titling == Some(request)
    }

    /// Ends the writing of the title numbered `request`, which came to `came_to`, and gives the thread the title it
    /// came to, if any, unless the thread asks for another title since, or the user titled it, and says whether it
    /// did.
    pub(crate) fn titled(&self, request: u64, came_to: &Retitled) -> bool {
        self.record.titled(request, came_to)
    }

    /// Renames, pins, settles, or archives the thread, or undoes one of those, as `change` says and T3 Code's menu of a
    /// thread does, once the thread's file holds the change; or says why not, for the user, changing nothing. A change
    /// that leaves the thread as it was, as a pin of one pinned already, is no change, and is not recorded.
    pub fn organize(&self, change: Organize) -> Result<(), String> {
        self.record.organize(change, crate::projects::now())
    }

    /// Interrupts the turn that the item `turn` opened, the message it answers or the agent's reason for starting it,
    /// if that turn is running now, which for a message's turn includes while the message is being handed to the
    /// agent and has yet to be taken up: an interrupt of a turn that has ended, or has yet to start, changes nothing,
    /// then or later.
    pub fn interrupt(&self, turn: ItemId) {
        self.record.interrupt(Some(turn), false);
    }

    /// Interrupts the turn that the item `turn` opened, as [`Self::interrupt`] does, holding first every message that
    /// waits, as [`Self::hold_waiting`] does, if that turn is running: the user's interrupt, which T3 Code makes a stop.
    pub fn interrupt_holding(&self, turn: ItemId) {
        self.record.interrupt(Some(turn), true);
    }

    /// Interrupts the turn that runs now, whichever it is, as [`Self::interrupt`] does that turn.
    pub fn interrupt_running(&self) {
        self.record.interrupt(None, false);
    }

    /// Holds every message that waits for the agent now, as T3 Code's stop holds its queue: none of them is given to
    /// the agent until it is released.
    pub fn hold_waiting(&self) {
        Record::hold_locked(&mut self.record.lock());
    }

    /// Releases every message held, as T3 Code's Resume does, which are then answered in order.
    pub fn resume(&self) {
        if Record::release_locked(&mut self.record.lock(), |_| true) {
            // Fails only once the runtime is shutting down, which ends the thread's task.
            let _ = self.waiting.send(());
        }
    }

    /// Takes the messages that wait now out of those the agent is given, as once the task the thread works on is
    /// stopped, unless the agent has been handed one already: the turn of each ends interrupted as it opens, the
    /// message shown in the conversation as not sent. A message sent after is answered as any is.
    pub(crate) fn withdraw_waiting(&self) {
        self.record.withdraw();
    }

    /// Answers the permission request `item`, if it is open now and its turn has not been interrupted.
    pub fn answer(&self, item: ItemId, answer: Answer) {
        self.record.answer(item, answer);
    }

    /// Deletes the thread from `store`, as [`Store::delete`] says, once a change being made to it has been made:
    /// nothing more changes it, it leaves the list, its events end, and its account holds nothing of it. The error
    /// says why nothing was deleted, and the thread goes on as it was. [`Self::stop`] then ends its agent.
    pub async fn delete(&self, store: Store) -> io::Result<()> {
        let record = self.record.clone();
        tokio::task::spawn_blocking(move || record.delete(&store)).await.map_err(io::Error::other)??;
        self.limits.lock().expect("the thread's place is taken once").take();
        Ok(())
    }

    /// Drops the agent of the thread, deleted, in the middle of a turn or not, and returns once nothing the agent
    /// started still runs, with whether that is known, as [`Agent::ended`] says.
    pub async fn stop(&self) -> bool {
        let ending = self.ending.lock().expect("the thread's ending is taken once").take();
        let Some((answering, ended)) = ending else { return true };
        answering.abort();
        // Once the task has ended, the agent has been dropped, and starts nothing more.
        let _ = answering.await;
        ended.await
    }

    /// Replies to the question `question` that `item` asks, if the item is open now, its turn has not been
    /// interrupted, and the question is the first without a reply, which `reply` fits.
    pub fn reply(&self, item: ItemId, question: u32, reply: Reply) {
        self.record.reply(item, question, reply);
    }

    /// Records that the user has seen how the turn that `turn` opened ended, if it is the last turn to end and was not
    /// seen already.
    pub fn seen(&self, turn: ItemId) {
        self.record.see(Some(turn));
    }

    /// Marks the thread unread, if a turn of it has ended, so that it is unseen until the user next sees it.
    pub fn mark_unread(&self) {
        self.record.see(None);
    }

    /// Rewinds the conversation to before the turn the user's message `message` opened, as T3 Code's "Edit from here"
    /// does, once the turn that runs, if one does, has ended: the agent's provider takes its conversation back, and the
    /// message and all after it leave the thread, whose waiting messages still wait. With `files`, the folder is then
    /// put back as its checkpoint before that turn holds it, as T3 Code puts it back once its provider has rolled back.
    /// The error says, for the user, why it was not done, when the thread is as it was, and so are the folder and the
    /// provider's conversation, unless it says otherwise.
    pub async fn rewind(&self, message: ItemId, files: bool) -> Result<(), String> {
        if self.turn_running() {
            return Err(INTERRUPT_FIRST.to_owned());
        }
        let (said, saying) = oneshot::channel();
        // The task that answers ends only with the thread or its store, when nothing more of it changes.
        let gone = || "the daemon is no longer answering this thread".to_owned();
        self.rewinds.send(Rewinding { message, files, said }).map_err(|_| gone())?;
        saying.await.map_err(|_| gone())?
    }
}

/// What the task that answers a thread's messages works with besides its agent.
struct Answering {
    record: Arc<Record>,
    store: Store,
    account: Account,
    checkpoints: Option<Checkpoints>,
}

/// Answers each message that waits in `record`, oldest first, one turn at a time, and between them runs each turn
/// the agent starts by itself.
async fn answer(
    answering: Answering,
    mut agent: Box<dyn Agent>,
    mut waits: mpsc::UnboundedReceiver<()>,
    mut rewinds: mpsc::UnboundedReceiver<Rewinding>,
) {
    let Answering { record, store, account, checkpoints } = answering;
    let folder = record.lock().thread.folder.clone();
    // An agent that panicked as it waited to wake is not asked again until it has taken a turn.
    let mut listening = true;
    // How many turns the thread had as the last turn here ended, when its checkpoint was made, or found not to be
    // makeable, as it would be again before the next turn.
    let mut checkpointed = None;
    loop {
        let opening = tokio::select! {
            // A rewind comes before any turn, which would otherwise be rewound with the rest; and what the agent has
            // started already before a message it has yet to be given, which would reach it only in the middle of
            // that turn.
            biased;
            Some(Rewinding { message, files, said }) = rewinds.recv() => {
                let (checkpoints, folder) = (checkpoints.as_ref(), Path::new(&folder));
                let rewound = rewind(&record, &account, agent.as_mut(), checkpoints, folder, message, files);
                let _ = said.send(rewound.await);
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
        // Read before the turn begins, since one the agent started counts from then.
        let turns = record.turns();
        // The turn begins before its checkpoint is made, as in T3 Code, so that a stop or a change of the message while
        // the checkpoint is made meets a running turn, and not a message chosen before it.
        let Some((mut turn, interrupted)) = Turn::begin(record.clone(), store.clone(), account.clone(), &opening)
        else {
            return;
        };
        if let Some(checkpoints) = &checkpoints
            && checkpointed != Some(turns)
        {
            checkpoints.before_turn(Path::new(&folder), turns).await;
        }
        // A turn the agent started is its own already, and runs whether or not the file can be written or its folder
        // is there.
        let ending = match (opening.start(), record.refusal(&folder)) {
            (Start::Message(_), Some(refused)) => refused,
            (start, _) => run(agent::run_turn(agent.as_mut(), start, &mut turn), interrupted).await,
        };
        listening = true;
        if turn.is_set_aside() {
            continue;
        }
        turn.finish(ending);
        if let Some(checkpoints) = &checkpoints {
            let turns = record.turns();
            checkpoints.after_turn(Path::new(&folder), turns).await;
            checkpointed = Some(turns);
        }
    }
}

/// Rewinds the conversation `record` holds to before the turn the user's message `message` opened, as
/// [`Thread::rewind`] says, with `agent`, which runs under `account`, and, for `files`, the thread's `checkpoints` of
/// `folder`.
async fn rewind(
    record: &Record,
    account: &Account,
    agent: &mut dyn Agent,
    checkpoints: Option<&Checkpoints>,
    folder: &Path,
    message: ItemId,
    files: bool,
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
    // As in T3 Code, the provider goes first, so that one that refuses leaves the folder and its index as they are.
    if let Err(not) = agent::rewind(agent, message, kept).await {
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

/// Why the files are not reverted with the conversation, where the folder has no checkpoint from before the turn.
const NO_CHECKPOINT: &str =
    "The daemon has no checkpoint of the folder from before this message, so its files cannot be reverted.";

/// The message answered next, once one waits that is not held and the agent may be given messages, or `None` once the
/// thread is gone.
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

/// Runs a turn until it ends. An agent that has not stopped [`STOP_WITHIN`] after the user `interrupted` the turn
/// is dropped with its turn's future.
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
                // An agent that ended on hearing the interrupt heard it after the signal was sent, though this may
                // have looked for the signal, in the same poll, before it was.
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

/// Whether the message `text`, with `attachments`, is one of the commands that keeps the agent's program at work on
/// its session, which T3 Code titles no thread by.
fn keeps_the_program(text: &str, attachments: &[Attachment]) -> bool {
    attachments.is_empty() && ["/compact", "/logout"].contains(&text.trim().to_lowercase().as_str())
}

/// Whether `text` is a command to the agent's program, such as `/compact`, which, given in the middle of a turn, would
/// take the place of the turn's task, as T3 Code tells one.
fn is_command(text: &str) -> bool {
    let rest = text.trim().strip_prefix('/').unwrap_or_default();
    let name = rest.split(char::is_whitespace).next().unwrap_or_default();
    !name.is_empty() && name.chars().all(|character| character.is_ascii_alphanumeric() || "_:-".contains(character))
}

/// The command line the tool call `item` ran in a shell, if it ran one: whole where it is kept in the conversation,
/// and else its opening, or the call's line for a call kept before calls' inputs were.
fn command_of(item: &Item) -> Option<String> {
    match &item.input {
        Some(Input::Command { command: Attachment::Inline { text, .. } }) => Some(text.clone()),
        Some(Input::Command { command: Attachment::Stored { preview: Some(opening), .. } }) => Some(opening.clone()),
        Some(Input::Command { .. }) | None => Some(item.text.clone()),
        Some(Input::Edit { .. } | Input::Tool { .. }) => None,
    }
}

/// What recording a delegated task came to.
pub(crate) enum Begun {
    /// The task, new.
    New(Task),
    /// The task the call's key named already.
    Again(Task),
}

/// A thread's summary, which stays as it is while this lives.
pub struct HeldSummary<'a>(MutexGuard<'a, State>);

impl HeldSummary<'_> {
    pub fn summary(&self) -> &ThreadSummary {
        &self.0.summary
    }
}

/// The thread as the daemon holds it, its file, and the feed of changes to it. Every change passes through here
/// under one lock, so the file records changes in the order they were made, and a subscriber's snapshot and the
/// events it then receives never overlap or leave a gap.
pub(crate) struct Record {
    state: Mutex<State>,
    /// Where the agent's word of the subagents its provider runs goes.
    natives: Natives,
}

struct State {
    thread: Snapshot,
    next_item: u64,
    journal: Journal,
    /// `None` once the thread is deleted, which ends the events of each subscriber.
    events: Option<broadcast::Sender<ThreadEvent>>,
    /// The thread's summary as last sent to `list`.
    summary: ThreadSummary,
    list: Listing,
    /// The turn that is running, if one is that this daemon started.
    turn: Option<Running>,
    /// The waiting message the agent has been handed and has yet to take up, which is the agent's already, through
    /// any turn set aside before the agent takes it. The file records the handing once, however many adapters the
    /// agent writes the message to.
    handed: Option<ItemId>,
    /// How many of the thread's terminals have said they run and are yet to say they have ended.
    terminals: usize,
    /// The latest of the messages withdrawn, which, with every message that waited before it, is not given to the
    /// agent.
    withdrawn: Option<ItemId>,
    /// The number of the title being written for the thread, if one is, and the number the next takes.
    titling: Option<u64>,
    next_title: u64,
    /// Where the thread's first message goes to have its worktree's branch named from it, until it is sent.
    naming_branch: Option<oneshot::Sender<FirstMessage>>,
    /// Whether the messages that wait are kept from the agent while the branch is named, whether held or not.
    naming: bool,
    /// What the daemon tells the user at the start of the next turn that answers a message.
    notice: Option<String>,
    /// What the thread's file keeps for settling it by itself.
    settling: Settling,
}

/// A thread's first message, its text and the files attached to it, as the user sent it.
pub(crate) type FirstMessage = (String, Vec<Attachment>);

/// A running turn, as the record hands it what the user does. What the record takes in, it hands over under the same
/// lock, so the agent hears in the record's order, and hears nothing the record refused.
struct Running {
    to_agent: mpsc::UnboundedSender<FromUser>,
    /// Fired as the user interrupts the turn, and `None` once the user has.
    interrupt: Option<oneshot::Sender<()>>,
    /// The waiting message the turn answers, until the agent takes it up, when the turn opens in the conversation.
    pending: Option<ItemId>,
}

impl State {
    fn next_id(&mut self) -> ItemId {
        let id = ItemId(self.next_item);
        self.next_item += 1;
        id
    }
}

impl Record {
    fn open(stored: StoredThread, list: Listing) -> Self {
        let StoredThread { thread, next_item, journal, settling, .. } = stored;
        let events = Some(broadcast::channel(EVENT_BACKLOG).0);
        let summary = thread.summary();
        // No one following the list is not a failure.
        let _ = list.send(ListChange::Listed(summary.clone()));
        Self {
            state: Mutex::new(State {
                thread,
                next_item,
                journal,
                events,
                summary,
                list,
                turn: None,
                handed: None,
                terminals: 0,
                withdrawn: None,
                titling: None,
                next_title: 0,
                naming_branch: None,
                naming: false,
                notice: None,
                settling,
            }),
            natives: Natives::none(),
        }
    }

    pub(crate) fn id(&self) -> ThreadId {
        self.lock().thread.id
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while the lock is held except on a bug that already corrupted the thread.
        self.state.lock().expect("the thread record is consistent")
    }

    /// Where the agent's word of the subagents its provider runs goes.
    pub(crate) fn natives(&self) -> &Natives {
        &self.natives
    }

    /// The thread's latest item, if it has any.
    pub(crate) fn latest_item(&self) -> Option<ItemId> {
        self.lock().thread.items.last().map(|item| item.id)
    }

    /// The item that opened the running turn, if a turn is running.
    pub(crate) fn running_turn(&self) -> Option<ItemId> {
        self.lock().thread.running_turn
    }

    /// What the user chose for the agent to run on, if the agent takes such a choice.
    pub(crate) fn selection(&self) -> Option<Selection> {
        self.lock().thread.selection.clone()
    }

    /// Has the thread run on `selection` from now, if its agent takes such a choice and it runs on another.
    pub(crate) fn select(&self, selection: Selection) {
        let mut state = self.lock();
        if state.thread.selection.as_ref().is_some_and(|held| *held != selection) {
            Self::publish_locked(&mut state, ThreadEvent::Selected { selection });
        }
    }

    /// Publishes `event`, and says whether it was recorded, which it is unless the store has closed.
    pub(crate) fn publish(&self, event: ThreadEvent) -> bool {
        Self::publish_locked(&mut self.lock(), event)
    }

    /// Starts the turn `opening` opens, if the file can still be told, and returns the item that opened it, what the
    /// user does for the agent to act on, and the moment the user interrupts the turn. A turn the agent started opens
    /// in the conversation at once; a message's, once the agent takes the message up.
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
        Some((item, from_user, interrupted))
    }

    /// Opens the running turn in the conversation, if the agent has yet to take up the message it answers, which no
    /// longer waits then, whether the agent took it or its turn ended first.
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

    /// Whether the agent has been handed the waiting message the running turn answers.
    fn handed(state: &State) -> bool {
        state.turn.as_ref().is_some_and(|turn| turn.pending.is_some() && turn.pending == state.handed)
    }

    /// Records that the message the running turn answers is being handed to the agent, if the turn has yet to take it
    /// up and the agent has not been handed it already, or else says why it is not to be handed: the user has
    /// interrupted the turn, or the file does not have the handing. Then records that the thread runs on `selection`,
    /// what the message was sent to run on, if its agent takes such a choice.
    pub(crate) fn hand_over(&self, selection: Option<&Selection>) -> Result<(), TurnFailed> {
        let mut state = self.lock();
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

    /// Ends the running turn without a trace, if it has yet to take up its message and the user has not interrupted
    /// it, and says whether it did. The message still waits, the agent's still if it was handed it.
    pub(crate) fn set_aside(&self) -> bool {
        let mut state = self.lock();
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

    /// How many turns the thread has had, which is the number of the checkpoint of its folder once they had all ended.
    pub(crate) fn turns(&self) -> usize {
        self.lock().thread.turns.len()
    }

    /// How many turns stay in the conversation rewound to before the turn the user's message `message` opened, and
    /// how many there are now; or why it cannot be rewound so, in words for the user.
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

    /// Takes the conversation back to before the turn the user's message `message` opened, once the file has it, and
    /// says whether it does.
    fn rewound(&self, message: ItemId) -> bool {
        Self::publish_locked(&mut self.lock(), ThreadEvent::Rewound { message })
    }

    /// Ends the running turn, after which nothing the user does reaches its agent, and queues a wake for the tasks that
    /// ended and were not delivered, as [`Self::wake`] says.
    pub(crate) fn end_turn(&self) {
        let mut state = self.lock();
        state.turn = None;
        Self::publish_locked(&mut state, ThreadEvent::TurnCompleted { at: None });
        Self::wake_locked(&mut state);
    }

    /// Records that the thread's agent delegated a task, which `task` makes of its number and of the thread's latest
    /// item, as starting now, once the file has it; unless the thread holds a task the agent named `request` already,
    /// which is returned instead. The error says why the file could not take it, when there is no task.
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

    /// Records that each task `ended` names ended as it says, with its result, unless it ended already, and says
    /// whether any is left for a wake to tell the agent of. A subagent the agent's provider ran is delivered as it
    /// ends, since the agent heard of its end from its provider, unless its provider left its end `unread`.
    fn end_tasks(&self, ended: Vec<(u32, TaskStatus, Attachment)>, unread: bool) -> bool {
        let mut state = self.lock();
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

    /// Each task of the subagent the agent's provider names `native`, one for each time it ran, in order.
    pub(crate) fn runs_of(&self, native: &str) -> Vec<Task> {
        let state = self.lock();
        state.thread.tasks.iter().filter(|task| task.native.as_deref() == Some(native)).cloned().collect()
    }

    /// Records that the subagent the task `task` runs as runs on `selection`, if it has yet to end.
    fn select_task(&self, task: u32, selection: Selection) {
        let mut state = self.lock();
        if state.thread.task(task).is_some_and(|task| task.ended.is_none()) {
            Self::publish_locked(&mut state, ThreadEvent::TaskSelected { task, selection });
        }
    }

    /// Tells the thread's clients what the subagent the task `task` runs as says it is doing now, if it has yet to
    /// end, which the file does not keep.
    fn progress(&self, task: u32, progress: String) {
        let mut state = self.lock();
        if state.thread.task(task).is_some_and(|task| task.ended.is_none()) {
            Self::tell_locked(&mut state, ThreadEvent::TaskProgressed { task, progress });
        }
    }

    /// Records that the agent read what the task `task` came to, if it has ended and was not delivered before.
    fn deliver(&self, task: u32) {
        let mut state = self.lock();
        if state.thread.task(task).is_some_and(|task| task.ended.is_some() && task.delivered.is_none()) {
            Self::publish_locked(&mut state, ThreadEvent::TaskDelivered { task });
        }
    }

    /// Records that the agent is not to be told what the task `task` comes to, if it was not told already.
    fn dispose(&self, task: u32) {
        let mut state = self.lock();
        if state.thread.task(task).is_some_and(|task| task.delivered.is_none()) {
            Self::publish_locked(&mut state, ThreadEvent::TaskDelivered { task });
        }
    }

    /// Queues a wake, if no turn runs, as [`Self::wake_locked`] says, and says whether it did.
    pub(crate) fn wake(&self) -> bool {
        let mut state = self.lock();
        state.turn.is_none() && Self::wake_locked(&mut state)
    }

    /// Queues a wake as [`Self::wake`] does, unless the user settled the thread, as a daemon that comes back takes up
    /// no thread the user settled, after T3 Code; its agent is told with the next message instead, as [`Self::wait`]
    /// says.
    pub(crate) fn wake_unless_settled(&self) -> bool {
        let mut state = self.lock();
        state.turn.is_none() && state.thread.place.settled.is_none() && Self::wake_locked(&mut state)
    }

    /// Queues the daemon's message telling the agent what each task that ended and was not delivered came to, which
    /// delivers them, if there are any, and says whether it did.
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

    /// Whether the user has interrupted the running turn.
    fn interrupted(state: &State) -> bool {
        state.turn.as_ref().is_some_and(|turn| turn.interrupt.is_none())
    }

    /// Publishes `event`, which ends `item`, if the item is still open.
    pub(crate) fn end(&self, item: ItemId, event: ThreadEvent) {
        let mut state = self.lock();
        if state.thread.items.iter().rev().any(|open| open.id == item && open.state == ItemState::Open) {
            Self::publish_locked(&mut state, event);
        }
    }

    /// Publishes the event `ending` makes of each open item, by its id and kind.
    pub(crate) fn end_open(&self, ending: impl Fn(ItemId, ItemKind) -> ThreadEvent) {
        let mut state = self.lock();
        let open: Vec<_> = state
            .thread
            .items
            .iter()
            .filter(|item| item.state == ItemState::Open)
            .map(|item| (item.id, item.kind))
            .collect();
        for (item, kind) in open {
            Self::publish_locked(&mut state, ending(item, kind));
        }
    }

    /// The permission requests and questions that are still open.
    fn open_asking(state: &State) -> Vec<ItemId> {
        let open = |item: &&Item| item.kind.asks_the_user() && item.state == ItemState::Open;
        state.thread.items.iter().filter(open).map(|item| item.id).collect()
    }

    /// The item `id` that asks the user, if it is still open and the user may still answer it, as they may until they
    /// interrupt its turn.
    fn answerable(state: &State, id: ItemId) -> Option<&Item> {
        let open = |item: &&Item| item.id == id && item.kind.asks_the_user() && item.state == ItemState::Open;
        state.thread.items.iter().rev().find(open).filter(|_| !Self::interrupted(state))
    }

    /// Records that the user interrupted the turn that the item `turn` opened, or with `None` the turn that runs, if
    /// that turn is running, taken up or not, and has not been interrupted already, and tells its agent, first
    /// holding every message that waits if `hold`. The requests and questions still open end unanswered then. A
    /// subagent's child is not interrupted.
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

    /// Records the user's answer to the permission request `item`, if it is open, its turn has not been interrupted,
    /// and the answer fits it, and hands it to the turn's agent.
    fn answer(&self, item: ItemId, answer: Answer) {
        let mut state = self.lock();
        let fits = Self::answerable(&state, item)
            .and_then(|item| item.request.as_ref())
            .is_some_and(|request| answer.fits(request));
        if fits && Self::publish_locked(&mut state, ThreadEvent::Answered { item, answer: answer.clone(), at: None }) {
            Self::tell_agent(&state, FromUser::Answer { request: item, answer });
        }
    }

    /// Records the user's reply to the question `question` that `item` asks, if the item is open, its turn has not
    /// been interrupted, and the question is the first without a reply, which the reply fits; and once each question
    /// has its reply, hands them all to the turn's agent.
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

    /// Records that the user has seen the end of the turn `turn` opened, or with `None` none, if a turn has ended,
    /// `turn` is the last to, and the thread does not say so already.
    fn see(&self, turn: Option<ItemId>) {
        let mut state = self.lock();
        let ended = state.thread.ended;
        if ended.is_some() && turn.is_none_or(|turn| ended == Some(turn)) && turn != state.thread.seen {
            Self::publish_locked(&mut state, ThreadEvent::Seen { turn });
        }
    }

    /// Hands `action` to the agent of the running turn, if one is listening.
    fn tell_agent(state: &State, action: FromUser) {
        if let Some(running) = &state.turn {
            let _ = running.to_agent.send(action);
        }
    }

    /// Starts a permission request, which ends unanswered at once if the user has interrupted its turn.
    pub(crate) fn ask(&self, text: String, call: Option<ItemId>, input: Option<Attachment>, takes: Takes) -> ItemId {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, ThreadEvent::Asked { item, text, call, input, takes, at: None });
        Self::fail_if_interrupted(&mut state, item);
        item
    }

    /// Starts the questions `questions`, which end unreplied at once if the user has interrupted their turn.
    pub(crate) fn ask_questions(&self, questions: Vec<Question>) -> ItemId {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, ThreadEvent::Questioned { item, questions, at: None });
        Self::fail_if_interrupted(&mut state, item);
        item
    }

    /// Fails `item`, which asks the user, if the user has interrupted its turn, and so will answer nothing more.
    fn fail_if_interrupted(state: &mut State, item: ItemId) {
        if Self::interrupted(state) {
            Self::publish_locked(state, ThreadEvent::ItemFailed { item, at: None });
        }
    }

    /// How the running turn ends, with why in words for the user, if its message may not be given to the agent, unless
    /// the agent was handed it already, as before a turn the agent woke for: interrupted, for a message withdrawn or
    /// a turn the user interrupted since it began, as T3 Code starts no provider turn for a run stopped meanwhile; or
    /// failed, for the thread's `folder` not being there. An agent that never hands a message to a program of its own
    /// says nothing first.
    fn refusal(&self, folder: &str) -> Option<Ending> {
        let state = self.lock();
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
        drop(state);
        (!Path::new(folder).is_dir()).then(|| {
            Ending::Failed(TurnFailed(format!(
                "The folder this thread works in, {folder}, is not there, so the message was not sent to the agent. \
                 Messages are answered again once it is back."
            )))
        })
    }

    /// Withdraws the messages that wait now, as [`Thread::withdraw_waiting`] says.
    fn withdraw(&self) {
        let mut state = self.lock();
        if let Some(last) = state.thread.waiting.last() {
            state.withdrawn = Some(last.id);
        }
    }

    /// Records `kept` for the thread's agent alone: no client is sent it, and the thread does not hold it.
    pub(crate) fn keep(&self, kept: &str) {
        self.lock().journal.keep(kept);
    }

    /// Records that the agent runs as `said` says, each setting it says in place of what the thread held, if that
    /// changes any, so that each change is written once however often the provider says the same.
    pub(crate) fn settle(&self, said: Settings) {
        let mut state = self.lock();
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

    /// Tells the thread's clients that its agent's account has `limits` now, if it had others before. They are the
    /// account's, which the daemon does not keep, so they are not recorded in the thread's file.
    pub(crate) fn show_limits(&self, limits: &Limits) {
        let mut state = self.lock();
        if state.thread.limits != *limits {
            Self::tell_locked(&mut state, ThreadEvent::LimitsChanged { limits: limits.clone() });
        }
    }

    /// Tells the thread's clients that its conversation fills its model's context window as `context` says, if it
    /// said otherwise before. It is not recorded in the thread's file: the provider says it again in the next turn.
    pub(crate) fn show_context(&self, context: Context) {
        let mut state = self.lock();
        if state.thread.context != Some(context) {
            Self::tell_locked(&mut state, ThreadEvent::ContextChanged { context });
        }
    }

    /// Tells the thread's clients that the agent's provider is starting the running turn as `starting` says, or, with
    /// none, has started it, if it said otherwise before. It is not recorded in the thread's file, as a provider starts
    /// only while the daemon runs.
    pub(crate) fn show_starting(&self, starting: Option<&str>) {
        let mut state = self.lock();
        if state.thread.starting.as_deref() != starting {
            let starting = starting.map(str::to_owned);
            Self::tell_locked(&mut state, ThreadEvent::Starting { starting });
        }
    }

    /// Tells the thread's clients that the agent's provider runs `commands` in the background now, if it said otherwise
    /// before. It is not recorded in the thread's file, as they run only while the provider's program does.
    pub(crate) fn show_commands(&self, commands: Vec<BackgroundCommand>) {
        let mut state = self.lock();
        if state.thread.commands != commands {
            Self::tell_locked(&mut state, ThreadEvent::Commands { commands });
        }
    }

    /// Publishes the event `starting` makes of the id it gives a new item.
    pub(crate) fn start(&self, starting: impl FnOnce(ItemId) -> ThreadEvent) -> ItemId {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, starting(item));
        item
    }

    /// Adds the user's message to those that wait for a turn, unless the thread holds one of its name already, and
    /// returns its id if it added it, or says why the file could not take it.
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
        // The agent hears first of tasks it was not told of, as it is not of a settled thread's once the daemon comes
        // back, as T3 Code puts its note of them ahead of the user's words.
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
        Self::tell_locked(&mut state, waiting);
        if !held {
            Self::ahead_of_held(&mut state, item);
        }
        let resumed = Settling { resumed: Some(crate::projects::now()), taken_back: false, ..state.settling };
        Self::keep_settling(&mut state, resumed);
        Self::unsettle_locked(&mut state);
        if let (Some(naming), Some(first)) = (state.naming_branch.take(), first) {
            state.naming = naming.send(first).is_ok();
        }
        Ok(Some(item))
    }

    /// Whether a message that comes now waits held: one does while a turn runs and messages are held, as T3 Code holds
    /// what comes behind a stopped turn.
    fn arrives_held(state: &State) -> bool {
        state.turn.is_some() && state.thread.holds_queue()
    }

    /// Moves `item`, which has just come while no turn runs, ahead of the messages held, if any are, as T3 Code starts
    /// such a message at once, ahead of its held queue. A move the file cannot take leaves it last, as it came.
    fn ahead_of_held(state: &mut State, item: ItemId) {
        let first = state.thread.waiting.iter().find(|waiting| waiting.held).map(|waiting| waiting.id);
        if let Some(before) = first {
            Self::publish_locked(state, ThreadEvent::WaitingMoved { item, before: Some(before) });
        }
    }

    /// Holds, as [`Thread::hold_waiting`] says, each message that waits for the agent and is not held already: not one
    /// the agent has been handed, or that the running turn is giving it, which is the agent's already, nor one
    /// withdrawn, which is not to be given it at all.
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

    /// Releases the held messages no person wrote, as T3 Code does once a later turn completes without being stopped,
    /// since nobody reviews them.
    pub(crate) fn release_unattended(&self) {
        Self::release_locked(&mut self.lock(), |waiting| waiting.unattended);
    }

    /// Releases each held message `which` picks, and says whether it released any.
    fn release_locked(state: &mut State, which: impl Fn(&WaitingMessage) -> bool) -> bool {
        let released = |waiting: &&WaitingMessage| waiting.held && which(waiting);
        let items: Vec<ItemId> = state.thread.waiting.iter().filter(released).map(|waiting| waiting.id).collect();
        !items.is_empty() && Self::publish_locked(state, ThreadEvent::Released { items })
    }

    /// Ends every watch of the thread, held as `state`, that is on, as T3 Code's stop, settle, and archive do. A thread
    /// whose file takes nothing more has nothing more to end.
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

    /// Makes the thread, held as `state`, active again if it was settled, as a message it takes does in T3 Code,
    /// the daemon's own included, where one also lets a thread its user had made active again be settled by itself
    /// once more.
    fn unsettle_locked(state: &mut State) {
        if state.thread.place.settled.is_some() {
            Self::publish_locked(state, ThreadEvent::Unsettled);
        }
        Self::keep_settling(state, Settling { taken_back: false, ..state.settling });
    }

    /// Keeps `settling` of the thread, held as `state`, and in its file, unless it is what the thread keeps already.
    fn keep_settling(state: &mut State, settling: Settling) {
        if state.settling != settling {
            state.settling = settling;
            state.journal.settling(settling);
        }
    }

    /// Whether the thread, held as `state`, works, as [`Thread::working`] says.
    fn working_locked(state: &State) -> bool {
        // A message's turn runs from when the message is to be handed to the agent, before the thread says it does.
        state.turn.is_some() || state.thread.running_turn.is_some() || !state.thread.waiting.is_empty()
    }

    /// Moves the thread to the project `project`, as [`Thread::move_to`] says.
    fn move_to(&self, project: ProjectId) -> Result<(), String> {
        let state = &mut self.lock();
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

    /// Changes how the thread is kept, at `now`, as [`Thread::organize`] says, refusing what T3 Code refuses, in its
    /// words.
    fn organize(&self, change: Organize, now: u64) -> Result<(), String> {
        Self::organize_locked(&mut self.lock(), change, now)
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
        let takes_back = match event {
            ThreadEvent::Unsettled => true,
            ThreadEvent::Pinned { .. } => place.settled.is_some(),
            _ => false,
        };
        Self::tell_locked(state, event);
        if ends_watches {
            Self::end_watches_locked(state);
        }
        // A title the user gives stands over one being written.
        if renamed {
            Self::stop_titling(state);
        }
        // T3 Code settles a thread its user made active again by nothing but the user, until its next message.
        if takes_back {
            Self::keep_settling(state, Settling { taken_back: true, ..state.settling });
        }
        Ok(())
    }

    /// Begins the title written from the user's message `send_id`, as [`Thread::begin_title`] says.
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

    /// Numbers a title the thread now asks for, and tells its clients one is being written.
    fn start_titling(state: &mut State) -> u64 {
        let request = state.next_title;
        state.next_title += 1;
        state.titling = Some(request);
        if !state.thread.titling {
            Self::tell_locked(state, ThreadEvent::Titling { running: true });
        }
        request
    }

    /// Has the thread ask for no title, telling its clients if one was being written.
    fn stop_titling(state: &mut State) {
        state.titling = None;
        if state.thread.titling {
            Self::tell_locked(state, ThreadEvent::Titling { running: false });
        }
    }

    /// Ends the title numbered `request`, as [`Thread::titled`] says.
    fn titled(&self, request: u64, came_to: &Retitled) -> bool {
        let mut state = self.lock();
        if state.titling != Some(request) || state.events.is_none() {
            return false;
        }
        if let Retitled::Renamed { title } = came_to {
            Self::publish_locked(&mut state, ThreadEvent::Titled { title: title.clone() });
        }
        Self::stop_titling(&mut state);
        true
    }

    /// The user's waiting message `message`, if it waits and is not the agent's already: neither handed to the agent,
    /// before a turn that answers it takes it up, nor withdrawn.
    fn users_waiting(state: &State, message: ItemId) -> Option<&WaitingMessage> {
        let given =
            state.turn.as_ref().is_some_and(|turn| turn.pending == Some(message)) || state.handed == Some(message);
        let withdrawn = state.withdrawn.is_some_and(|last| message.0 <= last.0);
        let waits = state.thread.users_waiting(message) && !given && !withdrawn;
        waits.then(|| state.thread.waiting.iter().find(|waiting| waiting.id == message)).flatten()
    }

    /// Offers the waiting message `message` to the agent of the turn `turn` opened, as [`Thread::send_now`] says.
    fn offer(&self, message: ItemId, turn: ItemId) {
        let state = self.lock();
        let Some(running) = &state.turn else { return };
        let taken_up = running.pending.is_none() && state.thread.running_turn == Some(turn);
        let Some(waiting) = Self::users_waiting(&state, message) else { return };
        if taken_up && running.interrupt.is_some() && !is_command(&waiting.text) {
            let _ = running.to_agent.send(FromUser::Steer(message));
        }
    }

    /// Records that the agent of the running turn takes the waiting message `message` into it, and returns the
    /// message, if it is the user's still and the turn has taken up what opened it and has not been interrupted, and
    /// the file has the change whole: from then the message is the agent's, part of the turn, and never given again.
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

    /// Makes `change`, an edit or a removal of the user's waiting message `message`, if the message is the user's
    /// still and the file has the change whole, so that a daemon that comes back never gives the agent what the user
    /// changed.
    fn change_waiting(&self, message: ItemId, change: ThreadEvent) -> Result<(), String> {
        Self::change_waiting_locked(&mut self.lock(), message, change)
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

    /// Moves the waiting message `message` as [`Thread::move_waiting`] says, recording the move only where it changes
    /// the order.
    fn move_waiting(&self, message: ItemId, before: Option<ItemId>) -> Result<(), String> {
        let mut state = self.lock();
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

    /// The message answered next, if one waits that is not held.
    fn next_waiting(&self) -> Option<WaitingMessage> {
        self.lock().thread.next_waiting().cloned()
    }

    /// The message answered next, if one waits that is not held and the messages are not kept from the agent.
    fn first_to_answer(&self) -> Option<WaitingMessage> {
        let state = self.lock();
        state.thread.next_waiting().filter(|_| !state.naming).cloned()
    }

    fn subscribe(&self) -> Option<(Snapshot, broadcast::Receiver<ThreadEvent>)> {
        let state = self.lock();
        Some((state.thread.clone(), state.events.as_ref()?.subscribe()))
    }

    /// Deletes the thread from `store`, after which no change is made to it, takes it out of the list, and ends its
    /// events and its turn.
    fn delete(&self, store: &Store) -> io::Result<()> {
        let mut state = self.lock();
        if state.events.is_none() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "it has been deleted already"));
        }
        store.delete(state.thread.id, &state.journal)?;
        // Before its events end, as a change is told to the list before the thread's clients.
        let _ = state.list.send(ListChange::Unlisted(state.thread.id));
        state.events = None;
        state.turn = None;
        Ok(())
    }

    fn publish_locked(state: &mut State, event: ThreadEvent) -> bool {
        let event = timed(event);
        // Recorded before any client hears of it, so a client never sees a change the file lacks, bar appended
        // text the journal is still holding back. Once the store has closed, a change goes nowhere.
        if !state.journal.record(&event) {
            return false;
        }
        Self::tell_locked(state, event);
        true
    }

    /// Applies `event` to the thread, held as `state`, and tells the list if its summary changes, and then its clients.
    fn tell_locked(state: &mut State, event: ThreadEvent) {
        // A thread deleted has told its clients and the list its last.
        let Some(events) = &state.events else { return };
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
            || !state
                .thread
                .remote_children()
                .eq(summary.remote_children.iter().map(|child| (&*child.machine, child.thread)))
        {
            state.summary = state.thread.summary();
            // Before the thread's clients, any of whom may change another thread the moment they hear of this.
            let _ = state.list.send(ListChange::Listed(state.summary.clone()));
        }
        // No subscribers is not a failure: the record still holds the change.
        let _ = events.send(event);
    }
}

/// `event`, as it happens now, holding when, by the daemon's clock, if it is a change that holds a time. The clock is
/// read here alone, as the change is recorded, so that the thread's file keeps the time and a thread read back from it
/// holds the same.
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

    /// A listing no one follows.
    fn unlisted() -> Listing {
        broadcast::channel(1).0
    }

    /// An agent whose first turn starts a tool call and then never ends, and heeds no interrupt; its later turns
    /// answer at once.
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

    /// An agent whose turn stops a second before its time to stop runs out, as on hearing late from its program.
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

    /// A thread says a terminal runs while any of its terminals does: one that tells it has ended after the next has
    /// told it runs, as one whose relay is slow to finish may, leaves the thread saying one runs.
    #[tokio::test]
    async fn a_thread_says_a_terminal_runs_while_any_of_its_terminals_does() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Thread::start(stored, store.clone(), Box::new(Slow), unlisted(), Account::new(false));
        let (_, mut events) = thread.subscribe().unwrap();

        thread.terminal_running(true);
        thread.terminal_running(true);
        thread.terminal_running(false);
        let after_one = thread.subscribe().unwrap().0.terminal;
        thread.terminal_running(false);

        assert!(after_one, "the thread said no terminal runs while one did");
        let told: Vec<ThreadEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        assert_eq!(told, [ThreadEvent::Terminal { running: true }, ThreadEvent::Terminal { running: false }]);
    }

    /// An agent that stops late, but within its time to stop, ends the turn itself, when it stops and not before, as
    /// interrupted and nothing more.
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

    /// An agent stuck in its turn would hold the thread forever, and every message behind it, so the daemon ends
    /// the turn itself once the agent has had its time to stop.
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

    /// Once the store has closed nothing more reaches the file, so nothing more may reach the thread or its clients,
    /// who would otherwise see a reply that is cut short when the daemon comes back.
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

    /// An agent whose first turn waits for `gate` and whose every turn records its prompt in `prompts`, then
    /// replies.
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

    /// The id of the message `text` once it waits.
    async fn waits(events: &mut broadcast::Receiver<ThreadEvent>, text: &str) -> ItemId {
        loop {
            if let ThreadEvent::MessageWaiting { item, text: waiting, .. } = events.recv().await.unwrap()
                && waiting == text
            {
                return item;
            }
        }
    }

    /// A turn whose start the file never got would give the agent a message that a daemon coming back still finds
    /// waiting, and gives the agent again. So once the store has closed, the message waits, and is answered once,
    /// after the daemon comes back.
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

    /// An agent whose first turn waits for `gate`, that starts a turn by itself whenever `bell` rings, and that notes
    /// what opened each turn it takes in `opened`, and replies.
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

    /// What opened each turn a test agent took, in order.
    type Opened = Arc<Mutex<Vec<String>>>;

    /// A thread on a [`Ringing`] agent, its gate, its bell, and what opened each turn it took.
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

    /// A message is taken only once the thread's file has it whole, and only then is anyone told it waits. One the file
    /// could not take, none of it landing or part of it, is not taken: no one is told it waits, the sender is told
    /// why, and nothing of it reaches the file later. Whatever the daemon had done with it, it ends there, at once,
    /// without closing its store, and comes back: one not taken, the file ending in part of its line or in none of it,
    /// is taken once when it is sent again; one the file holds whole is the thread's, whether anyone was told of it
    /// before the daemon ended or not, and sent again changes nothing.
    #[tokio::test]
    async fn a_message_is_taken_only_once_the_file_has_it_whole_across_a_daemon_that_ends_at_once_without_closing() {
        use crate::store::tests::{Fault, Faults, failing_thread};
        // How the daemon ended with the message: in a write that went as the fault says, or with the message whole in
        // the file and no one told, and whether the message is then the thread's.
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

    /// The agent woke while a message waited, both behind the same turn. What the agent has started already comes
    /// first, since the message has yet to reach it: it would only reach the agent in the middle of that turn.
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

    /// A turn the file never heard of could not be told of once the daemon comes back, so an agent that wakes once
    /// the store has closed, as the daemon stops, starts no turn.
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

    /// An agent that panics each time it is asked to wait to wake, and counts the times in `asked`, and replies.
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

    /// An agent that panics as it waits to wake still answers messages, and is not asked to wake again, which would
    /// only panic again, until it has taken a turn.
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

    /// An agent that is always ready to read more between turns, as one whose program writes without pause, and
    /// never wakes, and replies.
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

    /// However much an agent reads between turns, a message that waits is answered.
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

    /// An agent that notes in `given` the message each turn opens with and each message it takes into the turn, which
    /// it takes as soon as it is offered one, and whose turns run until the user interrupts them.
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

    /// A thread on a [`Steered`] agent, its events from before its first message, and the turn that message opened,
    /// once the agent has taken it up.
    async fn steering(store: &Store) -> (Thread, Arc<Mutex<Vec<String>>>, broadcast::Receiver<ThreadEvent>, ItemId) {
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

    /// Waits for the turn that `events` tell of to end, and returns what opened each turn that started meanwhile.
    async fn turn_ends(events: &mut broadcast::Receiver<ThreadEvent>) -> Vec<ItemId> {
        let mut started = Vec::new();
        loop {
            match events.recv().await.unwrap() {
                ThreadEvent::TurnStarted { message, .. } => started.push(message),
                ThreadEvent::TurnCompleted { .. } => return started,
                _ => {}
            }
        }
    }

    /// A message sent into the running turn joins it, in the conversation and in the agent's hands, and is never given
    /// again: no turn of its own answers it, and a daemon that comes back finds it in the conversation, waiting for
    /// nothing. A command, which would replace the turn's task, is not sent into it, and waits for a turn of its own.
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

    /// A waiting message the user edits is given to the agent as edited, and one the user removes is never given, also
    /// to a daemon that comes back; neither reaches a message the agent already has.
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

    /// An agent whose every turn asks once and then notes what the user does, in `heard`, until the user interrupts.
    struct Listening {
        heard: Arc<Mutex<Vec<FromUser>>>,
        /// Whether its turn fails as soon as it hears the interrupt, as one whose program ends when told to stop.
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

    /// Two clients act at once, one answering and one interrupting. Whichever the record has first, the agent hears
    /// first, and it hears nothing the record refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_agent_hears_what_the_user_did_in_the_order_the_record_has_it() {
        answer_and_interrupt_at_once(false).await;
    }

    /// A turn that ends because the agent heard the interrupt ended as interrupted, however soon it ends.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_that_ends_on_hearing_the_interrupt_ends_as_interrupted() {
        answer_and_interrupt_at_once(true).await;
    }

    /// Has two clients act at once, over and over, one answering and one interrupting, for an agent that fails its
    /// turn on hearing the interrupt if `fails_when_interrupted`.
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

    /// An agent whose turn asks permission and then asks one question, and notes what the user does, in `heard`, until
    /// the user interrupts.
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

    /// A question is no request for permission, and the reverse: an answer to questions, a reply to a request, a
    /// reply that does not fit its question, one to a question that does not come next, and a second one to a
    /// question replied to already change nothing, and the agent hears only replies that fit, which complete the
    /// questions. Questions still open when the user interrupts end unreplied, as requests do.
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
        let asked = async |events: &mut broadcast::Receiver<ThreadEvent>| {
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

    /// The user can only mean the turn that was running when the interrupt came. One that names a message still
    /// waiting for the turns before it changes nothing, then or once that message's turn starts, however the turns
    /// before it end.
    #[tokio::test]
    async fn an_interrupt_naming_a_message_that_waits_never_stops_its_turn() {
        // The turn before ends as the interrupt comes, so whether it would carry forward is down to which the
        // thread's task notices first; enough tries make a carried interrupt all but certain to show.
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

    /// An agent whose turn starts a tool call and never ends, and which says when it is dropped, as dropping an
    /// agent ends its program.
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

    /// A thread deleted as its turn runs leaves no agent running for it, and nothing of the turn reaches the file or a
    /// client after: the agent has been dropped by the time it is stopped, the turn's changes end, the file is
    /// gone, and the thread can be neither opened nor deleted again.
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

    /// Git is asked where a thread's folder stands apart from the thread, so its answer can come once the thread is
    /// deleted, and the list, told already that the thread left, must hear nothing more of it.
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

    /// An agent whose program, handed the first message, begins a turn by itself before taking the message up, once
    /// `gate` lets it; that turn and every later one answer at once. It notes what opened each turn it takes in
    /// `opened`, once it has handed the first message over.
    struct Overtaken {
        gate: Arc<tokio::sync::Notify>,
        opened: Opened,
        /// Whether its program has begun a turn by itself that the thread has yet to be told of.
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

    /// A thread on an [`Overtaken`] agent working in `folder`, which began as `origin` says, its gate, and what opened each turn it took, with the
    /// first message sent and handed over, and the thread's events from before that message.
    async fn overtaken(
        store: &Store,
        folder: &str,
        origin: &Origin,
    ) -> (Thread, Arc<tokio::sync::Notify>, Opened, broadcast::Receiver<ThreadEvent>) {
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

    /// A thread deleted once its message has been handed to the agent, before the agent took it up, is deleted as any
    /// other: the agent is stopped, and the file that records the hand-over goes, so that a daemon that comes back
    /// has nothing of it to load.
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

    /// The kinds and texts of the thread's items.
    fn shown(thread: &Thread) -> Vec<(ItemKind, String)> {
        thread.subscribe().unwrap().0.items.into_iter().map(|item| (item.kind, item.text)).collect()
    }

    /// A message's turn opens only once the agent takes the message up. An agent whose program began a turn by itself
    /// first sets the message's turn aside without a trace: the turn the program began shows as its own, and the
    /// message is answered after it, by a turn that opens then.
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

    /// The user may interrupt a message's turn while the message is being handed over, which the message still waiting
    /// shows; the turn is then no longer set aside, and ends as interrupted.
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

    /// A message handed over is the agent's from then on, so a turn set aside as the agent woke first comes back to
    /// the agent though the thread's folder has gone meanwhile: it is never refused as a message not sent.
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

    /// A message handed to the agent by a daemon that then stopped, before the agent took it up, may or may not have
    /// reached the agent, so a daemon that comes back never gives it again, and its turn says so; the next message is
    /// answered as usual. So it is for a thread in a worktree the daemon made, from the commit it started at, whose file
    /// records each, and which a tool reading the file sees as the daemon does.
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

    /// An agent whose every turn says what the next of `said` says the session runs on and the account's limits
    /// stand at, and then replies.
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

    /// Sends `text` and waits for its turn to end.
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

    /// A provider says what the session runs on at every turn, so the file would grow by a line a turn if each were
    /// written; it may say one setting alone, which leaves the other as it was; and a thread opened after a restart
    /// says what it last ran on, before any turn says it again.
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

    /// Limits are the account's, so what one thread's turn hears is shown in every thread of that account, each
    /// window in place of what was heard of it before, whole, and the others kept; of two windows of one name in one
    /// report the more used is kept; and the daemon keeps them in memory alone.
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

    /// A thread that goes, dropped or deleted, stops showing its account's limits as it goes, and the account holds
    /// on to nothing of it, even while something still holds the thread deleted.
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

    /// What a follower of the list has been told at the moment a follower of the thread is woken to hear of a change.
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

    /// What the list holds once `change` is made to the thread of `record`, whose list `listed` follows, at the very
    /// moment the change wakes a follower of the thread: a broadcast wakes those waiting on it inside its send.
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

    /// The list is told of a change to a thread before anyone who follows the thread can hear of it, so a change made
    /// in answer to it, to another thread, never comes before it in the list.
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

    /// The list is told that a thread was deleted before anyone who follows the thread hears that it is gone.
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

    /// A title the user gives while the user's provider writes one stands: what the writing comes to goes nowhere,
    /// and the thread no longer says a title is being written.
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
