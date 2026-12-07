//! What a client knows of each machine's daemon, and what it owes it: whether the link is up, what the daemon offers,
//! the models its agents list, the group's machines, the Git standing of the folders asked about, the one copy of each
//! thread followed, what was asked and awaits its answer, and what was sent that the daemon has yet to show it took.
//! Everything sent to a daemon goes through here. Whenever its [`crate::inbox::Waker`] wakes the app, the app takes
//! what was heard through [`Daemons::next`], on its own thread, which applies it and says what changed.

use crate::catch_up::same;
use crate::change::{Change, ThreadChange};
use crate::comments::{self, Comment, MessageContext};
use crate::drafts::Drafts;
use crate::group::{GroupKey, Grouping};
use crate::inbox::Inbox;
use crate::link::{Disconnected, Heard, MachinesReply, Transport, asking, next_request};
use crate::machine::{self, FolderAt, Machine, Machines, MachinesChange, ProjectAt, ThreadAt};
use crate::models::Catalog;
use crate::new_thread::{self, NewThread};
use crate::response::{self, Response};
use crate::schedules::Schedules;
use crate::thread_list::ListCopy;
use crate::unsent::{
    Draft, DraftOf, Edit, EditEnd, EditTakenUp, KeptMessage, Start, StartChoice, Unsent, Whose, above,
};
use lithium_protocol::machines::{MachinesRequest, Member, ReachableBy, UnusedCode};
use lithium_protocol::{
    Account, BranchList, ClientLine, ClientMessage, CommandList, DaemonLine, DaemonMessage, Defaults, GitStanding,
    ItemId, Project, ProjectId, RememberedChoice, RequestId, RuntimeMode, Selection, SendId, Thread, ThreadEvent,
    ThreadId, Upload, Writer,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;

pub struct Daemons {
    /// Borrowed only while it sends, so that a view reading the session can send through it.
    transport: RefCell<Box<dyn Transport>>,
    inbox: Inbox,
    each: HashMap<Machine, Daemon>,
    offers: Offers,
    models: Catalog,
    /// As each daemon last listed them, by folder and agent.
    commands: HashMap<(FolderAt, String), CommandList>,
    machines: Machines,
    /// Of each machine's current connection, which alone answers them, by the id each answer carries. Borrowed only
    /// while asking, so that a view reading the session can ask through it.
    asked: RefCell<HashMap<Machine, HashMap<RequestId, Awaited>>>,
    unsent: Unsent,
    grouping: Grouping,
    list: ListCopy,
    pub(crate) schedules: Schedules,
    /// What changed of the copy as the messages taken were folded in, told before anything more is taken.
    changed: VecDeque<Change>,
    /// The reason the daemon gave for not making the new thread last started.
    start_refused: Option<String>,
    /// Each machine that left the group, whose dropped link is told before anything more.
    went: VecDeque<Gone>,
    reachability: Option<Reachability>,
    machines_listed: Option<MachinesListed>,
}

#[derive(Default)]
struct Daemon {
    down: Option<Disconnected>,
    heads: HashMap<String, GitStanding>,
    branches: HashMap<String, BranchList>,
    /// The copy of each thread something on screen draws from. Kept while the link is down, so that the next
    /// connection is asked for each again.
    followed: HashMap<ThreadId, ThreadCopy>,
    /// Those the current connection follows. Nothing about a thread is sent until its connection follows it, as a
    /// daemon that came back on other state may have another conversation under the same number.
    following: HashSet<ThreadId>,
    /// In the order sent, each settled once the thread holds its `send_id`. Until then this is the only record of them.
    submitted: HashMap<ThreadId, Vec<SubmittedMessage>>,
    /// Carried by each message sent from the thread's page until the daemon takes one that carried it.
    chosen: HashMap<ThreadId, Selection>,
    /// The prompt of the message each was rewound to before, which goes back to the box once the thread is rewound.
    rewinding: HashMap<(ThreadId, ItemId), String>,
    /// Of each thread followed when the link dropped that the daemon did not open again, until the app lets it go.
    not_reopened: HashMap<ThreadId, NotReopened>,
    /// The reason the daemon last gave for not stopping each task.
    not_stopped: HashMap<(ThreadId, u32), String>,
    /// The reason the daemon gave for not keeping each message, which went back to its thread's box.
    not_kept: HashMap<(ThreadId, SendId), String>,
    /// Why the daemon last did not edit or remove each message waiting.
    not_changed: HashMap<(ThreadId, ItemId), NotChanged>,
}

/// What the daemon did not do to a message waiting, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotChanged {
    /// The edit is back in the thread's box.
    Edit(String),
    Removal(String),
}

/// How this machine's daemon may be reached by the group, and where it listens.
#[derive(Clone, Debug, PartialEq)]
pub struct Reachability {
    pub by: ReachableBy,
    pub listening: Vec<SocketAddr>,
}

/// The group as this machine's daemon last listed it. `members` leaves out this machine; `dialed_at` is empty where
/// the group cannot dial it; `codes` are those still good and unused, oldest first.
#[derive(Clone, Debug, PartialEq)]
pub struct MachinesListed {
    pub members: Vec<Member>,
    pub dialed_at: Vec<SocketAddr>,
    pub codes: Vec<UnusedCode>,
}

/// Why the daemon did not open again a thread followed when the link dropped.
#[derive(Clone, Debug)]
pub enum NotReopened {
    Refused(String),
    /// What it holds under the thread's number is this other conversation, which is held in its place once the app
    /// lets the thread go.
    Another(Box<Thread>),
}

impl Daemon {
    /// A choice carried by a message the daemon took is from then what the thread runs on, so it is no longer held
    /// here.
    fn settle(&mut self, thread: ThreadId, holds: impl Fn(SendId) -> bool) {
        let Some(submitted) = self.submitted.get_mut(&thread) else { return };
        let chosen = self.chosen.get(&thread);
        let mut carried = false;
        submitted.retain(|submitted| {
            let taken = holds(submitted.send_id);
            carried |= taken && chosen.is_some() && submitted.selection.as_ref() == chosen;
            !taken
        });
        if carried {
            self.chosen.remove(&thread);
        }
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

/// What a request still to be answered is awaited for.
enum Awaited {
    /// By a command, whose answers are each told as a [`Response`] until the last, and which is told under its ticket
    /// if the connection ends first.
    Command,
    /// As [`Awaited::Command`], of a command whose answers the library also folds.
    Folding,
    /// As [`Awaited::Folding`], of the thread's opening; asked again, it is not asked twice.
    Opening(ThreadId),
    /// As [`Awaited::Folding`], of a fork of a thread.
    Fork,
    /// Of a thread followed when the link dropped.
    Again(ThreadId),
    /// The page asks again only once this is answered.
    Head,
    Branches(String),
    /// With the name the branch shows by until the daemon answers.
    Switch {
        folder: String,
        shown: String,
    },
    Models(String),
    /// Answered only if refused; done, the thread shows it.
    Rewind(ThreadId, ItemId),
    /// Of the new thread held in [`Unsent`], whose first message is handed once the app says what it runs on.
    Start,
    /// Beside `parent`, with the message it is sent first, which goes back to the parent's box if it is not made.
    SideChat(ThreadId, Option<SubmittedMessage>),
    /// As [`Awaited::Folding`], of the project being removed.
    Removing(ProjectId),
}

/// Whether a request's answers are told as responses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Read {
    Not,
    /// Each answer, none of which the library folds.
    Answers,
    /// Each answer, which the library may also fold, leaving out of the response what it folded.
    Folded,
}

impl Awaited {
    fn read(&self) -> Read {
        match self {
            Self::Command => Read::Answers,
            Self::Folding
            | Self::Removing(_)
            | Self::Opening(_)
            | Self::Fork
            | Self::SideChat(..)
            | Self::Rewind(..) => Read::Folded,
            Self::Again(_) | Self::Head | Self::Branches(_) | Self::Switch { .. } | Self::Models(_) | Self::Start => {
                Read::Not
            }
        }
    }
}

/// Whether the message, unless it answers what the app asked under a ticket, is folded and told only as the changes
/// it made, so that the app acts on it once, as it hears each change.
fn told_as_changes(message: &DaemonMessage) -> bool {
    matches!(
        message,
        DaemonMessage::Opened { .. }
            | DaemonMessage::Refused { .. }
            | DaemonMessage::Snapshot { .. }
            | DaemonMessage::NotStopped { .. }
            | DaemonMessage::List { .. }
            | DaemonMessage::NotLoaded { .. }
            | DaemonMessage::Listed { .. }
            | DaemonMessage::Unlisted { .. }
            | DaemonMessage::ProjectListed { .. }
            | DaemonMessage::ProjectUnlisted { .. }
            | DaemonMessage::Repositories { .. }
            | DaemonMessage::NotKept { .. }
            | DaemonMessage::NotChanged { .. }
            | DaemonMessage::Gone { .. }
            | DaemonMessage::Reachability { .. }
            | DaemonMessage::Machines { .. }
    )
}

/// The one copy of a thread followed, with every event the daemon sends of it folded in once. Clones share it, so a
/// view that holds one reads the thread as the daemon last told it.
#[derive(Clone, Debug)]
pub struct ThreadCopy(Rc<RefCell<Arc<Thread>>>);

impl ThreadCopy {
    fn new(thread: Thread) -> Self {
        Self(Rc::new(RefCell::new(Arc::new(thread))))
    }

    /// The thread as it stands, which no later event changes. An event folded in while a snapshot is still held
    /// copies the thread, so one is read and let go rather than kept.
    pub fn read(&self) -> Arc<Thread> {
        self.0.borrow().clone()
    }

    fn change(&self, change: impl FnOnce(&mut Thread)) {
        change(Arc::make_mut(&mut self.0.borrow_mut()));
    }

    fn replace(&self, thread: &Thread) {
        self.change(|held| held.clone_from(thread));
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

/// Sent again under the same `send_id` to each new connection until the daemon shows it took it; the daemon drops a
/// repeat.
pub(crate) struct SubmittedMessage {
    pub send_id: SendId,
    /// As typed, without its contexts.
    pub text: String,
    pub files: Vec<Upload>,
    pub contexts: Vec<MessageContext>,
    pub selection: Option<Selection>,
    /// Joins this turn if it still runs, and else waits for its own.
    pub steer: Option<ItemId>,
    pub handed: bool,
}

impl SubmittedMessage {
    pub(crate) fn message(&self, thread: ThreadId) -> ClientMessage {
        let (send_id, selection, steer) = (self.send_id, self.selection.clone(), self.steer);
        let text = comments::sent(&self.text, &self.contexts);
        ClientMessage::Send { thread, text, send_id, selection, steer, attachments: self.files.clone() }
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
    pub accounts: Vec<Account>,
    pub writer: Option<WriterOffer>,
    /// Threads without a project are known by starting in it.
    pub scratch: Option<String>,
}

/// The writer the daemon uses, and the agents it offers to write with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriterOffer {
    pub writer: Writer,
    pub writers: Vec<String>,
}

impl DaemonOffer {
    pub fn name_of(&self, agent: &str) -> String {
        let account = self.accounts.iter().find(|account| account.id == agent);
        account.map_or(agent, |account| account.name.as_str()).to_owned()
    }

    /// The accounts of the agent's provider, the agent's own among them.
    pub fn provider_accounts(&self, agent: &str) -> Vec<Account> {
        let provider = self.accounts.iter().find(|account| account.id == agent).map(|account| &account.provider);
        self.accounts.iter().filter(|account| Some(&account.provider) == provider).cloned().collect()
    }

    /// `own` is included so that the built-in test agent is offered only where it was asked for.
    pub fn offered_to_choose(&self, own: Option<&str>) -> Vec<String> {
        let offered =
            |agent: &&String| Some(agent.as_str()) == own || self.accounts.iter().any(|account| account.id == **agent);
        self.choosing.iter().filter(offered).cloned().collect()
    }

    pub fn names(&self) -> BTreeMap<String, String> {
        self.accounts.iter().map(|account| (account.id.clone(), account.name.clone())).collect()
    }
}

/// What each machine's daemon offers. Clones share it, so a view that holds one reads what the daemon last said.
#[derive(Clone, Debug, Default)]
pub struct Offers(Rc<RefCell<HashMap<Machine, DaemonOffer>>>);

impl Offers {
    /// `None` until anything is known of the machine's daemon.
    pub fn of(&self, machine: Machine) -> Option<DaemonOffer> {
        self.0.borrow().get(&machine).cloned()
    }

    /// Of the machine's daemon, as it last listed them.
    pub fn accounts(&self, machine: Machine) -> Vec<Account> {
        self.0.borrow().get(&machine).map(|offer| offer.accounts.clone()).unwrap_or_default()
    }

    /// Whether `folder` is the machine's daemon's scratch folder, the project of threads without one.
    pub fn is_scratch(&self, machine: Machine, folder: &str) -> bool {
        self.0.borrow().get(&machine).is_some_and(|offer| offer.scratch.as_deref() == Some(folder))
    }

    /// Whether the machine's daemon lets the user choose the agent's model and settings.
    pub fn chooses(&self, machine: Machine, agent: &str) -> bool {
        self.0.borrow().get(&machine).is_some_and(|offer| offer.choosing.iter().any(|chooses| chooses == agent))
    }

    /// Whether `folder` is the one the machine's daemon keeps threads without a project in.
    pub(crate) fn scratch_is(&self, machine: Machine, folder: &str) -> bool {
        self.0.borrow().get(&machine).and_then(|offer| offer.scratch.as_deref()) == Some(folder)
    }

    fn change<T>(&self, machine: Machine, change: impl FnOnce(&mut DaemonOffer) -> T) -> T {
        change(self.0.borrow_mut().entry(machine).or_default())
    }
}

/// What a daemon's message changed of what is held here.
pub enum ReceiveOutcome {
    Nothing,
    /// What the page draws from: what a machine offers, the models an agent lists, a folder's Git standing.
    Facts,
    /// As [`ReceiveOutcome::Facts`], and the switch of a folder's branch asked from here is over. `branch` is the name
    /// it showed by meanwhile.
    Switched(String),
    /// The message answers what the app asked under this ticket, or, with `None`, nothing the app asked.
    Answered(Option<Ticket>),
    /// The message answers, or tells how far along is, what the app sent under this ticket through
    /// [`Daemons::request`].
    Requested(Ticket),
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
    Said {
        machine: Machine,
        message: Box<DaemonMessage>,
        outcome: ReceiveOutcome,
    },
    /// What the daemon answered to the command that gave out `ticket`.
    Response {
        ticket: Ticket,
        response: Response,
    },
    /// Something the library holds changed, which the app reads again.
    Changed(Change),
    /// Whatever the connection was asked or sent and had yet to answer or take is in `dropped`.
    Dropped {
        machine: Machine,
        disconnected: Disconnected,
        dropped: DroppedConnection,
    },
    /// The new connection has been asked for the list, and for each thread followed.
    Reconnected(Machine),
}

impl Daemons {
    /// `inbox` is the one `transport` tells what it hears.
    /// `drafts` keeps each thread's draft past the app.
    pub fn new(transport: Box<dyn Transport>, inbox: Inbox, machines: Machines, drafts: Drafts) -> Self {
        let offers = Offers::default();
        Self {
            transport: RefCell::new(transport),
            inbox,
            each: HashMap::new(),
            grouping: Grouping::new(offers.clone()),
            offers,
            models: Catalog::default(),
            commands: HashMap::new(),
            machines,
            asked: RefCell::default(),
            unsent: Unsent::new(drafts),
            list: ListCopy::default(),
            schedules: Schedules::default(),
            changed: VecDeque::new(),
            start_refused: None,
            went: VecDeque::new(),
            reachability: None,
            machines_listed: None,
        }
    }

    /// Whether the message was handed to the link, which it is not while the link is down.
    pub(crate) fn send(&self, machine: Machine, message: ClientMessage) -> bool {
        self.sent(machine, message).is_some()
    }

    /// The id every answer to the message carries, once handed to the link.
    fn sent(&self, machine: Machine, message: ClientMessage) -> Option<RequestId> {
        let id = next_request();
        self.transport.borrow_mut().send(machine, ClientLine { id, message }).then_some(id)
    }

    /// The oldest thing heard that waits, applied, or `None` once what waited at the first call since the last `None`
    /// is all taken; anything heard after that first call wakes the app again. `shown` is the thread on screen, which a
    /// connection that came back is asked for first.
    pub fn next(&mut self, shown: Option<ThreadAt>) -> Option<Notice> {
        loop {
            if let Some(Gone { machine, disconnected, dropped }) = self.went.pop_front() {
                return Some(Notice::Dropped { machine, disconnected, dropped });
            }
            if let Some(change) = self.changed.pop_front() {
                return Some(Notice::Changed(change));
            }
            let (machine, heard) = self.inbox.take()?;
            // Heard of a link that ended as its machine was forgotten.
            if !self.machines.has(machine) {
                continue;
            }
            return Some(match heard {
                Heard::Said(line) => match self.said(machine, *line) {
                    Some(notice) => notice,
                    None => continue,
                },
                Heard::Dropped(disconnected) => {
                    let dropped = self.disconnected(machine, disconnected.clone());
                    Notice::Dropped { machine, disconnected, dropped }
                }
                Heard::Reconnected => {
                    self.reconnected(machine);
                    self.follow_again(machine, shown.filter(|shown| shown.machine == machine).map(|shown| shown.id));
                    self.ask_start(machine);
                    self.follow_schedules_again(machine);
                    Notice::Reconnected(machine)
                }
                Heard::Machines(MachinesReply { request, answer }) => Notice::Response {
                    ticket: Ticket::apart(RequestId(request)),
                    response: response::machines::read(answer),
                },
            });
        }
    }

    /// Of a command the daemon answers, the ticket its answers come back under, each as a [`Notice::Said`], once handed
    /// to the link.
    pub(crate) fn command(&self, machine: Machine, message: ClientMessage) -> Result<Ticket, NotSent> {
        self.request(machine, message).ok_or(NotSent::Down)
    }

    /// Of a fork, the ticket its answer is told under as a [`Notice::Response`], once handed to the link. The thread it
    /// makes is held and followed.
    pub(crate) fn ask_fork(&self, machine: Machine, message: ClientMessage) -> Result<Ticket, NotSent> {
        let request = self.awaiting(machine, message, Awaited::Fork).ok_or(NotSent::Down)?;
        Ok(Ticket::of(machine, request))
    }

    /// As [`Self::command`], and each answer is told as a [`Notice::Response`]. If the connection ends first, the ticket
    /// is among those [`DroppedConnection`] says go unanswered.
    pub(crate) fn command_read(&self, machine: Machine, message: ClientMessage) -> Result<Ticket, NotSent> {
        let request = self.awaiting(machine, message, Awaited::Command).ok_or(NotSent::Down)?;
        Ok(Ticket::of(machine, request))
    }

    /// As [`Self::command_read`], of a command whose answers the library also folds, telling what it folded as changes.
    pub(crate) fn command_folded(&self, machine: Machine, message: ClientMessage) -> Result<Ticket, NotSent> {
        let request = self.awaiting(machine, message, Awaited::Folding).ok_or(NotSent::Down)?;
        Ok(Ticket::of(machine, request))
    }

    /// Applied, and told as a [`Response`] where it answers a command whose answers are read. An event of a thread is
    /// told only as what it changed of the copy of a thread followed, as [`Notice::Changed`], and so is any other
    /// message [`told_as_changes`] that answers no ticket. `None` where it is told only as changes.
    fn said(&mut self, machine: Machine, DaemonLine { request, message }: DaemonLine) -> Option<Notice> {
        let read = request.map(|request| (request, self.reads(machine, request)));
        let (told, outcome) = (self.changed.len(), self.receive(machine, request, &message));
        if let DaemonMessage::Event { .. } = message {
            return None;
        }
        let message = Box::new(message);
        let Some((request, read)) = read.filter(|(_, read)| *read != Read::Not) else {
            if matches!(outcome, ReceiveOutcome::Nothing) && told_as_changes(&message) {
                return None;
            }
            return Some(Notice::Said { machine, message, outcome });
        };
        // Read, an answer the library folds would never reach what folds it again outside the library, such as an app's
        // list, unless the request is one whose answers are read as well as folded.
        let folded = (!matches!(outcome, ReceiveOutcome::Requested(_) | ReceiveOutcome::Nothing)
            || self.changed.len() > told)
            && !matches!(*message, DaemonMessage::Refused { .. });
        if cfg!(debug_assertions) && folded && read != Read::Folded {
            panic!("a command whose answer is folded was sent to be read: {message:?}");
        }
        Some(match Response::read(message) {
            Ok(response) => {
                if response.last() {
                    self.answered(machine, Some(request));
                }
                Notice::Response { ticket: Ticket::of(machine, request), response }
            }
            Err(message) => Notice::Said { machine, message, outcome },
        })
    }

    /// Of a ticket whose answers are read, that they no longer are, as nothing waits on them. Any still to come is told
    /// as [`Notice::Said`], as an answer to a command whose answers are not read is.
    pub fn stop_reading(&mut self, ticket: Ticket) {
        let Some(machine) = ticket.link() else { return };
        let read = |asked: &Awaited| matches!(asked, Awaited::Command | Awaited::Folding | Awaited::Removing(_));
        self.answered_if(machine, Some(RequestId(ticket.request)), read);
    }

    /// Whether the request's answers are read into responses.
    fn reads(&self, machine: Machine, request: RequestId) -> Read {
        let asked = self.asked.borrow();
        asked.get(&machine).and_then(|asked| asked.get(&request)).map_or(Read::Not, Awaited::read)
    }

    /// Of a command the daemon does not answer, once handed to the link.
    pub(crate) fn tell(&self, machine: Machine, message: ClientMessage) -> Result<(), NotSent> {
        self.send(machine, message).then_some(()).ok_or(NotSent::Down)
    }

    /// Of a command about the group, asked of this machine's daemon on a connection of its own, the ticket its one
    /// answer comes back under. It is always sent: a connection that cannot be made, or that ends before the daemon
    /// answers, is told as that answer.
    pub(crate) fn ask_group(&self, asked: MachinesRequest) -> Ticket {
        let ticket = Ticket::apart(next_request());
        self.transport.borrow_mut().ask_machines(ticket.request, asked);
        ticket
    }

    /// The ticket every answer to the request comes back under, once handed to the link.
    fn request(&self, machine: Machine, message: ClientMessage) -> Option<Ticket> {
        self.sent(machine, message).map(|request| Ticket::of(machine, request))
    }

    /// As [`Self::request`], and awaited until it is answered or `awaited` otherwise ends.
    fn await_answer(&mut self, machine: Machine, message: ClientMessage, awaited: Awaited) -> Option<RequestId> {
        self.daemon(machine);
        self.awaiting(machine, message, awaited)
    }

    fn awaiting(&self, machine: Machine, message: ClientMessage, awaited: Awaited) -> Option<RequestId> {
        let id = self.sent(machine, message)?;
        self.offers.change(machine, |_| ());
        self.asked.borrow_mut().entry(machine).or_default().insert(id, awaited);
        Some(id)
    }

    /// What the request the message answers was awaited for, which it no longer is.
    fn answered(&mut self, machine: Machine, request: Option<RequestId>) -> Option<Awaited> {
        self.asked.get_mut().get_mut(&machine)?.remove(&request?)
    }

    /// As [`Self::answered`], for a request that `last` says this message answers for the last time.
    fn answered_if(
        &mut self,
        machine: Machine,
        request: Option<RequestId>,
        last: impl Fn(&Awaited) -> bool,
    ) -> Option<Awaited> {
        let (asked, id) = (self.asked.get_mut().get_mut(&machine)?, request?);
        asked.get(&id).is_some_and(last).then(|| asked.remove(&id)).flatten()
    }

    fn daemon(&mut self, machine: Machine) -> &mut Daemon {
        self.offers.change(machine, |_| ());
        self.each.entry(machine).or_default()
    }

    fn receive(&mut self, machine: Machine, request: Option<RequestId>, message: &DaemonMessage) -> ReceiveOutcome {
        match message {
            DaemonMessage::List { agents, choosing, accounts, remembered, projects, threads } => {
                self.daemon(machine);
                self.list.change(|list| list.replace(machine, projects, threads));
                self.changed.push_back(Change::List(machine));
                self.offer(machine, |offered| {
                    offered.agent_names.clone_from(agents);
                    offered.choosing.clone_from(choosing);
                    offered.remembered.clone_from(remembered);
                    offered.accounts.clone_from(accounts);
                });
                self.ask_repositories(machine);
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Schedules { tasks, time_zone } => {
                if self.schedules.told(machine, tasks, time_zone) {
                    self.changed.push_back(Change::Schedules(machine));
                }
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Accounts { agents, choosing, accounts } => {
                self.offer(machine, |offered| {
                    offered.agent_names.clone_from(agents);
                    offered.choosing.clone_from(choosing);
                    offered.accounts.clone_from(accounts);
                });
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Scratch { folder } => {
                if self.offered_mut(machine, |offered| std::mem::replace(&mut offered.scratch, folder.clone()))
                    != *folder
                {
                    self.changed.push_back(Change::Scratch(machine));
                }
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Writer { writer, writers } => {
                self.offer(machine, |offered| {
                    offered.writer = Some(WriterOffer { writer: writer.clone(), writers: writers.clone() })
                });
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Remembered { agent, remembered } => {
                self.offer(machine, |offered| {
                    offered.remembered.insert(agent.clone(), remembered.clone());
                    offered.last_agent = Some(agent.clone());
                });
                ReceiveOutcome::Nothing
            }
            DaemonMessage::NewThreads { mode, agent } => {
                self.offer(machine, |offered| (offered.default_mode, offered.last_agent) = (*mode, agent.clone()));
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Models { agent, models } => {
                self.answered(machine, request);
                self.models.listed(machine, agent.clone(), models.clone());
                self.changed.push_back(Change::Models { machine, agent: agent.clone() });
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Commands { agent, folder, commands } => {
                let at = FolderAt { machine, folder: folder.clone() };
                self.commands.insert((at.clone(), agent.clone()), commands.clone());
                self.changed.push_back(Change::Commands { at, agent: agent.clone() });
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Head { folder, standing } => {
                // A switch is answered by the folder's head and then by its end.
                self.answered_if(machine, request, |asked| matches!(asked, Awaited::Head));
                let heads = &mut self.daemon(machine).heads;
                match heads.insert(folder.clone(), standing.clone()).as_ref() == Some(standing) {
                    true => ReceiveOutcome::Nothing,
                    false => ReceiveOutcome::Facts,
                }
            }
            DaemonMessage::Branches { folder, listed } => {
                self.answered(machine, request);
                self.daemon(machine).branches.insert(folder.clone(), listed.clone());
                ReceiveOutcome::Facts
            }
            DaemonMessage::Switched { .. } => match self.answered(machine, request) {
                Some(Awaited::Switch { shown, .. }) => ReceiveOutcome::Switched(shown),
                _ => ReceiveOutcome::Facts,
            },
            DaemonMessage::NotRewound { .. } => {
                self.answered(machine, request);
                ReceiveOutcome::Nothing
            }
            DaemonMessage::NotStopped { thread, task, reason } => {
                self.daemon(machine).not_stopped.insert((*thread, *task), reason.clone());
                self.changed.push_back(Change::NotStopped { at: ThreadAt::new(machine, *thread), task: *task });
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Event { thread, event } => {
                let Some(daemon) = self.each.get_mut(&machine) else { return ReceiveOutcome::Nothing };
                // Besides the daemon's whole copy, only a waiting message settles what was handed to the daemon.
                if let ThreadEvent::MessageWaiting { send_id: Some(taken), .. } = event {
                    daemon.settle(*thread, |send_id| send_id == *taken);
                }
                if let Some(held) = daemon.followed.get(thread) {
                    held.change(|held| held.apply(event));
                    let at = ThreadAt::new(machine, *thread);
                    self.changed.push_back(Change::Thread { at, change: ThreadChange::of(event) });
                }
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Snapshot { thread } => {
                let Some(daemon) = self.each.get_mut(&machine) else { return ReceiveOutcome::Nothing };
                let Some(held) = daemon.followed.get(&thread.id) else { return ReceiveOutcome::Nothing };
                held.replace(thread);
                daemon.settle(thread.id, |send_id| thread.holds(send_id));
                let at = ThreadAt::new(machine, thread.id);
                self.changed.push_back(Change::Thread { at, change: ThreadChange::Whole });
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Opened { thread } => {
                let id = ThreadAt::new(machine, thread.id);
                let asked = self.answered(machine, request);
                let daemon = self.daemon(machine);
                daemon.following.insert(thread.id);
                if let Some(Awaited::Again(_)) = asked
                    && let Some(held) = daemon.followed.get(&thread.id)
                {
                    if !same(&held.read(), thread) {
                        daemon.not_reopened.insert(thread.id, NotReopened::Another(Box::new(thread.clone())));
                        self.changed.push_back(Change::NotReopened(id));
                        return ReceiveOutcome::Nothing;
                    }
                    held.replace(thread);
                    daemon.settle(thread.id, |send_id| thread.holds(send_id));
                    self.resend(id);
                    self.changed.push_back(Change::Thread { at: id, change: ThreadChange::Reopened });
                    return ReceiveOutcome::Nothing;
                }
                match daemon.followed.get(&thread.id) {
                    Some(held) => held.replace(thread),
                    None => {
                        daemon.followed.insert(thread.id, ThreadCopy::new(thread.clone()));
                        self.unsent.read(id, thread.started_by);
                    }
                }
                if let Some(Awaited::Start) = asked {
                    self.unsent.carry_new(id);
                    self.started(id);
                    self.changed.push_back(Change::Started(id));
                    return ReceiveOutcome::Nothing;
                }
                if let Some(Awaited::SideChat(_, Some(first))) = asked {
                    self.hand(id, first);
                }
                self.changed.push_back(Change::Thread { at: id, change: ThreadChange::Held });
                ReceiveOutcome::Answered(request.map(|request| Ticket::of(machine, request)))
            }
            DaemonMessage::Refused { reason } => match self.answered(machine, request) {
                Some(Awaited::Again(thread)) => {
                    self.daemon(machine).not_reopened.insert(thread, NotReopened::Refused(reason.clone()));
                    self.changed.push_back(Change::NotReopened(ThreadAt::new(machine, thread)));
                    ReceiveOutcome::Nothing
                }
                Some(Awaited::Start) => {
                    self.give_start_back();
                    self.start_refused = Some(reason.clone());
                    self.changed.push_back(Change::NotStarted);
                    ReceiveOutcome::Nothing
                }
                Some(Awaited::SideChat(parent, first)) => {
                    self.give_back(ThreadAt::new(machine, parent), first.into_iter().collect());
                    ReceiveOutcome::Answered(request.map(|request| Ticket::of(machine, request)))
                }
                _ => ReceiveOutcome::Answered(request.map(|request| Ticket::of(machine, request))),
            },
            DaemonMessage::Listed { thread } => {
                self.list.change(|list| list.list(machine, thread));
                self.changed.push_back(Change::Summary(ThreadAt::new(machine, thread.id)));
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Unlisted { thread } => {
                self.unlist(machine, *thread);
                ReceiveOutcome::Nothing
            }
            DaemonMessage::NotLoaded { threads } => {
                self.list.change(|list| list.not_loaded(machine, threads));
                self.changed.push_back(Change::NotLoaded(machine));
                ReceiveOutcome::Nothing
            }
            DaemonMessage::ProjectListed { project } => {
                self.list_project(machine, project);
                self.ask_repositories(machine);
                ReceiveOutcome::Nothing
            }
            DaemonMessage::ProjectUnlisted { project } => {
                self.unlist_project(machine, *project);
                ReceiveOutcome::Nothing
            }
            // Read as responses where they answer, and folded here, as they are also told, under no request, of what
            // another client asked.
            DaemonMessage::Project { project } => {
                self.list_project(machine, project);
                ReceiveOutcome::Nothing
            }
            DaemonMessage::ProjectRemoved { project } => {
                self.unlist_project(machine, *project);
                ReceiveOutcome::Nothing
            }
            // Gone on the answer, as an app shows it gone, not only when the `Unlisted` that follows comes.
            DaemonMessage::Deleted { thread, .. } => {
                self.unlist(machine, *thread);
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Organized { .. } => ReceiveOutcome::Nothing,
            DaemonMessage::Gone { thread } => {
                if let Some(daemon) = self.each.get_mut(&machine) {
                    daemon.following.remove(thread);
                }
                self.changed.push_back(Change::Gone(ThreadAt::new(machine, *thread)));
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Browsed { .. }
            | DaemonMessage::Files { .. }
            | DaemonMessage::Found { .. }
            | DaemonMessage::Diff { .. }
            | DaemonMessage::NoDiff { .. }
            | DaemonMessage::PullRequest { .. }
            | DaemonMessage::NoPullRequest { .. }
            | DaemonMessage::PullRequestDiff { .. }
            | DaemonMessage::NoPullRequestDiff { .. }
            | DaemonMessage::PullRequestActed { .. }
            | DaemonMessage::PullRequestNotActed { .. }
            | DaemonMessage::GitStatus { .. }
            | DaemonMessage::NoGitStatus { .. }
            | DaemonMessage::GitProgress { .. }
            | DaemonMessage::GitActed { .. }
            | DaemonMessage::GitFailed { .. }
            | DaemonMessage::File { .. }
            | DaemonMessage::NoFile { .. }
            | DaemonMessage::Linear { .. }
            | DaemonMessage::ScheduleActed { .. }
            | DaemonMessage::Terminal { .. } => match request {
                Some(request) => ReceiveOutcome::Requested(Ticket::of(machine, request)),
                None => ReceiveOutcome::Nothing,
            },
            // Told as a change whether or not it was taken, as every one the list is told is.
            DaemonMessage::Repositories { projects } => {
                if let Some(request) = request {
                    self.grouping.answered(machine, Ticket::of(machine, request), projects);
                }
                self.changed.push_back(Change::Grouping(machine));
                ReceiveOutcome::Nothing
            }
            // Of another machine's daemon's pairings, which this one has no say in.
            DaemonMessage::Machines { members, .. } if machine == Machine::HERE => {
                let MachinesChange { came, went } = self.machines.pair_with(machine::linked_to(members));
                let gone: Vec<Gone> = went.into_iter().map(|(machine, name)| self.went(machine, &name)).collect();
                // A link that gave up is tried again each time the group is listed.
                let refused = self.machines.all().into_iter().filter(|machine| {
                    *machine != Machine::HERE
                        && !gone.iter().any(|gone| gone.machine == *machine)
                        && self.down(*machine).is_some_and(|down| !down.retrying)
                });
                let refused: Vec<_> = refused.map(|machine| (machine, self.machines.name(machine))).collect();
                for (machine, name) in came.into_iter().chain(refused) {
                    self.transport.get_mut().link(machine, &name);
                }
                self.changed.extend(gone.iter().map(|gone| Change::Went(gone.machine)));
                self.went.extend(gone);
                let DaemonMessage::Machines { members, dialed_at, codes } = message else { unreachable!() };
                let listed =
                    MachinesListed { members: members.clone(), dialed_at: dialed_at.clone(), codes: codes.clone() };
                self.machines_listed = Some(listed);
                self.changed.push_back(Change::Group);
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Reachability { by, listening } if machine == Machine::HERE => {
                self.reachability = Some(Reachability { by: *by, listening: listening.clone() });
                self.changed.push_back(Change::Reachability);
                ReceiveOutcome::Nothing
            }
            DaemonMessage::NotKept { thread, send_id, reason } => {
                let at = ThreadAt::new(machine, *thread);
                if self.give_back_unkept(at, *send_id) {
                    self.daemon(machine).not_kept.insert((*thread, *send_id), reason.clone());
                    self.changed.push_back(Change::NotKept { at, send_id: *send_id });
                }
                ReceiveOutcome::Nothing
            }
            DaemonMessage::NotChanged { thread, item, text, reason } => {
                let at = ThreadAt::new(machine, *thread);
                let not_changed = match text {
                    Some(text) => {
                        // Its contexts went with the message as first sent.
                        self.put_back(DraftOf::Thread(at), comments::typed(text));
                        NotChanged::Edit(reason.clone())
                    }
                    None => NotChanged::Removal(reason.clone()),
                };
                self.daemon(machine).not_changed.insert((*thread, *item), not_changed);
                self.changed.push_back(Change::NotChanged { at, item: *item });
                ReceiveOutcome::Nothing
            }
            _ => ReceiveOutcome::Nothing,
        }
    }

    fn list_project(&mut self, machine: Machine, project: &Project) {
        self.list.change(|list| list.list_project(machine, project));
        self.changed.push_back(Change::Project(ProjectAt::new(machine, project.id)));
    }

    /// Told as a change whether or not it was listed, as every message the list is told is.
    fn unlist(&mut self, machine: Machine, thread: ThreadId) {
        self.list.change(|list| list.unlist(machine, thread));
        self.changed.push_back(Change::Summary(ThreadAt::new(machine, thread)));
    }

    fn unlist_project(&mut self, machine: Machine, project: ProjectId) {
        self.list.change(|list| list.unlist_project(machine, project));
        self.changed.push_back(Change::Project(ProjectAt::new(machine, project)));
    }

    fn went(&mut self, machine: Machine, name: &str) -> Gone {
        self.transport.get_mut().unlink(machine);
        let disconnected = Disconnected { reason: format!("this machine no longer reaches {name}"), retrying: false };
        let dropped = self.disconnected(machine, disconnected.clone());
        self.list.change(|list| list.forget(machine));
        Gone { machine, disconnected, dropped }
    }

    /// The connection that ended follows nothing and answers nothing it was asked. What the daemon had yet to show it
    /// took is sent again on the next connection or, if none is to come, given back.
    fn disconnected(&mut self, machine: Machine, disconnected: Disconnected) -> DroppedConnection {
        let models = self.models.clone();
        let asked = self.asked.get_mut().remove(&machine).unwrap_or_default();
        self.list.change(|list| list.dropped(machine));
        let daemon = self.daemon(machine);
        let retrying = disconnected.retrying;
        daemon.down = Some(disconnected);
        daemon.following.clear();
        daemon.submitted.values_mut().flatten().for_each(|submitted| submitted.handed = false);
        let mut unsent: Vec<(ThreadId, Vec<SubmittedMessage>)> = match retrying {
            true => Vec::new(),
            false => daemon.submitted.drain().collect(),
        };
        unsent.sort_by_key(|(thread, _)| thread.0);
        let (mut unanswered, mut side_chats) = (Vec::new(), Vec::new());
        for (id, awaited) in asked {
            match awaited {
                Awaited::Command
                | Awaited::Folding
                | Awaited::Opening(_)
                | Awaited::Fork
                | Awaited::Removing(_)
                | Awaited::Rewind(..) => unanswered.push(Ticket::of(machine, id)),
                Awaited::SideChat(parent, first) => {
                    unanswered.push(Ticket::of(machine, id));
                    side_chats.push((parent, first));
                }
                Awaited::Models(agent) => models.unask(machine, &agent),
                // A start is asked again of the next connection, or given back below.
                Awaited::Again(_) | Awaited::Head | Awaited::Branches(_) | Awaited::Switch { .. } | Awaited::Start => {}
            }
        }
        unanswered.sort();
        for (parent, first) in side_chats {
            self.give_back(ThreadAt::new(machine, parent), first.into_iter().collect());
        }
        let given_back = unsent.into_iter().map(|(thread, unsent)| {
            self.give_back(ThreadAt::new(machine, thread), unsent);
            thread
        });
        let given_back = given_back.collect();
        let start_given_back = !retrying && self.unsent.starting.as_ref().is_some_and(|start| start.machine == machine);
        if start_given_back {
            self.give_start_back();
        }
        DroppedConnection { unanswered, given_back, start_given_back }
    }

    /// Back in the thread's box, above what it holds.
    fn give_back(&mut self, id: ThreadAt, unsent: Vec<SubmittedMessage>) {
        let mut texts = Vec::new();
        let (mut files, mut contexts) = (Vec::new(), Vec::new());
        for SubmittedMessage { text, files: sent_files, contexts: sent_contexts, .. } in unsent {
            texts.push(text);
            files.extend(sent_files);
            contexts.extend(sent_contexts);
        }
        if !texts.is_empty() {
            self.unsent.put(DraftOf::Thread(id), texts, files, contexts);
        }
    }

    fn give_start_back(&mut self) {
        let Some(Start { first, files, contexts, .. }) = self.unsent.starting.take() else { return };
        self.unsent.put(DraftOf::New, vec![first], files, contexts);
    }

    /// The new thread is asked of the connection that came back, with the same identifiers, so that the daemon makes
    /// it once.
    fn ask_start(&mut self, machine: Machine) {
        let Some(message) = self.unsent.starting.as_ref().filter(|start| start.machine == machine).map(Start::message)
        else {
            return;
        };
        self.await_answer(machine, message, Awaited::Start);
    }

    /// The new connection is asked for the list.
    fn reconnected(&mut self, machine: Machine) {
        self.transport.get_mut().reconnected(machine);
        if let Some(daemon) = self.each.get_mut(&machine) {
            daemon.down = None;
        }
        self.send(machine, ClientMessage::List);
    }

    /// Asks the new connection for each thread followed, `first` before the rest.
    fn follow_again(&mut self, machine: Machine, first: Option<ThreadId>) {
        let others = self.held_on(machine).into_iter().filter(|id| Some(*id) != first);
        for id in first.into_iter().chain(others.collect::<Vec<_>>()) {
            self.await_answer(machine, ClientMessage::Open { thread: id }, Awaited::Again(id));
        }
    }

    /// The ticket of the thread's opening, asked now or before. `None` where it could not be asked.
    pub fn open(&mut self, id: ThreadAt) -> Option<Ticket> {
        let opening =
            |(_, awaited): &(&RequestId, &Awaited)| matches!(awaited, Awaited::Opening(thread) if *thread == id.id);
        let asked = self.asked.get_mut().get(&id.machine).and_then(|asked| asked.iter().find(opening));
        if let Some((asked, _)) = asked {
            return Some(Ticket::of(id.machine, *asked));
        }
        if !self.up(id.machine) {
            return None;
        }
        let opening = Awaited::Opening(id.id);
        self.await_answer(id.machine, ClientMessage::Open { thread: id.id }, opening)
            .map(|request| Ticket::of(id.machine, request))
    }

    /// Of a thread the daemon opened before the app began.
    pub fn follow(&mut self, id: ThreadAt, thread: Thread) -> ThreadCopy {
        let daemon = self.daemon(id.machine);
        daemon.following.insert(id.id);
        let started_by = thread.started_by;
        let copy = ThreadCopy::new(thread);
        daemon.followed.insert(id.id, copy.clone());
        self.unsent.read(id, started_by);
        copy
    }

    /// Whether the current connection follows the thread.
    pub fn follows(&self, id: ThreadAt) -> bool {
        self.each.get(&id.machine).is_some_and(|daemon| daemon.following.contains(&id.id))
    }

    /// As [`ThreadCopy::read`].
    pub fn thread(&self, id: ThreadAt) -> Option<Arc<Thread>> {
        Some(self.each.get(&id.machine)?.followed.get(&id.id)?.read())
    }

    /// For a view that reads the thread for as long as it shows it.
    pub fn copy(&self, id: ThreadAt) -> Option<ThreadCopy> {
        self.each.get(&id.machine)?.followed.get(&id.id).cloned()
    }

    fn hold(&mut self, id: ThreadAt, thread: Thread) {
        let started_by = thread.started_by;
        self.daemon(id.machine).followed.insert(id.id, ThreadCopy::new(thread));
        self.unsent.read(id, started_by);
    }

    /// Every thread a copy is held of.
    pub fn followed(&self) -> Vec<ThreadAt> {
        let held = self
            .each
            .iter()
            .flat_map(|(machine, daemon)| daemon.followed.keys().map(|id| ThreadAt::new(*machine, *id)));
        held.collect()
    }

    /// The threads of the machine a copy is held of, by number.
    pub fn held_on(&self, machine: Machine) -> Vec<ThreadId> {
        let mut held: Vec<ThreadId> =
            self.each.get(&machine).map(|daemon| daemon.followed.keys().copied().collect()).unwrap_or_default();
        held.sort_by_key(|id| id.0);
        held
    }

    /// No longer drawn from: the daemon is told, where its connection follows it.
    pub fn leave(&mut self, id: ThreadAt) {
        let Some(daemon) = self.each.get_mut(&id.machine) else { return };
        daemon.followed.remove(&id.id);
        if daemon.following.remove(&id.id) && self.up(id.machine) {
            self.send(id.machine, ClientMessage::Leave { thread: id.id });
        }
    }

    /// Of a thread the daemon no longer has, for `why`, in words for the user: what was typed for it, and what was sent
    /// to it that it had yet to show it took, are kept, and the copy that was held is returned. Another conversation the
    /// daemon opened again under its number is then held in its place.
    pub fn let_go(&mut self, id: ThreadAt, why: String) -> Option<ThreadCopy> {
        let daemon = self.each.get_mut(&id.machine)?;
        let another = daemon.not_reopened.remove(&id.id);
        daemon.chosen.remove(&id.id);
        let unsent = daemon.submitted.remove(&id.id).unwrap_or_default();
        let held = daemon.followed.remove(&id.id);
        let Draft { text, files: typed_files, contexts: typed_contexts, edit } = self.unsent.remove(id);
        let mut texts = Vec::new();
        let (mut files, mut contexts) = (Vec::new(), Vec::new());
        for SubmittedMessage { text, files: sent_files, contexts: sent_contexts, .. } in unsent {
            texts.push(text);
            files.extend(sent_files);
            contexts.extend(sent_contexts);
        }
        texts.extend(edit.filter(Edit::changed).map(|edit| edit.typed));
        texts.push(text);
        files.extend(typed_files);
        contexts.extend(typed_contexts);
        texts.retain(|text| !text.is_empty());
        if let Some(thread) = &held
            && (!texts.is_empty() || !files.is_empty() || !contexts.is_empty())
        {
            let thread = thread.read();
            let whose = Whose::Gone {
                at: id,
                on: self.machines.paired_name(id.machine),
                title: thread.title().into_owned(),
                folder: thread.folder.clone(),
                agent: thread.agent.clone(),
                why,
            };
            self.unsent.keep(KeptMessage { text: above(texts, ""), files, contexts, whose });
        }
        if let Some(NotReopened::Another(thread)) = another {
            self.hold(id, *thread);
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
        submitted.handed = self.send(id.machine, submitted.message(id.id));
        self.daemon(id.machine).submitted.entry(id.id).or_default().push(submitted);
    }

    /// What the thread's box holds, sent as a message that joins `steer` while that turn runs, and otherwise waits
    /// for its own. The box keeps an edit of a waiting message under way.
    pub fn send_draft(&mut self, id: ThreadAt, steer: Option<ItemId>) -> Result<(), NotSent> {
        let send_id = SendId::new()?;
        let Draft { text, files, contexts, .. } = self.unsent.take(DraftOf::Thread(id));
        self.submit_as(id, send_id, text, files, contexts, steer);
        Ok(())
    }

    fn submit_as(
        &mut self,
        id: ThreadAt,
        send_id: SendId,
        text: String,
        files: Vec<Upload>,
        contexts: Vec<MessageContext>,
        steer: Option<ItemId>,
    ) {
        let selection = self.chosen(id);
        self.hand(id, SubmittedMessage { send_id, text, files, contexts, selection, steer, handed: false });
        // The daemon leaves releasing held messages to the client, which knows a person sent this one.
        if self.thread(id).is_some_and(|thread| thread.holds_queue()) {
            self.send(id.machine, ClientMessage::Resume { thread: id.id });
        }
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
        let folder = &self.unsent.new_thread().folder;
        let list = self.list.read();
        let project = list.projects.iter().find(|(at, project)| at.machine == machine && project.folder == *folder);
        project.map(|(_, project)| project.defaults.clone()).unwrap_or_default()
    }

    /// Every machine's threads and projects as its daemon last listed them, shared with whoever reads them.
    pub fn thread_list(&self) -> ListCopy {
        self.list.clone()
    }

    pub fn project(&self, at: ProjectAt) -> Option<Project> {
        self.list.read().projects.get(&at).cloned()
    }

    /// Whether any machine has a project besides the one it keeps threads without a project in.
    pub fn any_project(&self) -> bool {
        let list = self.list.read();
        list.projects.iter().any(|(at, project)| self.grouping.key_of(*at, &project.folder) != GroupKey::NoProject)
    }

    /// Where the new thread on `machine` could run instead: each machine with a project of the same repository, or,
    /// out of any project, each machine up that keeps threads without one; each with its folder there, `machine`'s own
    /// among them, this machine first and the rest by name.
    pub fn run_on(&self, machine: Machine) -> Vec<FolderAt> {
        let folder = self.unsent.new_thread().folder.clone();
        if folder.is_empty() {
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
        let name = |machine: Machine| self.machines.name(machine).to_lowercase();
        machines.sort_by_key(|at| (at.machine != Machine::HERE, name(at.machine)));
        machines
    }

    /// The folder of each machine's project in the group of the one in `folder` on `machine`, the first of each by
    /// where it is.
    fn group_folders(&self, machine: Machine, folder: &str) -> Vec<FolderAt> {
        let list = self.list.read();
        let found = list.projects.iter().find(|(at, project)| at.machine == machine && project.folder == folder);
        let Some((&at, _)) = found else { return Vec::new() };
        let key = self.grouping.key_of(at, folder);
        let mut members: Vec<(ProjectAt, &Project)> = (list.projects.iter())
            .filter(|(at, project)| self.grouping.key_of(**at, &project.folder) == key)
            .map(|(at, project)| (*at, project))
            .collect();
        members.sort_unstable_by_key(|(at, _)| *at);
        let mut folders: Vec<FolderAt> = Vec::new();
        for (at, project) in members {
            if folders.iter().all(|listed| listed.machine != at.machine) {
                folders.push(FolderAt { machine: at.machine, folder: project.folder.clone() });
            }
        }
        folders
    }

    /// What the thread's next message would run on: what was chosen for it here, or else what the last message waiting
    /// was sent to run on, as the daemon hands each its turn in order, or else what the thread holds.
    pub fn selection(&self, id: ThreadAt) -> Option<Selection> {
        let thread = self.thread(id)?;
        let waiting = thread.waiting.iter().rev().find_map(|waiting| waiting.selection.as_ref());
        let held = thread.selection.as_ref()?;
        Some(self.chosen(id).unwrap_or_else(|| waiting.unwrap_or(held).clone()))
    }

    /// Whether the new thread on `machine` can start in a new worktree: it has a folder, in a project, which the daemon
    /// has not said is outside a repository. A new worktree already chosen stays offered where the daemon later says
    /// there is no repository, and goes with the first message for the daemon to refuse, rather than start the thread
    /// in the folder unasked.
    pub fn offers_worktree(&self, machine: Machine) -> bool {
        let new = self.unsent.new_thread();
        let scratch = self.offered(machine).and_then(|offered| offered.scratch);
        let outside = self.head(machine, &new.folder) == Some(GitStanding::Outside);
        !new.folder.is_empty() && scratch.as_ref() != Some(&new.folder) && (!outside || new.worktree)
    }

    /// The branch the new thread's worktree would start from, on `machine`.
    pub fn new_base(&self, machine: Machine) -> Option<String> {
        let new = self.unsent.new_thread();
        new.base(self.branches(machine, &new.folder).as_ref())
    }

    /// The new thread moves to `folder` on `machine`, keeping what was chosen of the agents its daemon runs.
    pub fn move_new(&mut self, machine: Machine, folder: String) {
        let offered = self.offered(machine);
        let runs = |agent: &String| offered.as_ref().is_some_and(|offered| offered.agent_names.contains(agent));
        self.unsent.change_new(|new| new.moved(folder, runs));
    }

    /// The new thread's page on `machine` is left before the thread started, and what was typed on it is kept.
    pub fn leave_new(&mut self, machine: Machine) {
        let (agent, on) = (self.new_agent(machine), self.machines.paired_name(machine));
        self.unsent.leave_new(machine, on, agent);
    }

    /// A new thread on `machine` as the user chose it, with what its box holds as its first message, held until the
    /// daemon makes it and asked again of each new connection until then. `alone` says it is in no project.
    pub fn start(&mut self, machine: Machine, alone: bool) -> Result<(), NotSent> {
        let (send_id, first_id) = (SendId::new()?, SendId::new()?);
        let (new, defaults) = (self.unsent.new_thread(), self.new_defaults(machine));
        // What a new thread starts on is settled as its first message is sent, and holds however often it is asked.
        let choice = StartChoice {
            folder: new.folder.clone(),
            agent: self.new_agent(machine),
            selection: self.new_selection(machine),
            worktree: new.worktree(self.branches(machine, &new.folder).as_ref()),
            alone,
        };
        let Draft { text: first, files, contexts, .. } = self.unsent.take(DraftOf::New);
        self.start_refused = None;
        self.unsent.starting = Some(Start { machine, send_id, choice, defaults, first_id, first, files, contexts });
        self.ask_start(machine);
        Ok(())
    }

    /// The thread made by the start held: it runs on the choice it was started with, or else on what its agent starts
    /// on, and its first message is handed to the daemon.
    fn started(&mut self, id: ThreadAt) {
        let Some(Start { choice, defaults, first_id, first, files, contexts, .. }) = self.unsent.starting.take() else {
            return;
        };
        let offered = self.offered(id.machine);
        let agent = self.thread(id).map(|thread| thread.agent.clone());
        let starts = || new_thread::starts_on(offered.as_ref()?, &agent?, &defaults, None);
        if let Some(selection) = choice.selection.or_else(starts) {
            self.choose(id, selection);
        }
        let selection = self.chosen(id);
        let (text, steer) = (first, None);
        self.hand(id, SubmittedMessage { send_id: first_id, text, files, contexts, selection, steer, handed: false });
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
        let selection = self.chosen(parent);
        let first = words.then(|| SubmittedMessage {
            send_id: first_id,
            text: text.to_owned(),
            files,
            contexts,
            selection,
            steer: None,
            handed: false,
        });
        let side_chat = ClientMessage::SideChat { thread: parent.id, send_id };
        let Some(asked) = self.await_answer(parent.machine, side_chat, Awaited::SideChat(parent.id, first)) else {
            return Ok(None);
        };
        if !editing {
            self.unsent.take(of);
        }
        Ok(Some(Ticket::of(parent.machine, asked)))
    }

    /// What the thread's connection has yet to be handed. The daemon takes each message once, however many times it
    /// comes.
    fn resend(&mut self, id: ThreadAt) {
        let Some(daemon) = self.each.get_mut(&id.machine) else { return };
        let untaken = daemon.submitted.get_mut(&id.id).into_iter().flatten().filter(|sent| !sent.handed);
        for untaken in untaken {
            untaken.handed = self.transport.get_mut().send(id.machine, asking(untaken.message(id.id)));
        }
    }

    /// The reason the daemon gave for not keeping the message, which is back in the thread's box.
    pub fn not_kept(&self, id: ThreadAt, send_id: SendId) -> Option<&str> {
        self.each.get(&id.machine)?.not_kept.get(&(id.id, send_id)).map(String::as_str)
    }

    /// What the daemon last did not do to the message waiting, and why.
    pub fn not_changed(&self, id: ThreadAt, item: ItemId) -> Option<&NotChanged> {
        self.each.get(&id.machine)?.not_changed.get(&(id.id, item))
    }

    /// How this machine's daemon may be reached by the group, once it has said.
    pub fn reachability(&self) -> Option<&Reachability> {
        self.reachability.as_ref()
    }

    /// The group as this machine's daemon last listed it.
    pub fn machines_listed(&self) -> Option<&MachinesListed> {
        self.machines_listed.as_ref()
    }

    /// The message the daemon could not keep is no longer sent, and is back in the thread's box. Says whether there was
    /// one.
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

    /// What the user typed that no daemon has taken.
    pub fn unsent(&self) -> &Unsent {
        &self.unsent
    }

    /// Of each change to the text of a box on screen: the draft holds it as typed.
    pub fn type_into(&mut self, of: DraftOf, text: String) {
        self.unsent.type_in(of, &text);
    }

    /// `text` goes to the thread as the user's message, joining the turn `steer` while it runs, with what the thread's
    /// box carries; the box empties.
    pub fn send_typed(&mut self, id: ThreadAt, text: String, steer: Option<ItemId>) -> Result<(), NotSent> {
        self.unsent.type_in(DraftOf::Thread(id), &text);
        self.send_draft(id, steer)
    }

    pub fn attach_files(&mut self, of: DraftOf, files: Vec<Upload>) {
        self.unsent.attach(of, files);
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
        self.unsent.put(of, vec![text], Vec::new(), Vec::new());
    }

    /// Empties the box of its words, files, and contexts; an edit under way stays.
    pub fn clear_draft(&mut self, of: DraftOf) {
        self.unsent.clear(of);
    }

    /// The oldest message kept goes into the box, saying whose it was.
    pub fn bring_back_kept(&mut self, into: DraftOf) -> Option<Whose> {
        self.unsent.take_kept(into)
    }

    /// Of a thread deleted, whose draft goes too.
    pub fn forget_draft(&mut self, saved_as: SendId) {
        self.unsent.forget(saved_as);
    }

    /// The page shows a new thread starting with `new`, whose box holds what it held.
    pub fn open_new_thread(&mut self, new: NewThread) {
        self.unsent.open_new(new);
    }

    pub fn choose_new_model(&mut self, agent: String, selection: Selection) {
        self.unsent.choose_model(agent, selection);
    }

    pub fn choose_new_mode(&mut self, mode: RuntimeMode) {
        self.unsent.choose_mode(mode);
    }

    pub fn choose_new_plan(&mut self, plan: bool) {
        self.unsent.choose_plan(plan);
    }

    /// The branch the new thread's worktree starts from.
    pub fn choose_new_base(&mut self, branch: String) {
        self.unsent.choose_base(branch);
    }

    pub fn want_new_worktree(&mut self, worktree: bool) {
        self.unsent.want_worktree(worktree);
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

    /// The user's last waiting message, or while one is edited the one before it, is edited in the thread's box, which
    /// then holds the text returned; past the first, the edit ends, and the box holds again what it held before the
    /// edit. `None` where no message of the user's waits.
    pub fn edit_next(&mut self, id: ThreadAt) -> Option<String> {
        let users = self.users_waiting(id);
        let at = match self.unsent.edit(id) {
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
        let running = self.thread(id).and_then(|thread| thread.running_turn);
        let Edit { message: item, original, typed } = self.unsent.set_edit(id, None)?;
        let thread = id.id;
        // The contexts it was sent with stay with it.
        let text = typed.clone() + comments::split(&original).1;
        if matches!(how, EditEnd::Saved | EditEnd::SentNow) && text != original && !typed.trim().is_empty() {
            self.send(id.machine, ClientMessage::EditWaiting { thread, item, text });
        }
        match how {
            EditEnd::Removed => _ = self.send(id.machine, ClientMessage::RemoveWaiting { thread, item }),
            EditEnd::SentNow => {
                if let Some(turn) = running {
                    self.send(id.machine, ClientMessage::SendNow { thread, item, turn });
                }
            }
            EditEnd::Saved | EditEnd::Cancelled => {}
        }
        Some(self.unsent.draft(DraftOf::Thread(id)).text.clone())
    }

    /// An edit whose message no longer waits ends, and the box holds the text returned: what it held before the edit,
    /// unless that was nothing and the edit was changed. `None` while the edit's message waits, or with no edit.
    pub fn edit_gone(&mut self, id: ThreadAt) -> Option<String> {
        let message = self.unsent.edit(id)?.message;
        if self.thread(id).is_none_or(|thread| thread.users_waiting(message)) {
            return None;
        }
        let Edit { original, typed, .. } = self.unsent.set_edit(id, None)?;
        let of = DraftOf::Thread(id);
        if self.unsent.draft(of).text.is_empty() && typed != comments::split(&original).0 {
            self.unsent.type_in(of, &typed);
        }
        Some(self.unsent.draft(of).text.clone())
    }

    /// As a box comes back on screen holding an edit begun before: the edit goes on while its message waits, and
    /// otherwise ends, its words above the draft where they changed anything.
    pub fn take_up_edit(&mut self, id: ThreadAt) -> Option<EditTakenUp> {
        let Edit { message, .. } = self.unsent.edit(id)?.clone();
        if self.thread(id).is_some_and(|thread| thread.users_waiting(message)) {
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

    /// The user's oldest waiting message joins the running turn; with an edit of a waiting message under way, that
    /// message does, as the edit is saved, and the box holds again the text returned.
    pub fn send_now(&mut self, id: ThreadAt) -> Option<String> {
        if self.unsent.edit(id).is_some() {
            return self.end_edit(id, EditEnd::SentNow);
        }
        let first = self.users_waiting(id).first().map(|(message, _)| *message);
        if let (Some(item), Some(turn)) = (first, self.thread(id).and_then(|thread| thread.running_turn)) {
            self.send(id.machine, ClientMessage::SendNow { thread: id.id, item, turn });
        }
        None
    }

    pub fn chosen(&self, id: ThreadAt) -> Option<Selection> {
        self.each.get(&id.machine)?.chosen.get(&id.id).cloned()
    }

    pub fn choose(&mut self, id: ThreadAt, selection: Selection) {
        self.daemon(id.machine).chosen.insert(id.id, selection);
    }

    /// The ticket a refusal of the rewind comes back under, once handed to the daemon, which then awaits the thread
    /// showing it.
    pub fn rewind(&mut self, id: ThreadAt, message: ItemId, files: bool, prompt: String) -> Option<Ticket> {
        let rewind = ClientMessage::Rewind { thread: id.id, message, files };
        let asked = self.await_answer(id.machine, rewind, Awaited::Rewind(id.id, message))?;
        self.daemon(id.machine).rewinding.insert((id.id, message), prompt);
        Some(Ticket::of(id.machine, asked))
    }

    pub fn rewinding(&self, id: ThreadAt) -> bool {
        self.each.get(&id.machine).is_some_and(|daemon| daemon.rewinding.keys().any(|(thread, _)| *thread == id.id))
    }

    /// The prompt of the message rewound to before, once the rewind is no longer awaited.
    pub fn rewound(&mut self, id: ThreadAt, message: ItemId) -> Option<String> {
        let daemon = self.each.get_mut(&id.machine)?;
        if let Some(asked) = self.asked.get_mut().get_mut(&id.machine) {
            asked.retain(
                |_, awaited| !matches!(awaited, Awaited::Rewind(thread, at) if (*thread, *at) == (id.id, message)),
            );
        }
        daemon.rewinding.remove(&(id.id, message))
    }

    /// The rewinds awaited of the thread that its copy shows done, whose event may have been missed while behind or
    /// while the link was down.
    pub fn rewinds_done(&self, id: ThreadAt) -> Vec<ItemId> {
        let Some(daemon) = self.each.get(&id.machine) else { return Vec::new() };
        let Some(thread) = daemon.followed.get(&id.id) else { return Vec::new() };
        let thread = thread.read();
        let done =
            |(at, message): &&(ThreadId, ItemId)| *at == id.id && !thread.items.iter().any(|item| item.id == *message);
        daemon.rewinding.keys().filter(done).map(|(_, message)| *message).collect()
    }

    /// Of a machine that went from the group, once the app has done what it does for it. Its number is never used
    /// again.
    pub fn forget(&mut self, machine: Machine) {
        self.unsent.forget_machine(machine);
        self.grouping.forget(machine);
        self.each.remove(&machine);
        self.offers.0.borrow_mut().remove(&machine);
        self.models.forget(machine);
        self.commands.retain(|(at, _), _| at.machine != machine);
        self.schedules.forget(machine);
        self.machines.forget(machine);
    }

    pub fn up(&self, machine: Machine) -> bool {
        self.each.get(&machine).is_none_or(|daemon| daemon.down.is_none())
    }

    pub fn down(&self, machine: Machine) -> Option<Disconnected> {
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

    /// Told as a change where it changed anything.
    fn offer(&mut self, machine: Machine, change: impl FnOnce(&mut DaemonOffer)) {
        let changed = self.offered_mut(machine, |offered| {
            let before = offered.clone();
            change(offered);
            *offered != before
        });
        if changed {
            self.changed.push_back(Change::Offers(machine));
        }
    }

    /// Shared with whatever reads what the daemons offer.
    pub fn offers(&self) -> Offers {
        self.offers.clone()
    }

    /// As the daemon last listed them, told by [`Change::Commands`].
    pub fn agent_commands(&self, at: &FolderAt, agent: &str) -> Option<&CommandList> {
        self.commands.get(&(at.clone(), agent.to_owned()))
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
    fn ask_repositories(&self, machine: Machine) {
        self.grouping.asking(machine, self.request(machine, ClientMessage::Repositories));
    }

    /// Shared with whatever names a machine.
    pub fn machines(&self) -> Machines {
        self.machines.clone()
    }

    /// The machine a thread without a project starts on, of those up that offer one: this one, else `on`, else the
    /// only one.
    pub fn starts_alone(&self, on: Machine) -> Option<Machine> {
        let offers = |machine: &Machine| {
            self.up(*machine) && self.offered(*machine).is_some_and(|offered| offered.scratch.is_some())
        };
        let offering: Vec<Machine> = self.machines.all().into_iter().filter(offers).collect();
        let first = [Machine::HERE, on].into_iter().find(|machine| offering.contains(machine));
        first.or(if let [only] = offering[..] { Some(only) } else { None })
    }

    /// Only an agent that takes the user's choice lists its models, and each is asked once.
    pub fn ask_models(&mut self, machine: Machine, agent: String) {
        if self.offers.chooses(machine, &agent)
            && !self.models.asked(machine, &agent)
            && self
                .await_answer(machine, ClientMessage::Models { agent: agent.clone() }, Awaited::Models(agent.clone()))
                .is_some()
        {
            self.models.ask(machine, agent);
        }
    }

    /// Whether the daemon was told.
    pub fn set_default_mode(&mut self, machine: Machine, mode: RuntimeMode) -> bool {
        let told = self.up(machine) && self.send(machine, ClientMessage::SetDefaultMode { mode });
        if told {
            self.offer(machine, |offered| offered.default_mode = mode);
        }
        told
    }

    pub fn head(&self, machine: Machine, folder: &str) -> Option<GitStanding> {
        self.each.get(&machine)?.heads.get(folder).cloned()
    }

    pub fn head_unasked(&self) -> bool {
        !self.asked.borrow().values().flat_map(HashMap::values).any(|awaited| matches!(awaited, Awaited::Head))
    }

    pub fn ask_head(&mut self, machine: Machine, folder: String) {
        if self.up(machine) {
            self.await_answer(machine, ClientMessage::Head { folder }, Awaited::Head);
        }
    }

    pub fn branches(&self, machine: Machine, folder: &str) -> Option<BranchList> {
        self.each.get(&machine)?.branches.get(folder).cloned()
    }

    pub fn ask_branches(&mut self, machine: Machine, folder: String) {
        let asked = |awaited: &Awaited| matches!(awaited, Awaited::Branches(asked) if *asked == folder);
        if !self.up(machine) || self.asked.get_mut().get(&machine).is_some_and(|awaited| awaited.values().any(asked)) {
            return;
        }
        self.await_answer(machine, ClientMessage::Branches { folder: folder.clone() }, Awaited::Branches(folder));
    }

    /// The branch the folder is moving to, by the name it shows by until the daemon answers.
    pub fn switching(&self, machine: Machine, folder: &str) -> Option<String> {
        self.asked.borrow().get(&machine)?.values().find_map(|awaited| match awaited {
            Awaited::Switch { folder: switching, shown } if switching == folder => Some(shown.clone()),
            _ => None,
        })
    }

    /// As [`Self::command_folded`], and the project shows as being removed until the daemon answers.
    pub fn remove_project(&self, project: ProjectAt) -> Option<Ticket> {
        let remove = ClientMessage::RemoveProject { project: project.id };
        let removing = Awaited::Removing(project.id);
        self.awaiting(project.machine, remove, removing).map(|request| Ticket::of(project.machine, request))
    }

    pub fn removing(&self, project: ProjectAt) -> bool {
        let asked = self.asked.borrow();
        let awaited = asked.get(&project.machine).into_iter().flat_map(|asked| asked.values());
        awaited.into_iter().any(|awaited| matches!(awaited, Awaited::Removing(id) if *id == project.id))
    }

    /// `shown` is the name the branch shows by until the daemon answers.
    pub fn switch(&mut self, machine: Machine, folder: String, branch: String, shown: String, create: bool) {
        let switch = ClientMessage::Switch { folder: folder.clone(), branch, create };
        self.await_answer(machine, switch, Awaited::Switch { folder, shown });
    }
}
