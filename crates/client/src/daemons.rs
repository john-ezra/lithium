//! What a client knows of each machine's daemon, and what it owes it: whether the link is up, what the daemon offers,
//! the models its agents list, the group's machines, the Git standing of the folders asked about, the one copy of each
//! thread followed, what was asked and awaits its answer, and what was sent that the daemon has yet to show it took.
//! Everything sent to a daemon goes through here. Whenever its [`crate::inbox::Waker`] wakes the app, the app takes
//! what was heard through [`Daemons::notice`], on its own thread, which applies it and says what changed. A reply that
//! says where its change took effect is held until the copy has folded that change in, so that what it answers is
//! never told before the copy shows it.

use crate::change::ThreadChange;
use crate::chooser;
use crate::client::NewThreadState;
use crate::command_lists::CommandLists;
use crate::comments::{self, Comment, MessageContext};
use crate::group::{self, GroupKey, Grouping};
use crate::inbox::Inbox;
use crate::link::{Disconnected, Heard, MachinesReply, Outage, Transport, next_request};
use crate::listing::DraftId;
use crate::machine::{FolderAt, Machine, Machines, ProjectAt, ThreadAt};
use crate::message_box::attach::upload_label;
use crate::models::Catalog;
use crate::new_thread::{self, NewThread};
use crate::response::{self, Response};
use crate::revision::Revision;
use crate::schedules::Schedules;
use crate::settings::adding;
use crate::thread_list::{ListCopy, Listings, Places};
use crate::unsent::{self, Draft, DraftOf, Edit, EditEnd, EditTakenUp, Parked, Start, StartChoice, Unsent, above};
use lithium_protocol::machines::{MachineAccess, MachinesRequest, ReachableBy};
use lithium_protocol::{
    Account, BranchList, Call, ClientLine, ClientMessage, CommandList, DaemonLine, Defaults, Failure, Favorites,
    GitStanding, ItemId, ModelList, Project, ProjectId, ProjectRepository, ProxyConnection, ProxyRouting,
    RememberedChoice, Replied, RequestId, RuntimeMode, ScheduledTask, Selection, SendId, Thread, ThreadEvent, ThreadId,
    Upload, WORKFLOW_AGENT, Writer, request,
};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;
use streams::Following;
pub(crate) use streams::Reading;

mod outlines;
mod sending;
mod shown;
mod streams;
mod threads;
mod untaken;
mod workspace;

pub use lithium_protocol::MachinesListed;
use outlines::Outlined;
pub(crate) use outlines::{Under, under};
pub use shown::{Page, Shown};
pub(crate) use untaken::Untaken;

pub struct Daemons {
    /// Borrowed only while it sends, so that a view reading the session can send through it.
    transport: RefCell<Box<dyn Transport>>,
    inbox: Inbox,
    each: HashMap<Machine, Daemon>,
    offers: Offers,
    models: Catalog,
    /// As each daemon last listed them, by folder and agent.
    commands: CommandLists,
    machines: Machines,
    /// Of each machine's current connection, which alone replies to them, by the id each reply carries. Borrowed only
    /// while asking, so that a view reading the session can ask through it.
    asked: RefCell<HashMap<Machine, HashMap<RequestId, Asked>>>,
    /// Of each machine's current connection, which alone carries them, by the request that opened each.
    streams: RefCell<HashMap<Machine, HashMap<RequestId, Following>>>,
    unsent: Unsent,
    refused_actions: HashMap<DraftOf, String>,
    grouping: Grouping,
    list: ListCopy,
    /// The group's own copy, distinct from the direct workspaces that can take precedence on screen.
    listings: Listings,
    pub(crate) schedules: Schedules,
    /// What happened as the messages taken were folded in that the copy cannot say, told before anything more is
    /// taken.
    told: VecDeque<Notice>,
    /// The reason the daemon gave for not making the new thread last started.
    start_refused: Option<String>,
    /// Each machine that left the group, whose dropped link is told before anything more.
    went: VecDeque<Gone>,
    reachability: Option<Reachability>,
    machines_listed: Option<MachinesListed>,
    /// Each machine an update is being installed on, by the request that asked for it, until that is answered.
    updating: HashMap<Ticket, Machine>,
    /// Of the group's listing and of the reachability, each moving with every telling.
    group_told: (Revision, Revision),
    configuration_revision: Revision,
    /// Of every machine's Git heads and branches.
    git_revision: Revision,
    shown: Shown,
    /// What was shown, and the revision, as the library last followed it.
    followed: Option<(Shown, Revision)>,
    /// Rises with everything heard but a terminal's output.
    revision: Revision,
}

#[derive(Default)]
struct Daemon {
    down: Option<Disconnected>,
    heads: HashMap<String, GitStanding>,
    branches: HashMap<String, BranchList>,
    /// Each thread the app needs followed, by what is held of it and the current connection's stream of it.
    threads: HashMap<ThreadId, Followed>,
    /// Of each thread at work under one shown, whose conversation the app need not have.
    outlines: HashMap<ThreadId, Outlined>,
    /// The current connection's stream of the workspace.
    workspace: Cell<Option<RequestId>>,
    resume: Option<workspace::Resume>,
    /// The current connection's stream of the scheduled tasks, where they are followed.
    schedules: Option<RequestId>,
    /// Until a side chat opens, its first message has no thread to hold it under in `submitted`.
    side_chats: HashMap<RequestId, SideChat>,
    /// In the order sent, each settled once the thread holds its `send_id`. Until then this is the only record of them.
    submitted: HashMap<ThreadId, Vec<SubmittedMessage>>,
    /// Each message its thread took whose files are still following it, as [`sending`] says, until the daemon keeps
    /// them.
    following: HashMap<ThreadId, Vec<SubmittedMessage>>,
    /// How many pieces of those files the current connection has yet to answer.
    pieces: usize,
    /// Carried by each message sent from the thread's page until the daemon takes one that carried it.
    chosen: HashMap<ThreadId, Choice>,
    /// Of each thread followed when the link dropped that the daemon did not open again, until the app lets it go.
    not_reopened: HashMap<ThreadId, NotReopened>,
    /// The reason the daemon last gave for not stopping each task.
    not_stopped: HashMap<(ThreadId, u32), String>,
    /// The reason the daemon gave for not keeping each message, including commands.
    not_kept: HashMap<(ThreadId, SendId), String>,
    /// Why the daemon last did not edit or remove each message waiting.
    not_changed: HashMap<(ThreadId, ItemId), NotChanged>,
}

/// The settings the message box shows, including whether the next message needs a new turn to use them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NextMessage {
    pub agent: Option<String>,
    pub selection: Option<Selection>,
    pub changes_settings: bool,
}

/// Send now acts on the edited message or the oldest one the agent has yet to read. Never skip ahead to a message with
/// matching settings.
pub(crate) fn send_now_request(thread: &Thread, edited: Option<ItemId>) -> Option<request::SendNow> {
    let turn = thread.running_turn?;
    let unread = |id| thread.users_waiting(id) || thread.waits_to_be_read(id);
    let waiting =
        thread.waiting.iter().find(|waiting| edited.is_none_or(|id| waiting.id == id) && unread(waiting.id))?;
    // One the turn's agent holds already fitted the turn when it was given, and is only read sooner.
    let takes = thread.waits_to_be_read(waiting.id) || thread.can_steer(waiting);
    takes.then_some(request::SendNow { thread: thread.id, item: waiting.id, turn })
}

/// What a thread's next message is to run on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    /// `None`, only as an app before providers could be switched left it, is the one the thread is on.
    pub(crate) agent: Option<String>,
    pub(crate) selection: Selection,
}

/// A thread the app needs followed whole: one it shows, or one something sent or typed for holds open.
#[derive(Default)]
struct Followed {
    /// `None` until its stream first sends it. Kept while the link is down, so that the next connection is asked for it
    /// again.
    copy: Option<ThreadCopy>,
    /// The current connection's stream of it. Nothing about the thread is sent until its stream has sent the thread,
    /// as a daemon that came back on other state may have another conversation under the same number.
    stream: Option<ThreadStream>,
}

#[derive(Clone, Copy)]
struct ThreadStream {
    request: RequestId,
    /// Whether it has sent the thread, after which the copy folds in what it says.
    opened: bool,
}

/// What the daemon did not do to a message waiting, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotChanged {
    /// The edit is back in the thread's box.
    Edit(String),
    Removal(String),
}

/// This machine's access, how a machine pairs with it, and where its daemon listens. `by` is `None` where it was never
/// set and the daemon was started with no place to listen.
#[derive(Clone, Debug, PartialEq)]
pub struct Reachability {
    pub needs_access: bool,
    pub access: MachineAccess,
    pub by: Option<ReachableBy>,
    pub lan: Option<bool>,
    pub listening: Vec<SocketAddr>,
}

/// Why the daemon did not open again a thread followed when the link dropped.
#[derive(Clone, Debug)]
pub enum NotReopened {
    Refused(String),
    /// What it holds under the thread's number is this other conversation, which is left once the app lets the thread
    /// go.
    Another(Box<Thread>),
}

impl Daemon {
    fn copy(&self, id: ThreadId) -> Option<&ThreadCopy> {
        self.threads.get(&id)?.copy.as_ref()
    }

    /// Each thread a copy is held of.
    fn held(&self) -> impl Iterator<Item = ThreadId> + '_ {
        self.threads.iter().filter(|(_, followed)| followed.copy.is_some()).map(|(id, _)| *id)
    }

    /// The stream the thread's copy folds in, once it has sent the thread.
    fn following(&self, id: ThreadId) -> Option<RequestId> {
        let stream = self.threads.get(&id)?.stream?;
        stream.opened.then_some(stream.request)
    }

    /// A choice carried by a message the daemon took is from then what the thread runs on, so it is no longer held
    /// here.
    fn settle(&mut self, thread: ThreadId, holds: impl Fn(SendId) -> bool) {
        let Some(submitted) = self.submitted.get_mut(&thread) else { return };
        let chosen = self.chosen.get(&thread);
        let (taken, untaken) = std::mem::take(submitted).into_iter().partition(|sent| holds(sent.send_id));
        *submitted = untaken;
        let taken: Vec<SubmittedMessage> = taken;
        if chosen.is_some() && taken.iter().any(|taken| taken.choice().as_ref() == chosen) {
            self.chosen.remove(&thread);
        }
        self.follow_taken(thread, taken);
    }
}

/// Why a message or a new thread was not sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotSent {
    /// The system gave nothing random to name it by. `reason` is in the system's own words.
    Unnamed { reason: String },
    /// The link to the machine's daemon is down.
    Down,
}

impl From<io::Error> for NotSent {
    fn from(error: io::Error) -> Self {
        Self::Unnamed { reason: error.to_string() }
    }
}

impl fmt::Display for NotSent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unnamed { reason } => formatter.write_str(reason),
            Self::Down => formatter.write_str("the daemon cannot be reached"),
        }
    }
}

impl std::error::Error for NotSent {}

/// Names one asking of a machine's daemon, so that whoever asked can tell its answer from every other. It holds the
/// id the request and its every answer carry, which orders them as asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ticket {
    request: u64,
    machine: Machine,
    /// Asked on a connection of its own, which ends with its answer.
    apart: bool,
}

impl Ticket {
    fn of(machine: Machine, request: RequestId) -> Self {
        Self { request: request.0, machine, apart: false }
    }

    /// Of the group, asked of this machine's daemon.
    fn apart(request: RequestId) -> Self {
        Self { request: request.0, machine: Machine::HERE, apart: true }
    }

    /// Whose daemon was asked; of the group, this machine's.
    pub fn machine(self) -> Machine {
        self.machine
    }

    /// The link whose drop ends the asking unanswered. The group's has none: each is asked on a connection of its own,
    /// and a connection that fails is its answer.
    pub fn link(self) -> Option<Machine> {
        (!self.apart).then_some(self.machine)
    }
}

/// A request still to be replied to.
struct Asked {
    awaited: Awaited,
    /// Whether what it comes to is told under its ticket, and its ticket among those unanswered if the connection ends
    /// first.
    told: bool,
    /// Its reply, held until the copy has folded in every change it names.
    held: Option<Replied>,
}

impl Asked {
    fn new(awaited: Awaited, told: bool) -> Self {
        Self { awaited, told, held: None }
    }
}

/// Folds a call's reply into the copy, and says what to tell of it under the call's ticket.
type Reader = Box<dyn FnOnce(&mut Daemons, Ticket, Replied) -> Option<Response>>;

/// What a request is awaited for.
enum Awaited {
    /// The reply to a call, which the reader reads.
    Call(Reader),
    /// Keep the user's words until the daemon confirms the change, even if the link drops first.
    EditWaiting {
        thread: ThreadId,
        item: ItemId,
        typed: String,
    },
    /// A switch of the folder, answered by where the folder then stands.
    Switch {
        folder: String,
        /// The branch it moves to: of a remote branch, the local one it takes, as the branch list held said when asked.
        to: String,
    },
    /// The page asks again only once this is replied to.
    Head(String),
    Branches(String),
    Models(String),
    /// The thread shows as rewinding until this is replied to.
    Rewind(ThreadId),
    /// The project shows as being removed until this is replied to.
    Removing(ProjectId),
}

/// The one copy of a thread followed, with every event the daemon sends of it folded in once. Clones share it, so a
/// view that holds one reads the thread as the daemon last told it.
#[derive(Clone, Debug)]
pub struct ThreadCopy(Rc<RefCell<ThreadSnapshot>>);

/// A thread's copy as it stood, with the part of the thread each of its latest changes touched, which nothing heard
/// later changes.
#[derive(Clone, Debug)]
pub struct ThreadSnapshot {
    thread: Arc<Thread>,
    revision: Revision,
    /// Where the copy was last replaced whole, which no hint reaches back past.
    whole: Revision,
    /// Of each change since, the part of the thread it touched, the oldest let go first past [`HINTS`].
    hints: VecDeque<(Revision, ThreadChange)>,
}

/// The most changes a view is told the parts of. A view draws again once per event, so it falls this far behind only
/// where it did not show, and then it draws whole.
const HINTS: usize = 256;

/// What changed of a thread's copy since a view last drew from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Since {
    Nothing,
    /// The part of the thread each change touched, oldest first, so that a view draws only those again. A hint
    /// saves drawing and never says more: everything is read from the copy.
    Hints(Vec<ThreadChange>),
    /// The copy was replaced whole, or changed more than the hints reach: drawn again whole.
    Afresh,
}

impl ThreadSnapshot {
    /// The thread as it stood.
    pub fn thread(&self) -> Arc<Thread> {
        self.thread.clone()
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Of a view that last drew from the copy at `drawn`.
    pub fn since(&self, drawn: Revision) -> Since {
        if drawn == self.revision {
            return Since::Nothing;
        }
        let reached = self.hints.front().map_or(self.revision, |(oldest, _)| *oldest);
        if drawn > self.revision || drawn < self.whole || drawn.next() < reached {
            return Since::Afresh;
        }
        Since::Hints(self.hints.iter().filter(|(at, _)| *at > drawn).map(|(_, hint)| *hint).collect())
    }
}

impl ThreadCopy {
    fn new(thread: Thread) -> Self {
        let held = ThreadSnapshot {
            thread: Arc::new(thread),
            revision: Revision::default(),
            whole: Revision::default(),
            hints: VecDeque::new(),
        };
        Self(Rc::new(RefCell::new(held)))
    }

    /// The thread as it stands, which no later event changes. An event folded in while a snapshot is still held
    /// copies the thread, so one is read and let go rather than kept.
    pub fn read(&self) -> Arc<Thread> {
        self.0.borrow().thread.clone()
    }

    pub fn revision(&self) -> Revision {
        self.0.borrow().revision
    }

    /// Of a view that last drew from the copy at `drawn`.
    pub fn since(&self, drawn: Revision) -> Since {
        self.0.borrow().since(drawn)
    }

    /// The copy as it stands, with its hints, which no later event changes.
    pub fn snapshot(&self) -> ThreadSnapshot {
        self.0.borrow().clone()
    }

    /// Whether both are the one copy, and not one that replaced the other.
    pub(crate) fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    fn apply(&self, event: &ThreadEvent) {
        let mut held = self.0.borrow_mut();
        let hint = ThreadChange::of(event, &held.thread);
        Arc::make_mut(&mut held.thread).apply(event);
        held.revision.bump();
        let at = held.revision;
        if held.hints.len() == HINTS {
            held.hints.pop_front();
        }
        held.hints.push_back((at, hint));
    }

    fn replace(&self, thread: &Thread) {
        let mut held = self.0.borrow_mut();
        Arc::make_mut(&mut held.thread).clone_from(thread);
        held.revision.bump();
        held.whole = held.revision;
        held.hints.clear();
    }
}

/// What a connection that ended leaves.
pub struct DroppedConnection {
    /// What the app asked that will not be answered, in the order asked.
    pub unanswered: Vec<Ticket>,
    /// Where no connection is to come, the threads whose drafts now hold again what the daemon had yet to show it
    /// took, in order of number.
    pub given_back: Vec<ThreadId>,
    /// Where no connection is to come, the new thread's start, whose first message is back in the new thread's box.
    pub start_given_back: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct SideChat {
    parent: ThreadId,
    /// Names the chat itself. Its first message has a separate id.
    send_id: SendId,
    first: SubmittedMessage,
    /// After an update there is no app waiting on the original ticket to report a refusal.
    #[serde(skip)]
    resuming: bool,
}

/// Sent again under the same `send_id` to each new connection until the daemon shows it took it; the daemon drops a
/// repeat.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SubmittedMessage {
    pub send_id: SendId,
    /// As typed, without its contexts.
    pub text: String,
    pub files: Vec<Upload>,
    pub contexts: Vec<MessageContext>,
    /// The one `selection` is a choice of.
    #[serde(default)]
    pub agent: Option<String>,
    pub selection: Option<Selection>,
    /// Joins this turn if it still runs, and else waits for its own.
    pub steer: Option<ItemId>,
    /// An action has its own input to recover on refusal.
    #[serde(skip)]
    command: bool,
    /// To the current connection.
    #[serde(skip)]
    pub handed: bool,
    /// Those of `files` that follow the message, where the daemon it was handed to takes them so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    following: Vec<sending::Follows>,
}

/// A message sent that the daemon has yet to show it took, as a conversation shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnItsWay {
    pub send_id: SendId,
    pub text: String,
    /// What goes with it, a line each.
    pub carried: Vec<String>,
    /// It asks for a compaction, which the activity line speaks for.
    pub compacts: bool,
}

impl SubmittedMessage {
    fn choice(&self) -> Option<Choice> {
        Some(Choice { agent: self.agent.clone(), selection: self.selection.clone()? })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DaemonOffer {
    /// The first is the one a new thread starts on where nothing else says which.
    pub agent_names: Vec<String>,
    pub choosing: Vec<String>,
    pub remembered: BTreeMap<String, RememberedChoice>,
    pub last_agent: Option<String>,
    pub default_mode: RuntimeMode,
    /// As [`Workspace::agents_start_fast`](lithium_protocol::Workspace::agents_start_fast).
    pub agents_start_fast: bool,
    /// As [`Workspace::keep_awake`](lithium_protocol::Workspace::keep_awake).
    pub keep_awake: Option<bool>,
    pub remove_worktrees_on_archive: Option<bool>,
    pub accounts: Vec<Account>,
    /// The proxy connections the machine keeps, each with what it last read of the accounts its proxy pools.
    pub proxies: Vec<ProxyConnection>,
    pub writer: Option<WriterOffer>,
    /// Threads without a project are known by starting in it.
    pub scratch: Option<String>,
}

/// The writer the daemon uses, and the agents it offers to write with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriterOffer {
    /// No override means a light model from each conversation's provider.
    pub writer: Option<Writer>,
    pub writers: Vec<String>,
}

impl WriterOffer {
    /// Only a fixed, available writer needs its model list.
    pub fn agent(&self) -> Option<&str> {
        let writer = self.writer.as_ref()?;
        self.writers.contains(&writer.agent).then_some(&writer.agent)
    }
}

/// What the user knows [`WORKFLOW_AGENT`] by.
pub(crate) const WORKFLOW: &str = "Workflow";

impl DaemonOffer {
    /// Whether its daemon runs `agent`: one of its providers or, as the built-in test agent, one that takes the user's
    /// choice.
    pub fn runs(&self, agent: &str) -> bool {
        self.agent_names.iter().chain(&self.choosing).any(|name| name == agent)
    }

    pub fn name_of(&self, agent: &str) -> String {
        if agent == WORKFLOW_AGENT {
            return WORKFLOW.to_owned();
        }
        let Some(account) = self.accounts.iter().find(|account| account.id == agent) else {
            return Account::label_from_id(agent).unwrap_or(agent).to_owned();
        };
        self.account_name(account)
    }

    /// A required connection changes where messages go, even on an existing thread that keeps its own login.
    fn account_name(&self, account: &Account) -> String {
        if let Some(proxy) = self.proxies.iter().find(|proxy| proxy.routing == ProxyRouting::Required)
            && account.through.as_ref() != Some(&proxy.id)
            && self
                .accounts
                .iter()
                .any(|other| other.provider == account.provider && other.through.as_ref() == Some(&proxy.id))
        {
            return format!("{} via {}", account.name, proxy.name);
        }
        account.name.clone()
    }

    /// Disabled accounts and switched-off connections still have an entry on their machine.
    pub(crate) fn removed(&self, agent: &str) -> Option<&'static str> {
        let name = Account::label_from_id(agent)?;
        (!self.accounts.is_empty() && !self.accounts.iter().any(|account| account.id == agent)).then_some(name)
    }

    /// The entry the agent's models are starred under, as [`Favorites`] tells entries: the provider for its first
    /// account, and otherwise the provider with the user's name for the entry, which for one that runs through a
    /// connection is the connection's. The agent itself where it has no account listed.
    pub fn starred_under(&self, agent: &str) -> String {
        let Some(account) = self.accounts.iter().find(|account| account.id == agent) else {
            return agent.to_owned();
        };
        if account.is_first() {
            return account.provider.clone();
        }
        let connection = account.through.as_ref().and_then(|id| self.proxies.iter().find(|proxy| proxy.id == *id));
        Favorites::named(&account.provider, connection.map_or(&account.name, |connection| &connection.name))
    }

    /// `own` is included so that the built-in test agent is offered only where it was asked for.
    pub fn offered_to_choose(&self, own: Option<&str>) -> Vec<String> {
        let offered =
            |agent: &&String| Some(agent.as_str()) == own || self.accounts.iter().any(|account| account.id == **agent);
        self.choosing.iter().filter(offered).cloned().collect()
    }

    /// As [`Self::offered_to_choose`], for a thread yet to start, which may run a workflow instead of an agent.
    pub fn offered_to_start(&self, own: Option<&str>) -> Vec<String> {
        let mut offered = self.offered_to_choose(own);
        if self.runs_workflows() && !offered.iter().any(|agent| agent == WORKFLOW_AGENT) {
            offered.push(WORKFLOW_AGENT.to_owned());
        }
        offered
    }

    pub fn runs_workflows(&self) -> bool {
        self.choosing.iter().any(|agent| agent == WORKFLOW_AGENT)
    }

    /// Whether its daemon is from before workflows. One yet to list what it offers names no agents either.
    pub fn lacks_workflows(&self) -> bool {
        !self.choosing.is_empty() && !self.runs_workflows()
    }

    pub fn names(&self) -> BTreeMap<String, String> {
        let accounts = self.accounts.iter().map(|account| (account.id.clone(), self.account_name(account)));
        accounts.chain([(WORKFLOW_AGENT.to_owned(), WORKFLOW.to_owned())]).collect()
    }
}

/// What each machine's daemon offers. Clones share it, so a view that holds one reads what the daemon last said.
#[derive(Clone, Debug, Default)]
pub struct Offers(Rc<RefCell<HeldOffers>>);

#[derive(Debug, Default)]
struct HeldOffers {
    of: HashMap<Machine, DaemonOffer>,
    revision: Revision,
}

impl Offers {
    /// `None` until anything is known of the machine's daemon.
    pub fn of(&self, machine: Machine) -> Option<DaemonOffer> {
        self.0.borrow().of.get(&machine).cloned()
    }

    /// Of the machine's daemon, as it last listed them.
    pub fn accounts(&self, machine: Machine) -> Vec<Account> {
        self.0.borrow().of.get(&machine).map(|offer| offer.accounts.clone()).unwrap_or_default()
    }

    /// The proxy connections the machine's daemon keeps, as it last listed them.
    pub fn proxies(&self, machine: Machine) -> Vec<ProxyConnection> {
        self.0.borrow().of.get(&machine).map(|offer| offer.proxies.clone()).unwrap_or_default()
    }

    /// Whether `folder` is the machine's daemon's scratch folder, the project of threads without one.
    pub fn is_scratch(&self, machine: Machine, folder: &str) -> bool {
        self.0.borrow().of.get(&machine).is_some_and(|offer| offer.scratch.as_deref() == Some(folder))
    }

    /// Whether the machine's daemon lets the user choose the agent's model and settings.
    pub fn chooses(&self, machine: Machine, agent: &str) -> bool {
        self.0.borrow().of.get(&machine).is_some_and(|offer| offer.choosing.iter().any(|chooses| chooses == agent))
    }

    /// Whether `folder` is the one the machine's daemon keeps threads without a project in.
    pub(crate) fn scratch_is(&self, machine: Machine, folder: &str) -> bool {
        self.0.borrow().of.get(&machine).and_then(|offer| offer.scratch.as_deref()) == Some(folder)
    }

    pub fn revision(&self) -> Revision {
        self.0.borrow().revision
    }

    /// Of every machine known, as it stands.
    pub(crate) fn every(&self) -> HashMap<Machine, DaemonOffer> {
        self.0.borrow().of.clone()
    }

    fn forget(&self, machine: Machine) {
        let mut held = self.0.borrow_mut();
        held.of.remove(&machine);
        held.revision.bump();
    }

    /// Known from here, with nothing offered until its daemon says.
    fn know(&self, machine: Machine) {
        let held = &mut *self.0.borrow_mut();
        if let Entry::Vacant(unknown) = held.of.entry(machine) {
            unknown.insert(DaemonOffer::default());
            held.revision.bump();
        }
    }

    fn change<T>(&self, machine: Machine, change: impl FnOnce(&mut DaemonOffer) -> T) -> T {
        let mut held = self.0.borrow_mut();
        held.revision.bump();
        change(held.of.entry(machine).or_default())
    }
}

impl Drop for Daemons {
    fn drop(&mut self) {
        self.inbox.close();
    }
}

/// A machine that went from the group.
struct Gone {
    machine: Machine,
    disconnected: Disconnected,
    dropped: DroppedConnection,
}

/// What was heard, applied.
pub enum Notice {
    /// A different copy of this interface was installed from outside this window.
    InterfaceUpdated,
    /// What the daemon answered to the command that gave out `ticket`.
    Response { ticket: Ticket, response: Response },
    /// Whatever the connection was asked or sent and had yet to answer or take is in `dropped`.
    Dropped { machine: Machine, disconnected: Disconnected, dropped: DroppedConnection },
    /// The new connection has been asked for its workspace, and for each thread followed.
    Reconnected(Machine),
    /// A thread followed when the link dropped, followed again on the new connection, its copy the daemon's.
    Reopened(ThreadAt),
    /// The new thread last started was made, and is held and followed, with its first message handed to it.
    Started(ThreadAt),
    /// The daemon would not make the new thread last started, for [`Daemons::start_refused`], and its first message
    /// is back in the new thread's box.
    NotStarted,
    /// A thread followed when the link dropped that the daemon did not open again, for [`Daemons::not_reopened`].
    NotReopened(ThreadAt),
    /// The daemon did not stop the thread's task, for [`Daemons::not_stopped`].
    NotStopped { at: ThreadAt, task: u32 },
    /// The daemon refused this send, for [`Daemons::not_kept`].
    NotKept { at: ThreadAt, send_id: SendId },
    /// The daemon did not edit or remove the message waiting, for [`Daemons::not_changed`]. An edit not made is back in
    /// the thread's box.
    NotChanged { at: ThreadAt, item: ItemId },
    /// The daemon did not take up the thread's failed run again.
    NotResumed { at: ThreadAt, reason: String },
    /// The daemon no longer has the thread, which was deleted or lost. Its copy is held until the app lets it go.
    Gone(ThreadAt),
    /// The machine left the group. Its link was dropped, as the [`Notice::Dropped`] before told, and is not dialed
    /// again; it is known, by its name too, until [`Daemons::forget`].
    Went(Machine),
}

impl Daemons {
    /// `inbox` is the one `transport` tells what it hears.
    /// Each machine whose link is already up is followed from here.
    pub fn new(transport: Box<dyn Transport>, inbox: Inbox, machines: Machines) -> Self {
        let offers = Offers::default();
        let mut daemons = Self {
            transport: RefCell::new(transport),
            inbox,
            each: HashMap::new(),
            grouping: Grouping::new(offers.clone()),
            models: Catalog::new(offers.clone()),
            offers,
            commands: CommandLists::default(),
            machines,
            asked: RefCell::default(),
            streams: RefCell::default(),
            unsent: Unsent::default(),
            refused_actions: HashMap::new(),
            list: ListCopy::default(),
            listings: Listings::default(),
            schedules: Schedules::default(),
            told: VecDeque::new(),
            start_refused: None,
            went: VecDeque::new(),
            reachability: None,
            machines_listed: None,
            updating: HashMap::new(),
            group_told: Default::default(),
            configuration_revision: Revision::default(),
            git_revision: Revision::default(),
            shown: Shown::default(),
            followed: None,
            revision: Revision::default(),
        };
        for machine in daemons.machines.all() {
            daemons.register(machine);
        }
        daemons
    }

    fn register(&mut self, machine: Machine) {
        self.each.entry(machine).or_default();
        if self.transport.get_mut().carries(machine) {
            self.follow_workspace(machine);
        }
    }

    /// A member known from the group whose workspace has never been requested.
    pub fn dormant(&self, machine: Machine) -> bool {
        machine != Machine::HERE
            && self.each.contains_key(&machine)
            && self.up(machine)
            && !self.transport.borrow().carries(machine)
    }

    /// Request live workspace data without sending any other command.
    pub fn connect(&self, machine: Machine) {
        if self.dormant(machine) {
            self.transport.borrow_mut().link(machine, &self.machines.name(machine));
            self.follow_workspace(machine);
        }
    }

    /// The app is in front again after the system held it still, which can break a link without a word of it: each
    /// link checks now, rather than at its next keepalive, and one waiting to try again tries at once.
    pub fn woke(&self) {
        self.transport.borrow_mut().woke();
    }

    /// Whether the message was handed to the link, which it is not while the link is down.
    pub(crate) fn send(&self, machine: Machine, message: impl Into<ClientMessage>) -> bool {
        self.sent(machine, message.into()).is_some()
    }

    /// The id its reply or every answer to it carries, once handed to the link.
    fn sent(&self, machine: Machine, message: ClientMessage) -> Option<RequestId> {
        if !self.machines.permits(machine) {
            return None;
        }
        self.connect(machine);
        let id = next_request();
        self.transport.borrow_mut().send(machine, ClientLine { id, message }).then_some(id)
    }

    /// A view that draws from more than one part with its own revision draws again when this moves. Terminal output and
    /// browser frames never change it because the library keeps neither.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// The oldest thing heard that waits, applied, or `None` once what waited at the first call since the last `None`
    /// is all taken; anything heard after that first call wakes the app again. What is heard is judged by what `shown`
    /// says the app shows as it is taken, which a notice before it may have changed: a connection that came back is
    /// asked for the thread the page shows first, and a box on screen takes what its thread took. What the library
    /// follows waits for [`Daemons::show`], since what is told may show another thread.
    pub fn notice(&mut self, shown: &Shown) -> Option<Notice> {
        if self.shown != *shown {
            self.shown = shown.clone();
        }
        let notice = self.take();
        let output = matches!(&notice, Some(Notice::Response { response, .. }) if response.is_output());
        if notice.is_some() && !output {
            self.revision.bump();
        }
        notice
    }

    fn take(&mut self) -> Option<Notice> {
        loop {
            if let Some(Gone { machine, disconnected, dropped }) = self.went.pop_front() {
                return Some(Notice::Dropped { machine, disconnected, dropped });
            }
            if let Some(notice) = self.told.pop_front() {
                return Some(notice);
            }
            if let Some(notice) = self.release() {
                return Some(notice);
            }
            let (machine, heard) = self.inbox.take()?;
            // Heard of a link that ended as its machine was forgotten.
            if !self.machines.has(machine) || !self.machines.permits(machine) {
                continue;
            }
            return Some(match heard {
                Heard::Said(line) => match self.said(machine, *line) {
                    Some(notice) => notice,
                    None => {
                        self.revision.bump();
                        continue;
                    }
                },
                Heard::Dropped(disconnected) => {
                    let dropped = self.disconnected(machine, disconnected.clone());
                    Notice::Dropped { machine, disconnected, dropped }
                }
                Heard::Reconnected => {
                    self.reconnected(machine);
                    Notice::Reconnected(machine)
                }
                Heard::Machines(MachinesReply { request, answer }) => {
                    let ticket = Ticket::apart(RequestId(request));
                    self.updating.remove(&ticket);
                    Notice::Response { ticket, response: response::machines::read(answer) }
                }
            });
        }
    }

    /// Of a call, the ticket its reply is told under, as `read` reads it, once handed to the link. If the connection
    /// ends first, the ticket is among those [`DroppedConnection`] says go unanswered.
    pub(crate) fn call<C: Call + 'static>(
        &self,
        machine: Machine,
        asked: C,
        read: impl FnOnce(&mut Daemons, Ticket, Result<C::Reply, Failure>) -> Option<Response> + 'static,
    ) -> Result<Ticket, NotSent> {
        self.calling(machine, asked, true, read)
    }

    /// As [`Self::call`], of one whose reply `fold` only folds into the copy, telling what it changed.
    pub(crate) fn call_quietly<C: Call + 'static>(
        &self,
        machine: Machine,
        asked: C,
        fold: impl FnOnce(&mut Daemons, Ticket, Result<C::Reply, Failure>) + 'static,
    ) -> Result<Ticket, NotSent> {
        self.calling(machine, asked, false, |daemons, ticket, reply| {
            fold(daemons, ticket, reply);
            None
        })
    }

    fn calling<C: Call + 'static>(
        &self,
        machine: Machine,
        asked: C,
        told: bool,
        read: impl FnOnce(&mut Daemons, Ticket, Result<C::Reply, Failure>) -> Option<Response> + 'static,
    ) -> Result<Ticket, NotSent> {
        let reader: Reader =
            Box::new(move |daemons, ticket, replied| read(daemons, ticket, replied.read::<C::Reply>()));
        let request = self.awaiting(machine, asked.into(), Asked::new(Awaited::Call(reader), told));
        request.map(|request| Ticket::of(machine, request)).ok_or(NotSent::Down)
    }

    /// Applied, and told as a [`Response`] where it replies to a request or carries a stream whose ticket is read.
    /// Anything else is told only by what it changed of the copy, which the app reads, or as a notice of what the copy
    /// cannot say.
    fn said(&mut self, machine: Machine, line: DaemonLine) -> Option<Notice> {
        let (request, response) = match line {
            // The library awaits the reply of each request whose reply says anything, and no other.
            DaemonLine::Reply(replied) => {
                let request = replied.request;
                let response = match self.answered(machine, request) {
                    Some(mut asked) if !self.reached(machine, &replied.at) => {
                        asked.held = Some(replied);
                        self.asked.get_mut().entry(machine).or_default().insert(request, asked);
                        return None;
                    }
                    Some(Asked { awaited, told, .. }) => {
                        self.replied(Ticket::of(machine, request), awaited, replied).filter(|_| told)
                    }
                    None => self.stream_replied(machine, replied),
                };
                (request, response)
            }
            DaemonLine::Stream { stream, line } => (stream, self.streamed(machine, stream, &line)),
        };
        Some(Notice::Response { ticket: Ticket::of(machine, request), response: response? })
    }

    /// The first reply held, in the order asked, that the copy has caught up with, applied.
    fn release(&mut self) -> Option<Notice> {
        loop {
            let reached = {
                let asked = self.asked.borrow();
                let held = asked.iter().flat_map(|(machine, asked)| {
                    asked.iter().filter_map(|(request, asked)| Some((*machine, *request, &asked.held.as_ref()?.at)))
                });
                held.filter(|(machine, _, at)| self.reached(*machine, at))
                    .map(|(machine, request, _)| (machine, request))
                    .min_by_key(|(_, request)| *request)
            };
            let (machine, request) = reached?;
            let Some(Asked { awaited, told, held: Some(replied) }) = self.answered(machine, request) else { continue };
            let ticket = Ticket::of(machine, request);
            if let Some(response) = self.replied(ticket, awaited, replied).filter(|_| told) {
                return Some(Notice::Response { ticket, response });
            }
        }
    }

    /// What the reply folds into the copy, and what is told of it.
    fn replied(&mut self, ticket: Ticket, awaited: Awaited, replied: Replied) -> Option<Response> {
        let machine = ticket.machine;
        match awaited {
            Awaited::Call(read) => read(self, ticket, replied),
            Awaited::EditWaiting { thread, item, typed } => {
                self.edit_answered(ThreadAt::new(machine, thread), item, typed, Some(replied));
                None
            }
            Awaited::Head(folder) => {
                let standing: GitStanding = replied.read().ok()?;
                let daemon = self.daemon(machine);
                let said = matches!(standing, GitStanding::At(_));
                let before = daemon.heads.insert(folder.clone(), standing);
                // A list refused while Git could not say where the folder stands, as with none installed, is asked for
                // again now that it can.
                let refused = matches!(daemon.branches.get(&folder), Some(BranchList::Unsaid { .. }));
                if said && refused && !matches!(before, Some(GitStanding::At(_))) {
                    daemon.branches.remove(&folder);
                }
                self.git_revision.bump();
                None
            }
            Awaited::Branches(folder) => {
                // A refusal is kept as the list, so that nothing asks for it again on its own: the branch list asks as
                // it opens.
                let listed = replied.read().unwrap_or_else(|refused| BranchList::Unsaid { reason: refused.message });
                self.daemon(machine).branches.insert(folder, listed);
                self.git_revision.bump();
                None
            }
            Awaited::Models(agent) => {
                match replied.read::<ModelList>() {
                    Ok(models) => self.listed_models(machine, agent, models),
                    // Kept as the list, so that nothing asks for it again on its own: the chooser asks as it opens.
                    Err(refused) => {
                        self.listed_models(machine, agent, ModelList::Unavailable { reason: refused.message })
                    }
                }
                None
            }
            Awaited::Rewind(_) => Some(Response::Thread(match replied.read::<()>() {
                Ok(()) => response::thread::ThreadResponse::Rewound,
                Err(refused) => response::thread::ThreadResponse::NotRewound(refused.message),
            })),
            Awaited::Removing(_) => Some(response::read(replied.read::<()>(), |()| {
                Response::Project(response::project::ProjectResponse::Removed)
            })),
            // The folder no longer shows as switching, and where it stands is its head, as a refused switch moves
            // nothing.
            Awaited::Switch { folder, .. } => {
                let switched = replied.read::<GitStanding>().map(|standing| {
                    self.daemon(machine).heads.insert(folder, standing);
                    self.git_revision.bump();
                });
                let switched = switched.map_err(|refused| refused.message);
                Some(Response::Git(response::git::GitResponse::Switched(switched)))
            }
        }
    }

    /// Of a ticket whose reply or stream is read, that it no longer is, as nothing waits on it. A stream ends; a reply
    /// still to come is told only as what it changes, as one to a command whose reply is not read is.
    pub fn stop_reading(&mut self, ticket: Ticket) {
        if self.stop_reading_stream(ticket) {
            return;
        }
        let Some(machine) = ticket.link() else {
            self.transport.get_mut().cancel_pairing(ticket.request);
            return;
        };
        let asked = self.asked.get_mut().get_mut(&machine).and_then(|asked| asked.get_mut(&RequestId(ticket.request)));
        if let Some(asked) = asked {
            asked.told = false;
        }
    }

    /// Of a command whose reply only says it was done, once handed to the link. Its reply is not awaited.
    pub(crate) fn tell(&self, machine: Machine, message: impl Into<ClientMessage>) -> Result<(), NotSent> {
        self.send(machine, message).then_some(()).ok_or(NotSent::Down)
    }

    /// Of a command about the group, asked of this machine's daemon on a connection of its own, the ticket its
    /// answers come back under. It is always sent: a connection that cannot be made, or that ends before the daemon
    /// answers, is told as that answer.
    pub(crate) fn ask_group(&self, asked: MachinesRequest) -> Ticket {
        let ticket = Ticket::apart(next_request());
        self.transport.borrow_mut().ask_machines(ticket.request, asked);
        ticket
    }

    /// Sent, and awaited until it is replied to or its last answer comes, or the connection ends.
    fn await_answer(&mut self, machine: Machine, message: ClientMessage, awaited: Awaited) -> Option<RequestId> {
        self.daemon(machine);
        self.awaiting(machine, message, Asked::new(awaited, false))
    }

    /// As [`Self::await_answer`], of a request whose ticket is told what it comes to.
    fn await_told(&mut self, machine: Machine, message: ClientMessage, awaited: Awaited) -> Option<RequestId> {
        self.daemon(machine);
        self.awaiting(machine, message, Asked::new(awaited, true))
    }

    fn awaiting(&self, machine: Machine, message: ClientMessage, asked: Asked) -> Option<RequestId> {
        let id = self.sent(machine, message)?;
        self.offers.know(machine);
        self.asked.borrow_mut().entry(machine).or_default().insert(id, asked);
        Some(id)
    }

    /// What the request was awaited for, which it no longer is.
    fn answered(&mut self, machine: Machine, request: RequestId) -> Option<Asked> {
        self.asked.get_mut().get_mut(&machine)?.remove(&request)
    }

    fn daemon(&mut self, machine: Machine) -> &mut Daemon {
        self.offers.know(machine);
        self.each.entry(machine).or_default()
    }

    pub(crate) fn listed_models(&mut self, machine: Machine, agent: String, models: ModelList) {
        self.models.listed(machine, agent, models);
    }

    pub(crate) fn listed_commands(&mut self, at: FolderAt, agent: String, commands: CommandList) {
        self.commands.listed(at, agent, commands);
    }

    /// Whether anything more is to be told under the ticket: the reply to a call still asked, or more of a stream still
    /// read.
    pub(crate) fn tells_more(&self, ticket: Ticket) -> bool {
        let Some(machine) = ticket.link() else { return false };
        let request = RequestId(ticket.request);
        let asked = self.asked.borrow();
        let streams = self.streams.borrow();
        asked.get(&machine).and_then(|asked| asked.get(&request)).is_some_and(|asked| asked.told)
            || streams.get(&machine).and_then(|streams| streams.get(&request)).is_some_and(|stream| stream.told)
    }

    /// Whether the request is still asked of a connection that has not dropped.
    pub(crate) fn awaits(&self, ticket: Ticket) -> bool {
        let asked = self.asked.borrow();
        asked.get(&ticket.machine).is_some_and(|asked| asked.contains_key(&RequestId(ticket.request)))
    }

    /// The scheduled tasks are followed on the stream opened under `ticket`.
    pub(crate) fn following_schedules(&mut self, ticket: Ticket) {
        self.daemon(ticket.machine).schedules = Some(RequestId(ticket.request));
    }

    pub(crate) fn told_schedules(&mut self, machine: Machine, tasks: &[ScheduledTask], time_zone: &str) {
        self.schedules.told(machine, tasks, time_zone);
    }

    pub(crate) fn refused_stop(&mut self, at: ThreadAt, task: u32, reason: String) {
        self.daemon(at.machine).not_stopped.insert((at.id, task), reason);
        self.told.push_back(Notice::NotStopped { at, task });
    }

    pub(crate) fn refused_resume(&mut self, at: ThreadAt, reason: String) {
        self.told.push_back(Notice::NotResumed { at, reason });
    }

    fn refused_change(&mut self, at: ThreadAt, item: ItemId, not_changed: NotChanged) {
        self.daemon(at.machine).not_changed.insert((at.id, item), not_changed);
        self.told.push_back(Notice::NotChanged { at, item });
    }

    pub(crate) fn list_project(&mut self, machine: Machine, project: &Project) {
        let at = ProjectAt::new(machine, project.id);
        let was = self.list.read().projects.get(&at).map(|kept| kept.folder.clone());
        self.list.change(|list| list.list_project(machine, project));
        // Its folder was located elsewhere, and what was drafted in the project is still drafted in it.
        if let Some(was) = was.filter(|was| *was != project.folder) {
            self.unsent.relocate(machine, &was, &project.folder);
        }
    }

    pub(crate) fn unlist(&mut self, machine: Machine, thread: ThreadId) {
        self.list.change(|list| list.unlist(machine, thread));
    }

    fn unlist_project(&mut self, machine: Machine, project: ProjectId) {
        self.list.change(|list| list.unlist_project(machine, project));
    }

    fn remember_projects(&self, machine: Machine, places: &Places) {
        self.grouping.remember(machine, &places.repositories);
        self.offers.change(machine, |offered| offered.scratch.clone_from(&places.scratch));
    }

    fn went(&mut self, machine: Machine, name: &str) -> Gone {
        self.transport.get_mut().unlink(machine);
        let disconnected = Disconnected {
            reason: format!("{} no longer reaches {name}", self.machines.name(Machine::HERE)),
            outage: Outage::Refused,
        };
        let dropped = self.disconnected(machine, disconnected.clone());
        self.list.change(|list| list.forget(machine));
        Gone { machine, disconnected, dropped }
    }

    /// The connection that ended follows nothing and answers nothing it was asked. What the daemon had yet to show it
    /// took is sent again on the next connection or, if none is to come, given back.
    fn disconnected(&mut self, machine: Machine, disconnected: Disconnected) -> DroppedConnection {
        let models = self.models.clone();
        let asked = self.asked.get_mut().remove(&machine).unwrap_or_default();
        let streams = self.streams.get_mut().remove(&machine).unwrap_or_default();
        self.hold_workspace(machine);
        if let Some(places) = self.list.change(|list| list.dropped(machine)) {
            self.remember_projects(machine, &places);
        }
        let daemon = self.daemon(machine);
        let ends = disconnected.outage.ends();
        daemon.down = Some(disconnected);
        daemon.threads.retain(|_, followed| {
            followed.stream = None;
            followed.copy.is_some()
        });
        daemon.outlines.retain(|_, held| held.dropped());
        daemon.workspace.set(None);
        daemon.schedules = None;
        let side_chats: Vec<_> = daemon.side_chats.drain().map(|(_, side_chat)| side_chat).collect();
        let sent = daemon.submitted.values_mut().chain(daemon.following.values_mut());
        sent.flatten().for_each(SubmittedMessage::dropped);
        daemon.pieces = 0;
        let mut unsent: Vec<(ThreadId, Vec<SubmittedMessage>)> = match ends {
            true => Vec::new(),
            false => {
                // What a thread took cannot be given back, and its files have no connection left to follow it on.
                daemon.following.clear();
                daemon.submitted.drain().collect()
            }
        };
        unsent.sort_by_key(|(thread, _)| thread.0);
        let mut unanswered = Vec::new();
        let read = streams.into_iter().filter(|(_, following)| following.told);
        unanswered.extend(read.map(|(stream, _)| Ticket::of(machine, stream)));
        for (id, Asked { awaited, told, held }) in asked {
            if told {
                unanswered.push(Ticket::of(machine, id));
            }
            match awaited {
                Awaited::Models(agent) => models.unask(machine, &agent),
                Awaited::EditWaiting { thread, item, typed } => {
                    self.edit_answered(ThreadAt::new(machine, thread), item, typed, held);
                }
                Awaited::Call(_)
                | Awaited::Switch { .. }
                | Awaited::Head(_)
                | Awaited::Branches(_)
                | Awaited::Rewind(_)
                | Awaited::Removing(_) => {}
            }
        }
        unanswered.sort();
        for chat in side_chats {
            self.give_side_chat_back(machine, chat, crate::link::DROPPED);
        }
        let given_back = unsent.into_iter().map(|(thread, unsent)| {
            self.give_back(ThreadAt::new(machine, thread), unsent);
            thread
        });
        let given_back = given_back.collect();
        let start_given_back = !ends && self.unsent.starting.as_ref().is_some_and(|start| start.machine == machine);
        if start_given_back {
            self.give_start_back();
        }
        DroppedConnection { unanswered, given_back, start_given_back }
    }

    fn give_side_chat_back(&mut self, machine: Machine, chat: SideChat, reason: &str) {
        let parent = ThreadAt::new(machine, chat.parent);
        let send_id = chat.first.send_id;
        self.give_back(parent, vec![chat.first]);
        if chat.resuming {
            self.tell_not_kept(parent, send_id, reason.to_owned());
        }
    }

    /// Back in the thread's box, above what it holds, in the order they were sent. Each is put back on its own, the
    /// last first, as the markers of its text name its own files.
    fn give_back(&mut self, id: ThreadAt, unsent: Vec<SubmittedMessage>) {
        let mut messages = Vec::new();
        for message in unsent {
            match message.command {
                true => _ = self.refused_actions.insert(DraftOf::Thread(id), message.text),
                false => messages.push(message),
            }
        }
        for SubmittedMessage { text, files, contexts, .. } in messages.into_iter().rev() {
            self.unsent.put(DraftOf::Thread(id), text, files, contexts);
        }
    }

    fn give_start_back(&mut self) {
        let Some(Start { first, files, contexts, command, .. }) = self.unsent.starting.take() else { return };
        if command {
            self.refused_actions.insert(DraftOf::New, first);
        } else {
            self.unsent.put(DraftOf::New, first, files, contexts);
        }
    }

    /// The new thread is asked of the connection that came back, with the same identifiers, so that the daemon makes
    /// it once.
    fn ask_start(&mut self, machine: Machine) {
        let Some(start) = self.unsent.starting.as_ref().filter(|start| start.machine == machine) else { return };
        // An older daemon ignores an unknown field and would start at a commit without the user's edits.
        // Check every connection, including one that came back while the start was pending.
        if start.choice.worktree.as_ref().is_some_and(|worktree| worktree.current)
            && !self.transport.borrow().offers(machine, lithium_protocol::CURRENT_COPY)
        {
            self.give_start_back();
            self.start_refused = Some("Reconnect or update Lithium on that machine to start an isolated copy.".into());
            self.told.push_back(Notice::NotStarted);
            return;
        }
        match start.choice.handoff {
            Some(thread) => {
                let (send_id, agent) = (start.send_id, start.choice.agent.clone());
                let selection = start.choice.selection.clone();
                self.ask_starting(machine, request::Handoff { thread, send_id, agent, selection });
            }
            None => self.ask_starting(machine, start.message()),
        }
    }

    /// The new connection follows the workspace and whatever the app was following before.
    fn reconnected(&mut self, machine: Machine) {
        self.transport.get_mut().reconnected(machine);
        if let Some(daemon) = self.each.get_mut(&machine) {
            daemon.down = None;
        }
        self.follow_workspace(machine);
        let first = self.shown.page.thread().filter(|shown| shown.machine == machine).map(|shown| shown.id);
        self.follow_again(machine, first);
        self.ask_start(machine);
        self.follow_schedules_again(machine);
    }

    /// As [`ThreadCopy::read`].
    pub fn thread(&self, id: ThreadAt) -> Option<Arc<Thread>> {
        Some(self.each.get(&id.machine)?.copy(id.id)?.read())
    }

    /// For a view that reads the thread for as long as it shows it.
    pub fn copy(&self, id: ThreadAt) -> Option<ThreadCopy> {
        self.each.get(&id.machine)?.copy(id.id).cloned()
    }

    fn hold(&mut self, id: ThreadAt, thread: Thread) {
        self.daemon(id.machine).threads.entry(id.id).or_default().copy = Some(ThreadCopy::new(thread));
    }

    /// Every thread a copy is held of.
    pub fn followed(&self) -> Vec<ThreadAt> {
        let held = self.each.iter().flat_map(|(machine, daemon)| daemon.held().map(|id| ThreadAt::new(*machine, id)));
        held.collect()
    }

    /// The threads of the machine a copy is held of, by number.
    pub fn held_on(&self, machine: Machine) -> Vec<ThreadId> {
        let mut held: Vec<ThreadId> = self.each.get(&machine).map(|daemon| daemon.held().collect()).unwrap_or_default();
        held.sort_by_key(|id| id.0);
        held
    }

    /// A replacement can have the same number. No input or outstanding send may reach it.
    pub fn let_go(&mut self, id: ThreadAt) -> Option<ThreadCopy> {
        let daemon = self.each.get_mut(&id.machine)?;
        daemon.not_reopened.remove(&id.id);
        daemon.chosen.remove(&id.id);
        daemon.submitted.remove(&id.id);
        daemon.following.remove(&id.id);
        let Followed { copy: held, stream } = daemon.threads.remove(&id.id).unwrap_or_default();
        self.refused_actions.remove(&DraftOf::Thread(id));
        self.unsent.remove(id);
        if let Some(stream) = stream {
            self.leave_stream(id.machine, stream.request);
        }
        held
    }

    /// Of a thread followed when the link dropped, until the app lets it go.
    pub fn not_reopened(&self, id: ThreadAt) -> Option<&NotReopened> {
        self.each.get(&id.machine)?.not_reopened.get(&id.id)
    }

    /// The reason the daemon gave for not making the new thread last started.
    pub fn start_refused(&self) -> Option<&str> {
        self.start_refused.as_deref()
    }

    /// The reason the daemon last gave for not stopping the task.
    pub fn not_stopped(&self, id: ThreadAt, task: u32) -> Option<&str> {
        self.each.get(&id.machine)?.not_stopped.get(&(id.id, task)).map(String::as_str)
    }

    /// Handed to the link, and sent again to each new connection until the daemon shows it took it.
    fn hand(&mut self, id: ThreadAt, mut submitted: SubmittedMessage) {
        let message = submitted.message(id.id, self.files_follow(id.machine));
        submitted.handed = self.hand_over(id, submitted.send_id, message);
        self.daemon(id.machine).submitted.entry(id.id).or_default().push(submitted);
        self.send_pieces(id.machine);
    }

    /// Whether it was handed to the link. Not kept, it goes back to the thread's box, with why.
    fn hand_over(&self, id: ThreadAt, send_id: SendId, message: request::Send) -> bool {
        let kept = move |daemons: &mut Daemons, _, kept: Result<(), Failure>| {
            let Err(not_kept) = kept else { return };
            if daemons.give_back_unkept(id, send_id) {
                daemons.tell_not_kept(id, send_id, not_kept.message);
            }
        };
        self.call_quietly(id.machine, message, kept).is_ok()
    }

    fn tell_not_kept(&mut self, at: ThreadAt, send_id: SendId, reason: String) {
        self.daemon(at.machine).not_kept.insert((at.id, send_id), reason);
        self.told.push_back(Notice::NotKept { at, send_id });
    }

    /// What the thread's box holds, offered to `steer` if its settings fit that turn, and otherwise queued.
    /// The box keeps an edit of a waiting message under way.
    pub fn send_draft(&mut self, id: ThreadAt, steer: Option<ItemId>) -> Result<(), NotSent> {
        self.submit(id, None, steer).map(|_| ())
    }

    /// An action sends its own message independently of the thread's draft.
    pub fn send_command(&mut self, id: ThreadAt, text: String) -> Result<SendId, NotSent> {
        self.submit(id, Some(text), None)
    }

    fn submit(&mut self, id: ThreadAt, action: Option<String>, steer: Option<ItemId>) -> Result<SendId, NotSent> {
        let send_id = SendId::new()?;
        let command = action.is_some();
        let Draft { text, files, contexts, .. } = self.outgoing(DraftOf::Thread(id), action);
        let (agent, selection) = self.next_choice(id);
        // An older daemon can accept steering without checking the settings the message carries.
        let steer = steer.filter(|_| {
            self.thread(id).is_some_and(|thread| thread.can_steer_with(agent.as_deref(), selection.as_ref()))
        });
        self.hand(
            id,
            SubmittedMessage {
                send_id,
                text,
                files,
                contexts,
                agent,
                selection,
                steer,
                command,
                handed: false,
                following: Vec::new(),
            },
        );
        // The daemon leaves releasing held messages to the client, which knows a person sent this one.
        if self.thread(id).is_some_and(|thread| thread.holds_queue()) {
            self.send(id.machine, request::Resume { thread: id.id });
        }
        Ok(send_id)
    }

    fn outgoing(&mut self, of: DraftOf, action: Option<String>) -> Draft {
        match action {
            Some(text) => {
                self.refused_actions.remove(&of);
                Draft { text, ..Draft::default() }
            }
            None => self.unsent.take(of),
        }
    }

    /// Action input stays separate from the next message, even after refusal.
    pub fn refused_action(&self, of: DraftOf) -> Option<&str> {
        self.refused_actions.get(&of).map(String::as_str)
    }

    /// Of every box, as [`Self::refused_action`] says.
    pub(crate) fn refused_actions(&self) -> &HashMap<DraftOf, String> {
        &self.refused_actions
    }

    /// The agent the new thread would start on, on `machine`.
    pub fn new_agent(&self, machine: Machine) -> Option<String> {
        self.unsent.new_thread().agent(self.offered(machine).as_ref(), &self.new_defaults(machine))
    }

    /// What the new thread would run on, on `machine`.
    pub fn new_selection(&self, machine: Machine) -> Option<Selection> {
        self.unsent.new_thread().selection(self.offered(machine).as_ref(), &self.new_defaults(machine))
    }

    /// Of the project the new thread on `machine` is in, if any.
    fn new_defaults(&self, machine: Machine) -> Defaults {
        self.defaults_of(machine, &self.unsent.new_thread().folder)
    }

    /// Of the project of that folder on `machine`, if any.
    fn defaults_of(&self, machine: Machine, folder: &str) -> Defaults {
        let list = self.list.read();
        let project = list.projects.iter().find(|(at, project)| at.machine == machine && project.folder == folder);
        project.map(|(_, project)| project.defaults.clone()).unwrap_or_default()
    }

    /// Every machine's threads and projects as its daemon last listed them, shared with whoever reads them.
    pub fn thread_list(&self) -> ListCopy {
        self.list.clone()
    }

    pub fn project(&self, at: ProjectAt) -> Option<Project> {
        self.list.read().projects.get(&at).map(|project| Project::clone(project))
    }

    /// Include alternate checkouts even if the preferred machine is no longer in view.
    pub fn any_project(&self) -> bool {
        self.list.read().projects.iter().any(|(at, project)| {
            self.machines.hosts_projects(at.machine) && self.grouping.project_key(*at, project) != GroupKey::NoProject
        })
    }

    /// Eligible machines for a draft, with their own checkout, local first and then by name.
    pub fn run_on(&self, machine: Machine) -> Vec<FolderAt> {
        let folder = self.unsent.new_thread().folder.clone();
        if folder.is_empty() || self.unsent.new_thread().handoff.is_some() {
            return Vec::new();
        }
        let mut machines: Vec<FolderAt> = match self.offers.scratch_is(machine, &folder) {
            true => {
                let scratch = |machine| Some(FolderAt { machine, folder: self.offered(machine)?.scratch? });
                self.machines.all().into_iter().filter(|machine| self.up(*machine)).filter_map(scratch).collect()
            }
            false => self.group_folders(machine, &folder),
        };
        machines.retain(|other| other.machine != machine);
        machines.push(FolderAt { machine, folder });
        machines.retain(|other| {
            self.machines.hosts_projects(other.machine) && (self.up(other.machine) || self.untried(other.machine))
        });
        let name = |machine: Machine| self.machines.name(machine).to_lowercase();
        machines.sort_by_key(|at| (at.machine != Machine::HERE, name(at.machine)));
        machines
    }

    /// The project the page's new thread would start in on `machine`.
    pub fn new_project(&self, machine: Machine) -> Option<ProjectId> {
        let new = self.unsent.new_thread();
        self.list.read().project_in(machine, &new.folder).map(|project| project.id)
    }

    /// The project of the new thread on `machine`, where another machine could be given it as [`Self::can_add`] says.
    pub fn new_addable(&self, machine: Machine) -> Option<ProjectAt> {
        let new = self.unsent.new_thread();
        if new.handoff.is_some() {
            return None;
        }
        let at = ProjectAt::new(machine, self.list.read().project_in(machine, &new.folder)?.id);
        self.can_add(at).then_some(at)
    }

    /// Whether another machine could be given the project, as [`adding::targets`] has it.
    pub fn can_add(&self, at: ProjectAt) -> bool {
        let list = self.list.read();
        let key_of = |at, project: &Project| self.grouping.project_key(at, project);
        let Some(project) = list.projects.get(&at) else { return false };
        let group = group::group(&list.projects, key_of, key_of(at, project));
        group.is_some_and(|group| adding::targets(&group, &self.machines.read(), &|on| self.up(on)).is_some())
    }

    /// One folder per machine, preferring the project's chosen checkout where there are several.
    fn group_folders(&self, machine: Machine, folder: &str) -> Vec<FolderAt> {
        let list = self.list.read();
        let found = list.projects.iter().find(|(at, project)| at.machine == machine && project.folder == folder);
        let Some((&at, project)) = found else { return Vec::new() };
        let key = self.grouping.project_key(at, project);
        let mut members: Vec<(ProjectAt, &Project)> = (list.projects.iter())
            .filter(|(at, project)| self.grouping.project_key(**at, project) == key)
            .map(|(at, project)| (*at, &**project))
            .collect();
        members.sort_unstable_by_key(|(at, project)| (project.checkout, *at));
        let mut folders: Vec<FolderAt> = Vec::new();
        for (at, project) in members {
            if folders.iter().all(|listed| listed.machine != at.machine) {
                folders.push(FolderAt { machine: at.machine, folder: project.folder.clone() });
            }
        }
        folders
    }

    /// What the thread's next message would run on, as [`Self::runs_next`] says; `None` where its agent takes no choice.
    pub fn selection(&self, id: ThreadAt) -> Option<Selection> {
        self.runs_next(id).selection
    }

    /// The agent the thread's next message would run on, as [`Self::runs_next`] says.
    pub fn agent(&self, id: ThreadAt) -> Option<String> {
        self.runs_next(id).agent
    }

    /// What was chosen for the thread's next message here, or else what the last message waiting was sent to run on. The
    /// next message says so itself, as it may join the turn that runs, pass those held, or outlast the one waiting.
    fn next_choice(&self, id: ThreadAt) -> (Option<String>, Option<Selection>) {
        let chosen = self.chosen(id);
        if chosen.1.is_some() {
            return chosen;
        }
        let Some(thread) = self.thread(id) else { return chosen };
        let mut waiting = thread.waiting.iter().rev();
        let last = waiting.find(|waiting| waiting.agent.is_some() || waiting.selection.is_some());
        last.map(|last| (last.agent.clone(), last.selection.clone())).unwrap_or_default()
    }

    /// As [`Self::next_choice`] says, or else what the thread is on.
    pub fn runs_next(&self, id: ThreadAt) -> NextMessage {
        let Some(thread) = self.thread(id) else { return NextMessage::default() };
        let (agent, selection) = self.next_choice(id);
        // A workflow's script takes no message while it runs: one sent then runs the workflow again after.
        let changes_settings =
            thread.agent == WORKFLOW_AGENT || !thread.can_steer_with(agent.as_deref(), selection.as_ref());
        let agent = agent.unwrap_or_else(|| thread.agent.clone());
        let selection = if agent == thread.agent && thread.selection.is_none() {
            None
        } else {
            selection.or_else(|| thread.selection.clone())
        };
        NextMessage { agent: Some(agent), selection, changes_settings }
    }

    /// A previously chosen copy remains visible after moving to an older machine, so the
    /// user can switch back to the project folder.
    pub fn offers_copy(&self, machine: Machine) -> bool {
        let new = self.unsent.new_thread();
        new.handoff.is_none()
            && !new.folder.is_empty()
            && !self.offers.scratch_is(machine, &new.folder)
            && (new.isolated || self.transport.borrow().offers(machine, lithium_protocol::CURRENT_COPY))
    }

    /// Whether the new thread on `machine` can start in a new worktree: it has a folder, in a project, which the daemon
    /// has not said is outside a repository. A new worktree already chosen stays offered where the daemon later says
    /// there is no repository, and goes with the first message for the daemon to refuse, rather than start the thread
    /// in the folder unasked.
    pub fn offers_worktree(&self, machine: Machine) -> bool {
        let new = self.unsent.new_thread();
        let scratch = self.offered(machine).and_then(|offered| offered.scratch);
        let outside = self.head(machine, &new.folder) == Some(GitStanding::Outside);
        new.handoff.is_none()
            && !new.folder.is_empty()
            && scratch.as_ref() != Some(&new.folder)
            && (!outside || new.worktree)
    }

    /// The branch the new thread's worktree would start from, on `machine`.
    pub fn new_base(&self, machine: Machine) -> Option<String> {
        let new = self.unsent.new_thread();
        new.base(self.branches(machine, &new.folder).as_ref())
    }

    /// The new thread moves to `folder` on `machine`, keeping what was chosen of the agents its daemon runs.
    pub fn move_new(&mut self, machine: Machine, folder: String) {
        let offered = self.offered(machine);
        // A cached folder says nothing about installed providers. Never discard a chosen model
        // because the destination's first listing is still in flight.
        let known = self.list.read().listed.contains(&machine);
        let runs = |agent: &String| !known || offered.as_ref().is_some_and(|offered| offered.runs(agent));
        self.unsent.change_new(|new| new.moved(folder, runs));
    }

    pub fn replace_new_draft(&mut self, draft: Arc<Draft>) -> Arc<Draft> {
        self.unsent.replace_new(draft)
    }

    /// A new thread on `machine` as the user chose it, with what its box holds as its first message, held until the
    /// daemon makes it and asked again of each new connection until then. `alone` says it is in no project.
    pub fn start(&mut self, machine: Machine, alone: bool) -> Result<(), NotSent> {
        self.start_with(machine, alone, None)
    }

    /// The command starts the thread. Its draft follows it when the daemon opens it.
    pub fn start_command(&mut self, machine: Machine, alone: bool, text: String) -> Result<(), NotSent> {
        self.start_with(machine, alone, Some(text))
    }

    /// As [`Self::start`], in a project, of the new thread as an app last drew it, which may be behind what is held here.
    /// Nothing starts while another does, as where its button is tapped twice. One drawn without what it would run on,
    /// which its machine would then settle, permissions and all, is refused, and so is one on a machine whose link is
    /// not tried again, as of one that left the group.
    pub fn start_drawn(&mut self, drawn: &NewThreadState) -> Result<(), NotSent> {
        if self.unsent.starting() {
            return Ok(());
        }
        let NewThreadState { machine, choices, agent, selection, base, .. } = drawn;
        if selection.is_none() {
            self.refuse_start("its machine has yet to say what it would run on".to_owned());
            return Ok(());
        }
        if let Some(Disconnected { reason, outage: Outage::Newer | Outage::Refused | Outage::Removed }) =
            self.down(*machine)
        {
            self.refuse_start(reason);
            return Ok(());
        }
        let choice = StartChoice {
            handoff: choices.handoff.as_ref().map(|from| from.source),
            folder: choices.folder.clone(),
            agent: agent.clone(),
            selection: selection.clone(),
            worktree: choices.worktree(base.clone()),
            alone: false,
        };
        self.start_on(*machine, choice, None)
    }

    /// Told as a start its daemon refused is, the box's words put back in it, as an app empties its field as it sends.
    fn refuse_start(&mut self, reason: String) {
        let Draft { text, files, contexts, .. } = self.unsent.take(DraftOf::New);
        self.unsent.put(DraftOf::New, text, files, contexts);
        self.start_refused = Some(reason);
        self.told.push_back(Notice::NotStarted);
    }

    fn start_with(&mut self, machine: Machine, alone: bool, action: Option<String>) -> Result<(), NotSent> {
        let (new, defaults) = (self.unsent.new_thread(), self.new_defaults(machine));
        // A draft can reach a machine before its first provider listing. Keep any permissions already chosen.
        let mut selection = self.new_selection(machine);
        if selection.is_none()
            && !self.list.read().listed.contains(&machine)
            && let Some(mode) = new.mode.or(defaults.mode)
        {
            let chosen = new.choice.clone().unwrap_or_default();
            selection = Some(Selection { mode, plan: new.plan.unwrap_or(chosen.plan), ..chosen });
        }
        let choice = StartChoice {
            handoff: new.handoff.as_ref().map(|from| from.source),
            folder: new.folder.clone(),
            agent: self.new_agent(machine),
            selection,
            worktree: new.worktree(self.new_base(machine)),
            alone,
        };
        self.start_on(machine, choice, action)
    }

    /// What a new thread starts on is settled as its first message is sent, and holds however often it is asked.
    fn start_on(&mut self, machine: Machine, choice: StartChoice, action: Option<String>) -> Result<(), NotSent> {
        let (send_id, first_id) = (SendId::new()?, SendId::new()?);
        let defaults = self.defaults_of(machine, &choice.folder);
        let command = action.is_some();
        let Draft { text: first, files, contexts, .. } = self.outgoing(DraftOf::New, action);
        self.start_refused = None;
        self.unsent.starting =
            Some(Start { machine, send_id, choice, defaults, first_id, first, files, contexts, command });
        self.ask_start(machine);
        Ok(())
    }

    /// The thread made by the start held: it runs on the choice it was started with, or else on what its agent starts
    /// on, and its first message is handed to the daemon.
    fn started(&mut self, id: ThreadAt) {
        let Some(Start { choice, defaults, first_id, first, files, contexts, command, .. }) =
            self.unsent.starting.take()
        else {
            return;
        };
        let offered = self.offered(id.machine);
        // A repeated start can reopen a thread another client has already switched to a different agent.
        let agent = choice.agent.or_else(|| self.thread(id).map(|thread| thread.agent.clone()));
        let starts = || new_thread::starts_on(offered.as_ref()?, agent.as_ref()?, &defaults, None);
        if let Some(selection) = choice.selection.or_else(starts)
            && let Some(agent) = agent.clone()
        {
            self.choose(id, agent, selection);
        }
        let (agent, selection) = self.chosen(id);
        let (text, steer) = (first, None);
        self.hand(
            id,
            SubmittedMessage {
                send_id: first_id,
                text,
                files,
                contexts,
                agent,
                selection,
                steer,
                command,
                handed: false,
                following: Vec::new(),
            },
        );
    }

    /// Open a side chat without sending anything from the parent.
    pub fn open_side_chat(&mut self, parent: ThreadAt) -> Result<Option<Ticket>, NotSent> {
        Ok(self.ask_side_chat(parent, SendId::new()?, None, false))
    }

    /// A side chat beside `parent`, its first message `text` with what the parent's box carries, unless the box holds
    /// an edit of a waiting message. The box empties, as what it held was that message or the command that asked for
    /// the side chat. `None` where the daemon could not be asked.
    pub fn side_chat(&mut self, parent: ThreadAt, text: &str) -> Result<Option<Ticket>, NotSent> {
        let (send_id, first_id) = (SendId::new()?, SendId::new()?);
        let of = DraftOf::Thread(parent);
        let editing = self.unsent.edit(parent).is_some();
        let Draft { files, contexts, .. } = Arc::unwrap_or_clone(self.unsent.draft(of));
        let words = !editing && (!text.trim().is_empty() || !files.is_empty() || !contexts.is_empty());
        let (agent, selection) = if words { self.next_choice(parent) } else { (None, None) };
        let first = words.then(|| SubmittedMessage {
            send_id: first_id,
            text: text.to_owned(),
            files,
            contexts,
            agent,
            selection,
            steer: None,
            command: false,
            handed: false,
            following: Vec::new(),
        });
        let Some(ticket) = self.ask_side_chat(parent, send_id, first, false) else {
            return Ok(None);
        };
        if !editing {
            self.unsent.take(of);
        }
        Ok(Some(ticket))
    }

    /// What the thread's connection has yet to be handed. The daemon takes each message once, however many times it
    /// comes.
    fn resend(&mut self, id: ThreadAt) {
        let follow = self.files_follow(id.machine);
        let submitted = self.each.get_mut(&id.machine).and_then(|daemon| daemon.submitted.get_mut(&id.id));
        let untaken = submitted.into_iter().flatten().filter(|sent| !sent.handed);
        let untaken: Vec<_> = untaken.map(|sent| (sent.send_id, sent.message(id.id, follow))).collect();
        for (send_id, message) in untaken {
            let handed = self.hand_over(id, send_id, message);
            let submitted = self.each.get_mut(&id.machine).and_then(|daemon| daemon.submitted.get_mut(&id.id));
            if let Some(sent) = submitted.into_iter().flatten().find(|sent| sent.send_id == send_id) {
                sent.handed = handed;
            }
        }
        self.send_pieces(id.machine);
    }

    /// The reason the daemon gave for not keeping the message, including commands.
    pub fn not_kept(&self, id: ThreadAt, send_id: SendId) -> Option<&str> {
        self.each.get(&id.machine)?.not_kept.get(&(id.id, send_id)).map(String::as_str)
    }

    /// What the daemon last did not do to the message waiting, and why.
    pub fn not_changed(&self, id: ThreadAt, item: ItemId) -> Option<&NotChanged> {
        self.each.get(&id.machine)?.not_changed.get(&(id.id, item))
    }

    /// This machine's access and how its daemon may be reached by the group, once it has said.
    pub fn reachability(&self) -> Option<&Reachability> {
        self.reachability.as_ref()
    }

    /// [`Machines::avoided`], which leaves out this machine until its daemon has said its kind.
    pub fn avoided(&self) -> Vec<Machine> {
        self.machines.avoided()
    }

    /// The group as this machine's daemon last listed it.
    pub fn machines_listed(&self) -> Option<&MachinesListed> {
        self.machines_listed.as_ref()
    }

    /// Of [`Daemons::machines_listed`] and of [`Daemons::reachability`], each moving every time the daemon tells it,
    /// whether or not it differs, as a view that asked for either waits for the next telling.
    pub fn group_told(&self) -> (Revision, Revision) {
        self.group_told
    }

    /// Stop retrying a refused send. Only a message from the box goes back there.
    fn give_back_unkept(&mut self, id: ThreadAt, send_id: SendId) -> bool {
        let Some(submitted) = self.each.get_mut(&id.machine).and_then(|daemon| daemon.submitted.get_mut(&id.id)) else {
            return false;
        };
        let Some(at) = submitted.iter().position(|submitted| submitted.send_id == send_id) else { return false };
        let unsent = submitted.remove(at);
        self.give_back(id, vec![unsent]);
        true
    }

    /// Whether something sent to the thread awaits the daemon showing it took it.
    pub fn unsettled(&self, id: ThreadAt) -> bool {
        self.each.get(&id.machine).and_then(|daemon| daemon.submitted.get(&id.id)).is_some_and(|sent| !sent.is_empty())
    }

    /// What was sent to the thread and awaits the daemon showing it took it, in the order it was sent.
    pub(crate) fn on_their_way(&self, id: ThreadAt) -> Vec<OnItsWay> {
        let sent = self.each.get(&id.machine).and_then(|daemon| daemon.submitted.get(&id.id));
        let on_its_way = |sent: &SubmittedMessage| OnItsWay {
            send_id: sent.send_id,
            text: comments::shown(&comments::sent(&sent.text, &sent.contexts)),
            carried: sent.files.iter().map(upload_label).collect(),
            compacts: lithium_protocol::is_compact_command(&sent.text, &sent.files),
        };
        sent.into_iter().flatten().map(on_its_way).collect()
    }

    /// From submitting the command until the thread shows it or the daemon refuses it.
    pub fn submitting_compaction(&self, id: ThreadAt) -> bool {
        let sent = self.each.get(&id.machine).and_then(|daemon| daemon.submitted.get(&id.id));
        sent.and_then(|sent| sent.first()).is_some_and(|message| {
            message.command && lithium_protocol::is_compact_command(&message.text, &message.files)
        })
    }

    /// What the user typed that no daemon has taken, or has yet to be sent every file of.
    pub fn has_input(&self) -> bool {
        self.unsent.has_input()
            || self.each.values().any(|daemon| {
                daemon.submitted.values().any(|messages| !messages.is_empty())
                    || !daemon.following.is_empty()
                    || !daemon.side_chats.is_empty()
            })
    }

    pub fn unsent(&self) -> &Unsent {
        &self.unsent
    }

    /// Of each change to the text of a box on screen: the draft holds it as typed.
    pub fn type_into(&mut self, of: DraftOf, text: String) {
        self.unsent.type_in(of, &text);
    }

    /// As [`Self::type_into`], of a field that may be ahead of what it was last told.
    pub(crate) fn type_ahead(&mut self, of: DraftOf, typed: unsent::Typed) {
        self.unsent.type_ahead(of, typed);
    }

    /// Send `text` with what the box carries, as [`Self::send_draft`] does. The box empties.
    pub fn send_typed(&mut self, id: ThreadAt, text: String, steer: Option<ItemId>) -> Result<(), NotSent> {
        self.unsent.type_in(DraftOf::Thread(id), &text);
        self.send_draft(id, steer)
    }

    pub fn attach_files(&mut self, of: DraftOf, files: Vec<Upload>) {
        self.unsent.attach(of, files);
    }

    /// As [`Self::attach_files`], of a field that may be ahead of what it was last told.
    pub(crate) fn attach_ahead(&mut self, of: DraftOf, files: Vec<Upload>, number: u64) {
        self.unsent.attach_ahead(of, files, number);
    }

    pub fn remove_file(&mut self, of: DraftOf, index: usize) {
        self.unsent.remove_file(of, index);
    }

    /// The last chip shown goes, and the contexts show after the files.
    pub fn remove_last_attachment(&mut self, of: DraftOf) {
        self.unsent.unattach(of);
    }

    pub fn add_comment(&mut self, of: DraftOf, comment: Comment) {
        self.unsent.comment(of, comment);
    }

    pub fn remove_comment(&mut self, of: DraftOf, comment: Comment) {
        self.unsent.uncomment(of, &comment);
    }

    /// The thread goes with the next message for the agent to read.
    pub fn refer_to_thread(&mut self, of: DraftOf, thread: ThreadId, title: String) {
        self.unsent.add_thread(of, thread, title);
    }

    /// Words given back go into the box above what it holds.
    pub fn put_back(&mut self, of: DraftOf, text: String) {
        self.unsent.put(of, text, Vec::new(), Vec::new());
    }

    /// Empties the box of its words, files, and contexts; an edit under way stays.
    pub fn clear_draft(&mut self, of: DraftOf) {
        self.unsent.clear(of);
    }

    /// The page shows a new thread starting with `new`, whose box holds what it held.
    pub fn open_new_thread(&mut self, new: NewThread) {
        self.refused_actions.remove(&DraftOf::New);
        self.unsent.open_new(new);
    }

    /// The page leaves its new thread, which shows on `machine`, for a thread or another new thread: its box empties,
    /// and it is put aside under its place where it holds anything or, `asked`, the user asked for it. Its row in the
    /// list, where it was put aside.
    pub fn leave_new(&mut self, machine: Machine, asked: bool) -> Option<DraftId> {
        self.refused_actions.remove(&DraftOf::New);
        self.unsent.leave_new(machine, asked)
    }

    /// A new thread put aside under its place, as a handoff's briefing is or as the app kept one across its restart.
    pub fn park(&mut self, parked: Parked) -> DraftId {
        self.unsent.park(parked)
    }

    /// The new thread put aside, which is no longer.
    pub fn take_parked(&mut self, id: DraftId) -> Option<Parked> {
        self.unsent.take_parked(id)
    }

    /// The new thread put aside becomes the page's own, once the page has left the one it showed; the machine it would
    /// start on, which the page shows.
    pub fn take_up_parked(&mut self, id: DraftId) -> Option<Machine> {
        self.refused_actions.remove(&DraftOf::New);
        self.unsent.take_up(id)
    }

    fn choose_new_model(&mut self, agent: String, selection: Selection) {
        self.unsent.choose_model(agent, selection);
    }

    pub fn choose_new_mode(&mut self, mode: RuntimeMode) {
        self.unsent.choose_mode(mode);
    }

    fn choose_new_plan(&mut self, plan: bool) {
        self.unsent.choose_plan(plan);
    }

    /// The branch the new thread's worktree starts from.
    pub fn choose_new_base(&mut self, branch: String) {
        self.unsent.choose_base(branch);
    }

    pub fn choose_placement(&mut self, placement: new_thread::Placement) {
        self.unsent.choose_placement(placement);
    }

    /// Of each change to the new worktree's branch as typed.
    pub fn name_new_branch(&mut self, branch: String) {
        self.unsent.name_branch(&branch);
    }

    /// The user's waiting messages, oldest first, each with its text as the daemon holds it.
    fn users_waiting(&self, id: ThreadAt) -> Vec<(ItemId, String)> {
        let Some(thread) = self.thread(id) else { return Vec::new() };
        let users = thread.waiting.iter().filter(|waiting| thread.users_waiting(waiting.id));
        users.map(|waiting| (waiting.id, waiting.text.clone())).collect()
    }

    /// The user's last waiting message, or while an unchanged edit is open the one before it, is edited in the box, which
    /// then holds the text returned; past the first, the edit ends, and the box holds again what it held before the
    /// edit. `None` where no message of the user's waits.
    pub fn edit_next(&mut self, id: ThreadAt) -> Option<String> {
        let users = self.users_waiting(id);
        let at = match self.unsent.edit(id) {
            Some(edit) if edit.changed() => return None,
            Some(edit) => {
                users.iter().position(|(message, _)| *message == edit.message).and_then(|at| at.checked_sub(1))
            }
            None => Some(users.len().checked_sub(1)?),
        };
        let Some((message, original)) = at.map(|at| users[at].clone()) else {
            self.unsent.set_edit(id, None);
            return Some(self.unsent.draft(DraftOf::Thread(id)).text.clone());
        };
        let typed = comments::typed(&original);
        self.unsent.set_edit(id, Some(Edit { message, original, typed: typed.clone() }));
        Some(typed)
    }

    /// The edit of a waiting message under way in the thread's box ends as `how` says, the daemon asked to change the
    /// message where it changed; the box then holds again the text returned, which it held before the edit. `None`
    /// where no edit was under way.
    pub fn end_edit(&mut self, id: ThreadAt, how: EditEnd) -> Option<String> {
        let Edit { message: item, original, typed } = self.unsent.set_edit(id, None)?;
        let thread = id.id;
        // The contexts it was sent with stay with it.
        let text = typed.clone() + comments::split(&original).1;
        if matches!(how, EditEnd::Saved | EditEnd::SentNow) && text != original && !typed.trim().is_empty() {
            let request = request::EditWaiting { thread, item, text };
            let waiting = Awaited::EditWaiting { thread, item, typed: typed.clone() };
            if self.await_answer(id.machine, request.into(), waiting).is_none() {
                self.edit_answered(id, item, typed, None);
                return Some(self.unsent.draft(DraftOf::Thread(id)).text.clone());
            }
        }
        match how {
            EditEnd::Removed => {
                let removed = move |daemons: &mut Daemons, _, removed: Result<(), Failure>| {
                    let Err(not_removed) = removed else { return };
                    daemons.refused_change(id, item, NotChanged::Removal(not_removed.message));
                };
                let _ = self.call_quietly(id.machine, request::RemoveWaiting { thread, item }, removed);
            }
            EditEnd::SentNow => self.send_waiting_now(id, Some(item)),
            EditEnd::Saved | EditEnd::Cancelled => {}
        }
        Some(self.unsent.draft(DraftOf::Thread(id)).text.clone())
    }

    fn edit_answered(&mut self, id: ThreadAt, item: ItemId, typed: String, reply: Option<Replied>) {
        let reason = match reply.map(|reply| reply.read::<()>()) {
            Some(Ok(())) => return,
            Some(Err(refused)) => refused.message,
            None => "The connection ended before the edit was confirmed".to_owned(),
        };
        // Its contexts went with the message as first sent. An unconfirmed edit is never sent again automatically.
        self.put_back(DraftOf::Thread(id), typed);
        self.refused_change(id, item, NotChanged::Edit(reason));
    }

    /// As a box comes back on screen holding an edit begun before: the edit goes on while its message waits, and
    /// otherwise ends, its words above the draft where they changed anything.
    pub fn take_up_edit(&mut self, id: ThreadAt) -> Option<EditTakenUp> {
        let message = self.unsent.edit(id)?.message;
        if self.thread(id)?.users_waiting(message) {
            return Some(EditTakenUp::Editing(message));
        }
        let edit = self.unsent.set_edit(id, None)?;
        if !edit.changed() {
            return Some(EditTakenUp::Ended);
        }
        let of = DraftOf::Thread(id);
        let draft = self.unsent.draft(of).text.clone();
        self.unsent.type_in(of, &above(vec![edit.typed], &draft));
        Some(EditTakenUp::InBox)
    }

    /// Send on the user's oldest message the agent has yet to read, as [`request::SendNow`] says: offer one that waits
    /// to the running turn, and have one the turn's agent holds already read now. With an edit under way, save and
    /// offer that message instead and return the draft to the box.
    pub fn send_now(&mut self, id: ThreadAt) -> Option<String> {
        if self.unsent.edit(id).is_some() {
            return self.end_edit(id, EditEnd::SentNow);
        }
        self.send_waiting_now(id, None);
        None
    }

    fn send_waiting_now(&self, id: ThreadAt, edited: Option<ItemId>) {
        if let Some(request) = self.thread(id).and_then(|thread| send_now_request(&thread, edited)) {
            self.send(id.machine, request);
        }
    }

    /// The agent and what it is to run on, as chosen here and not yet taken.
    fn chosen(&self, id: ThreadAt) -> (Option<String>, Option<Selection>) {
        let chosen = self.each.get(&id.machine).and_then(|daemon| daemon.chosen.get(&id.id)).cloned();
        chosen.map(|Choice { agent, selection }| (agent, Some(selection))).unwrap_or_default()
    }

    /// The thread's next message runs on `agent` as `selection` says, and the thread goes on with it from there.
    fn choose(&mut self, id: ThreadAt, agent: String, selection: Selection) {
        self.daemon(id.machine).chosen.insert(id.id, Choice { agent: Some(agent), selection });
    }

    /// What the chooser took goes to the thread it chose for, while a copy of it is held, or else, of `part`, to the
    /// new thread.
    pub fn apply_choice(&mut self, thread: Option<ThreadAt>, agent: String, selection: Selection, part: chooser::Part) {
        if let Some(id) = thread {
            if self.thread(id).is_some() {
                self.choose(id, agent, selection);
            }
            return;
        }
        match part {
            chooser::Part::Mode => self.choose_new_mode(selection.mode),
            chooser::Part::Plan => self.choose_new_plan(selection.plan),
            chooser::Part::Model => self.choose_new_model(agent, selection),
        }
    }

    /// The ticket the rewind is answered under, once handed to the daemon: [`ThreadResponse::Rewound`] once the thread
    /// shows it done, or why not.
    ///
    /// [`ThreadResponse::Rewound`]: response::thread::ThreadResponse::Rewound
    pub fn rewind(&mut self, id: ThreadAt, message: ItemId, files: bool) -> Option<Ticket> {
        let rewind = request::Rewind { thread: id.id, message, files }.into();
        let asked = self.await_told(id.machine, rewind, Awaited::Rewind(id.id))?;
        Some(Ticket::of(id.machine, asked))
    }

    pub fn rewinding(&self, id: ThreadAt) -> bool {
        let asked = self.asked.borrow();
        let mut awaited = asked.get(&id.machine).into_iter().flat_map(HashMap::values);
        awaited.any(|asked| matches!(asked.awaited, Awaited::Rewind(thread) if thread == id.id))
    }

    /// Of a machine that went from the group, once the app has done what it does for it. Its number is never used
    /// again.
    pub fn forget(&mut self, machine: Machine) {
        self.unsent.forget_machine(machine);
        self.each.remove(&machine);
        self.retire(machine);
    }

    /// Stop offering this member without discarding open threads or their drafts. A member that returns
    /// must get a fresh link, even when the name is the same.
    pub(crate) fn retire(&mut self, machine: Machine) {
        self.forget_workspace(machine);
        self.machines.forget(machine);
    }

    fn forget_workspace(&mut self, machine: Machine) {
        if let Some(daemon) = self.each.get_mut(&machine) {
            daemon.resume = None;
        }
        self.grouping.forget(machine);
        self.git_revision.bump();
        self.offers.forget(machine);
        self.models.forget(machine);
        self.commands.forget(machine);
        self.schedules.forget(machine);
    }

    pub fn up(&self, machine: Machine) -> bool {
        self.machines.permits(machine) && self.each.get(&machine).is_none_or(|daemon| daemon.down.is_none())
    }

    /// Whether no attempt to reach the machine has ended yet: it may be reachable, and has had no chance to say so.
    fn untried(&self, machine: Machine) -> bool {
        self.each
            .get(&machine)
            .is_some_and(|daemon| daemon.down.as_ref().is_some_and(|down| down.outage == Outage::Untried))
    }

    /// Of a daemon that speaks only to a newer app, where none is to take this one's place: what it had yet to show it
    /// took is given back, as from a link lost for good.
    pub fn give_up(&mut self, machine: Machine, reason: String) {
        let disconnected = Disconnected { reason, outage: Outage::Refused };
        let dropped = self.disconnected(machine, disconnected.clone());
        self.told.push_back(Notice::Dropped { machine, disconnected, dropped });
    }

    pub(crate) fn installing(&mut self, machine: Machine, asked: Ticket) {
        self.updating.insert(asked, machine);
    }

    /// Whether an update asked for here is being installed on the machine, whose link drops as its daemon restarts. One
    /// already updated waits with the rest, as this machine is updated last.
    pub fn updating(&self, machine: Machine) -> bool {
        let updated = self.down(machine).is_some_and(|down| down.outage == Outage::Newer);
        self.updating.values().any(|updating| updated || *updating == machine)
    }

    pub fn down(&self, machine: Machine) -> Option<Disconnected> {
        if !self.machines.permits(machine) {
            return Some(Disconnected {
                reason: format!(
                    "{} cannot open work on other members.",
                    crate::search::capitalized(&self.machines.name(Machine::HERE))
                ),
                outage: Outage::Refused,
            });
        }
        self.each.get(&machine)?.down.clone()
    }

    /// `None` until the daemon has said something of what it offers.
    pub fn offered(&self, machine: Machine) -> Option<DaemonOffer> {
        self.offers.of(machine)
    }

    fn offered_mut<T>(&mut self, machine: Machine, change: impl FnOnce(&mut DaemonOffer) -> T) -> T {
        self.daemon(machine);
        self.offers.change(machine, change)
    }

    /// Shared with whatever reads what the daemons offer.
    pub fn offers(&self) -> Offers {
        self.offers.clone()
    }

    /// As the daemon last listed them, or why it would not, once asked with [`Daemons::ask_commands`] or told.
    pub fn agent_commands(&self, at: &FolderAt, agent: &str) -> Option<&CommandList> {
        self.commands.list(at, agent)
    }

    /// Of library and native link changes reported by the connected daemons.
    pub fn configuration_revision(&self) -> Revision {
        self.configuration_revision
    }

    /// Of every agent's commands in every folder.
    pub fn commands_revision(&self) -> Revision {
        self.commands.revision()
    }

    /// As [`Self::agent_commands`] says, of every folder and agent.
    pub(crate) fn every_agent_commands(&self) -> HashMap<(FolderAt, String), CommandList> {
        self.commands.every()
    }

    /// Shared with whatever names a model.
    pub fn models(&self) -> Catalog {
        self.models.clone()
    }

    /// Which projects are one, as the daemons last said.
    pub fn grouping(&self) -> Grouping {
        self.grouping.clone()
    }

    /// Asks the machine's daemon which repository each of its projects is of, which [`Self::grouping`] then follows.
    /// The daemon reads every project's folder to answer, so while it has yet to, it is asked only once more, after it
    /// does.
    fn ask_repositories(&self, machine: Machine) {
        if self.grouping.ask_after(machine, |asked| self.awaits(asked)) {
            return;
        }
        let listed = move |daemons: &mut Daemons, ticket, listed: Result<Vec<ProjectRepository>, Failure>| {
            if daemons.grouping.answered(machine, ticket, &listed.unwrap_or_default()) {
                daemons.ask_repositories(machine);
            }
        };
        self.grouping.asking(machine, self.call_quietly(machine, request::Repositories {}, listed).ok());
    }

    /// Shared with whatever names a machine.
    pub fn machines(&self) -> Machines {
        self.machines.clone()
    }

    /// The machine a thread without a project starts on, of those up that offer one and are not [`Self::avoided`]:
    /// this one, else `on`, else the only one. Where this machine is avoided, it is `on`, else the first of the others
    /// by name.
    pub fn starts_alone(&self, on: Machine) -> Option<Machine> {
        let offers = |machine: &Machine| {
            self.up(*machine) && self.offered(*machine).is_some_and(|offered| offered.scratch.is_some())
        };
        let avoided = self.avoided();
        let taken: Vec<_> =
            self.machines.all().into_iter().filter(offers).filter(|machine| !avoided.contains(machine)).collect();
        if !avoided.contains(&Machine::HERE) {
            let first = [Machine::HERE, on].into_iter().find(|machine| taken.contains(machine));
            return first.or(if let [only] = taken[..] { Some(only) } else { None });
        }
        taken.into_iter().min_by_key(|machine| (*machine != on, self.machines.name(*machine).to_lowercase()))
    }

    /// Only an agent that takes the user's choice lists its models, and each is asked once.
    pub fn ask_models(&mut self, machine: Machine, agent: String) {
        if self.offers.chooses(machine, &agent)
            && !self.models.asked(machine, &agent)
            && self
                .await_answer(machine, request::Models { agent: agent.clone() }.into(), Awaited::Models(agent.clone()))
                .is_some()
        {
            self.models.ask(machine, agent);
        }
    }

    /// The commands and skills the agent offers in the folder, held in [`Daemons::agent_commands`] once listed and
    /// whenever the daemon lists them again. Asked only where none are held or they are stale, and not while asked; a
    /// refusal is held as the list, and goes stale sooner.
    pub fn ask_commands(&mut self, at: FolderAt, agent: String) {
        if !self.commands.due(&at, &agent, |asked| self.awaits(asked)) {
            return;
        }
        let asked = request::Commands { agent: agent.clone(), folder: at.folder.clone() };
        let (machine, folder, named) = (at.machine, at.clone(), agent.clone());
        let listed = move |daemons: &mut Daemons, _, commands: Result<CommandList, Failure>| {
            let commands = commands.unwrap_or_else(|refused| CommandList::Unavailable { reason: refused.message });
            daemons.listed_commands(folder, named, commands);
        };
        if let Ok(ticket) = self.call_quietly(machine, asked, listed) {
            self.commands.asked(at, agent, ticket);
        }
    }

    /// Whether the daemon was told. Its offer holds the choice once the daemon tells it.
    pub fn let_agents_start_fast(&mut self, machine: Machine, allowed: bool) -> bool {
        self.up(machine) && self.send(machine, request::LetAgentsStartFast { allowed })
    }

    pub fn head(&self, machine: Machine, folder: &str) -> Option<GitStanding> {
        self.each.get(&machine)?.heads.get(folder).cloned()
    }

    /// Of every machine's folders asked about, as [`Self::head`] says.
    pub(crate) fn every_head(&self) -> HashMap<FolderAt, GitStanding> {
        self.every_folder(|daemon| &daemon.heads)
    }

    /// As [`Self::every_head`], of [`Self::branches`].
    pub(crate) fn every_branches(&self) -> HashMap<FolderAt, BranchList> {
        self.every_folder(|daemon| &daemon.branches)
    }

    /// What `of` holds of each machine's folders.
    fn every_folder<T: Clone>(&self, of: impl Fn(&Daemon) -> &HashMap<String, T>) -> HashMap<FolderAt, T> {
        let held = self.each.iter().flat_map(|(machine, daemon)| {
            let at = |folder: &String| FolderAt { machine: *machine, folder: folder.clone() };
            of(daemon).iter().map(move |(folder, held)| (at(folder), held.clone()))
        });
        held.collect()
    }

    /// Of every machine's heads and branches.
    pub(crate) fn git_revision(&self) -> Revision {
        self.git_revision
    }

    pub fn head_unasked(&self) -> bool {
        !self.asked.borrow().values().flat_map(HashMap::values).any(|asked| matches!(asked.awaited, Awaited::Head(_)))
    }

    pub fn ask_head(&mut self, machine: Machine, folder: String) {
        if self.up(machine) {
            self.await_answer(machine, request::Head { folder: folder.clone() }.into(), Awaited::Head(folder));
        }
    }

    pub fn branches(&self, machine: Machine, folder: &str) -> Option<BranchList> {
        self.each.get(&machine)?.branches.get(folder).cloned()
    }

    pub fn ask_branches(&mut self, machine: Machine, folder: String) {
        let asked = |asked: &Asked| matches!(&asked.awaited, Awaited::Branches(asked) if *asked == folder);
        if !self.up(machine) || self.asked.get_mut().get(&machine).is_some_and(|awaited| awaited.values().any(asked)) {
            return;
        }
        self.await_answer(machine, request::Branches { folder: folder.clone() }.into(), Awaited::Branches(folder));
    }

    /// The branch the folder is moving to, until the daemon answers: of a remote branch, the local one it takes.
    pub fn switching(&self, machine: Machine, folder: &str) -> Option<String> {
        self.asked.borrow().get(&machine)?.values().find_map(|asked| match &asked.awaited {
            Awaited::Switch { folder: switching, to } if switching == folder => Some(to.clone()),
            _ => None,
        })
    }

    /// Every folder moving to a branch, as [`Self::switching`] says.
    pub(crate) fn every_switching(&self) -> HashMap<FolderAt, String> {
        let asked = self.asked.borrow();
        let switching = asked.iter().flat_map(|(machine, asked)| {
            asked.values().filter_map(|asked| match &asked.awaited {
                Awaited::Switch { folder, to } => {
                    Some((FolderAt { machine: *machine, folder: folder.clone() }, to.clone()))
                }
                _ => None,
            })
        });
        switching.collect()
    }

    /// Every project being removed, as [`Self::removing`] says.
    pub(crate) fn every_removing(&self) -> HashSet<ProjectAt> {
        let asked = self.asked.borrow();
        let removing = asked.iter().flat_map(|(machine, asked)| {
            asked.values().filter_map(|asked| match asked.awaited {
                Awaited::Removing(id) => Some(ProjectAt::new(*machine, id)),
                _ => None,
            })
        });
        removing.collect()
    }

    /// The project shows as being removed until the daemon replies, which is told under the ticket.
    pub fn remove_project(&self, project: ProjectAt) -> Option<Ticket> {
        let remove = request::RemoveProject { project: project.id }.into();
        let removing = Asked::new(Awaited::Removing(project.id), true);
        self.awaiting(project.machine, remove, removing).map(|request| Ticket::of(project.machine, request))
    }

    pub fn removing(&self, project: ProjectAt) -> bool {
        let asked = self.asked.borrow();
        let awaited = asked.get(&project.machine).into_iter().flat_map(|asked| asked.values());
        awaited.into_iter().any(|asked| matches!(asked.awaited, Awaited::Removing(id) if id == project.id))
    }

    /// Moves the folder's checkout to `branch`, or with `create` to a new branch of that name at its commit. The
    /// folder shows as switching to it until the daemon answers, which it does under the ticket once the switch is
    /// done or refused, its head having changed with it. If the connection ends first, the folder no longer shows as
    /// switching and the ticket is among those [`DroppedConnection`] says go unanswered.
    pub fn switch(
        &mut self,
        machine: Machine,
        folder: String,
        branch: String,
        create: bool,
    ) -> Result<Ticket, NotSent> {
        let to = match self.branches(machine, &folder) {
            Some(BranchList::Listed { branches }) => {
                branches.iter().find(|listed| listed.name == branch).map(|listed| listed.local_name().to_owned())
            }
            _ => None,
        };
        let to = to.unwrap_or_else(|| branch.clone());
        let switch = request::Switch { folder: folder.clone(), branch, create }.into();
        let request = self.await_told(machine, switch, Awaited::Switch { folder, to }).ok_or(NotSent::Down)?;
        Ok(Ticket::of(machine, request))
    }
}
