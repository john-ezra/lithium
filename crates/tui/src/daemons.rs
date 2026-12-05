//! What the interface knows of each machine's daemon, and what it owes it, apart from anything that draws it: whether
//! the link is up, what the daemon offers, the models its agents list, the Git standing of the folders a new thread's
//! page asks about, a copy of each thread followed, what was asked and awaits its answer, and what was sent that the
//! daemon has yet to show it took. Everything sent to a daemon goes through here. The screen tells it what each daemon says and what the user asks for, asks it for facts,
//! and draws what it says changed.

use crate::catch_up::same;
use crate::comments::{self, MessageContext};
use crate::link::Disconnected;
use crate::machine::{Machine, MachineScoped, ThreadAt};
use crate::models::Catalog;
use lithium_protocol::{
    Account, BranchList, ClientMessage, DaemonMessage, GitStanding, ItemId, OrganizeAction, ProjectId,
    RememberedChoice, RuntimeMode, Selection, SendId, Thread, ThreadEvent, ThreadId, Upload, Writer,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;

pub struct Daemons {
    /// Borrowed only while it sends, so that a view reading the session can send through it.
    send: RefCell<Box<dyn FnMut(Machine, ClientMessage) -> bool>>,
    each: HashMap<Machine, Daemon>,
    models: Catalog,
    /// Until answered. The page asks again only once its last asking is answered.
    head_asked: Option<(Machine, String)>,
    /// The folder moving to another branch, with the name the branch shows by until the daemon answers.
    switching: Option<(Machine, String, String)>,
}

#[derive(Default)]
struct Daemon {
    down: Option<Disconnected>,
    offered: DaemonOffer,
    heads: HashMap<String, GitStanding>,
    branches: HashMap<String, BranchList>,
    /// On the connection that lists them; one that ends answers none of them.
    branches_asked: HashSet<String>,
    /// A copy of each thread something on screen draws from, the page's among them. Kept while the link is down, so
    /// that the next connection is asked for each again.
    followed: HashMap<ThreadId, Thread>,
    /// Those the current connection follows. Nothing about a thread is sent until its connection follows it, as a
    /// daemon that came back on other state may have another conversation under the same number.
    following: HashSet<ThreadId>,
    /// A daemon answers in the order asked.
    asked: VecDeque<PendingRequest>,
    /// In the order sent, each settled once the thread holds its `send_id`. Until then this is the only record of them.
    submitted: HashMap<ThreadId, Vec<SubmittedMessage>>,
    /// Carried by each message sent from the thread's page until the daemon takes one that carried it.
    chosen: HashMap<ThreadId, Selection>,
    /// The prompt of the message each was rewound to before, which goes back to the box once the thread is rewound.
    rewinding: HashMap<(ThreadId, ItemId), String>,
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

/// What a connection that ended leaves.
pub struct DroppedConnection {
    /// Asked and not answered, in the order asked.
    pub unanswered: VecDeque<PendingRequest>,
    /// Where no connection is to come, what the daemon had yet to show it took, by thread in order of number.
    pub unsent: Vec<(ThreadId, Vec<SubmittedMessage>)>,
}

/// What was asked of a daemon whose answer is the next of a few kinds of message.
pub enum PendingRequest {
    Thread(ThreadId),
    Start,
    /// From that thread.
    Fork(ThreadId),
    SideChat(Box<SideChatStart>),
    Again(ThreadId),
    Delete(ThreadId),
    AddProject(String),
    NoProject,
    RenameProject,
    SetDefaults,
    SetActions,
    RemoveProject(ProjectId),
    Organize(ThreadId, OrganizeAction),
    ProjectFromThread(String),
    ChangeAccount,
}

/// A side chat asked for beside `parent`, with the message it is sent first, as T3 Code sends it before showing the side
/// chat.
pub struct SideChatStart {
    pub parent: ThreadId,
    pub first: Option<SubmittedMessage>,
}

/// Sent again under the same `send_id` to each new connection until the daemon shows it took it; the daemon drops a
/// repeat.
pub struct SubmittedMessage {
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
    pub fn message(&self, thread: ThreadId) -> ClientMessage {
        let (send_id, selection, steer) = (self.send_id, self.selection.clone(), self.steer);
        let text = comments::sent(&self.text, &self.contexts);
        ClientMessage::Send { thread, text, send_id, selection, steer, attachments: self.files.clone() }
    }
}

#[derive(Default)]
pub struct DaemonOffer {
    /// The first is the one a new thread starts on where nothing else says which.
    pub agent_names: Vec<String>,
    pub choosing: Vec<String>,
    pub remembered: BTreeMap<String, RememberedChoice>,
    pub last_agent: Option<String>,
    pub default_mode: RuntimeMode,
    pub accounts: Vec<Account>,
    pub writer: Option<(Writer, Vec<String>)>,
    /// Threads without a project are known by starting in it.
    pub scratch: Option<String>,
}

impl DaemonOffer {
    pub fn name_of<'a>(&'a self, agent: &'a str) -> &'a str {
        self.accounts.iter().find(|account| account.id == agent).map_or(agent, |account| account.name.as_str())
    }

    /// The accounts of the agent's provider, the agent's own among them.
    pub fn provider_accounts(&self, agent: &str) -> Vec<&Account> {
        let provider = self.accounts.iter().find(|account| account.id == agent).map(|account| &account.provider);
        self.accounts.iter().filter(|account| Some(&account.provider) == provider).collect()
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

/// What a daemon's message changed of what is held here.
pub enum ReceiveOutcome {
    Nothing,
    /// What the page draws from: what a machine offers, the models an agent lists, a folder's Git standing.
    Facts,
    /// As [`ReceiveOutcome::Facts`], and the switch of a folder's branch asked from here is over. `branch` is the name
    /// it showed by meanwhile.
    Switched(String),
    /// The message answers this, the oldest thing asked that was waiting for it, or nothing where nothing was. A
    /// thread the message opened is followed, with its copy held.
    Answered(Option<PendingRequest>),
    /// The copy held of the thread is the daemon's whole copy.
    Replaced(ThreadAt),
    /// A thread followed when the link dropped is followed again as the conversation it was, its copy the daemon's.
    Reopened(ThreadAt),
    /// What the daemon opened again under the number of a thread followed when the link dropped is another
    /// conversation, which this is. The copy held is still the one from before.
    Another(ThreadAt, Box<Thread>),
}

impl Daemons {
    /// `models` is shared with whatever names a model.
    pub fn new(send: impl FnMut(Machine, ClientMessage) -> bool + 'static, models: Catalog) -> Self {
        Self { send: RefCell::new(Box::new(send)), each: HashMap::new(), models, head_asked: None, switching: None }
    }

    /// Whether the message was handed to the link, which it is not while the link is down.
    pub fn send(&self, machine: Machine, message: ClientMessage) -> bool {
        (self.send.borrow_mut())(machine, message)
    }

    pub fn receive(&mut self, machine: Machine, message: &DaemonMessage) -> ReceiveOutcome {
        match message {
            DaemonMessage::List { agents, choosing, accounts, remembered, .. } => {
                let daemon = self.each.entry(machine).or_default();
                let offered = &mut daemon.offered;
                offered.agent_names.clone_from(agents);
                offered.choosing.clone_from(choosing);
                offered.remembered.clone_from(remembered);
                offered.accounts.clone_from(accounts);
                // What was asked on a connection that ended is not answered on this one.
                daemon.branches_asked.clear();
                self.switching.take_if(|(switching, ..)| *switching == machine);
                ReceiveOutcome::Facts
            }
            DaemonMessage::Accounts { agents, choosing, accounts } => {
                let offered = self.offered_mut(machine);
                offered.agent_names.clone_from(agents);
                offered.choosing.clone_from(choosing);
                offered.accounts.clone_from(accounts);
                ReceiveOutcome::Facts
            }
            DaemonMessage::Scratch { folder } => {
                self.offered_mut(machine).scratch.clone_from(folder);
                ReceiveOutcome::Facts
            }
            DaemonMessage::Writer { writer, writers } => {
                self.offered_mut(machine).writer = Some((writer.clone(), writers.clone()));
                ReceiveOutcome::Facts
            }
            DaemonMessage::Remembered { agent, remembered } => {
                let offered = self.offered_mut(machine);
                offered.remembered.insert(agent.clone(), remembered.clone());
                offered.last_agent = Some(agent.clone());
                ReceiveOutcome::Facts
            }
            DaemonMessage::NewThreads { mode, agent } => {
                let offered = self.offered_mut(machine);
                (offered.default_mode, offered.last_agent) = (*mode, agent.clone());
                ReceiveOutcome::Facts
            }
            DaemonMessage::Models { agent, models } => {
                self.models.listed(machine, agent.clone(), models.clone());
                ReceiveOutcome::Facts
            }
            DaemonMessage::Head { folder, standing } => {
                self.head_asked.take_if(|asked| *asked == (machine, folder.clone()));
                let heads = &mut self.each.entry(machine).or_default().heads;
                match heads.insert(folder.clone(), standing.clone()).as_ref() == Some(standing) {
                    true => ReceiveOutcome::Nothing,
                    false => ReceiveOutcome::Facts,
                }
            }
            DaemonMessage::Branches { folder, listed } => {
                let daemon = self.each.entry(machine).or_default();
                daemon.branches_asked.remove(folder);
                daemon.branches.insert(folder.clone(), listed.clone());
                ReceiveOutcome::Facts
            }
            DaemonMessage::Switched { folder, .. } => {
                match self.switching.take_if(|(switching, held, _)| (*switching, &*held) == (machine, folder)) {
                    Some((_, _, branch)) => ReceiveOutcome::Switched(branch),
                    None => ReceiveOutcome::Facts,
                }
            }
            DaemonMessage::Event { thread, event } => {
                let Some(daemon) = self.each.get_mut(&machine) else { return ReceiveOutcome::Nothing };
                // Besides the daemon's whole copy, only a waiting message settles what was handed to the daemon.
                if let ThreadEvent::MessageWaiting { send_id: Some(taken), .. } = event {
                    daemon.settle(*thread, |send_id| send_id == *taken);
                }
                if let Some(held) = daemon.followed.get_mut(thread) {
                    held.apply(event);
                }
                ReceiveOutcome::Nothing
            }
            DaemonMessage::Snapshot { thread } => {
                let Some(daemon) = self.each.get_mut(&machine) else { return ReceiveOutcome::Nothing };
                let Some(held) = daemon.followed.get_mut(&thread.id) else { return ReceiveOutcome::Nothing };
                held.clone_from(thread);
                daemon.settle(thread.id, |send_id| thread.holds(send_id));
                ReceiveOutcome::Replaced(MachineScoped::new(machine, thread.id))
            }
            DaemonMessage::Opened { thread } => {
                let id = MachineScoped::new(machine, thread.id);
                let daemon = self.each.entry(machine).or_default();
                daemon.following.insert(thread.id);
                let asked = daemon.asked.pop_front();
                if let Some(PendingRequest::Again(_)) = asked
                    && let Some(held) = daemon.followed.get_mut(&thread.id)
                {
                    if !same(held, thread) {
                        return ReceiveOutcome::Another(id, Box::new(thread.clone()));
                    }
                    held.clone_from(thread);
                    daemon.settle(thread.id, |send_id| thread.holds(send_id));
                    return ReceiveOutcome::Reopened(id);
                }
                daemon.followed.insert(thread.id, thread.clone());
                ReceiveOutcome::Answered(asked)
            }
            DaemonMessage::Refused { .. }
            | DaemonMessage::Project { .. }
            | DaemonMessage::ProjectRemoved { .. }
            | DaemonMessage::Organized { .. }
            | DaemonMessage::Deleted { .. } => ReceiveOutcome::Answered(self.asked_of(machine).pop_front()),
            DaemonMessage::AccountChanged { .. } => {
                let asked = self.asked_of(machine);
                ReceiveOutcome::Answered(asked.pop_front_if(|asked| matches!(asked, PendingRequest::ChangeAccount)))
            }
            DaemonMessage::Gone { thread } => {
                if let Some(daemon) = self.each.get_mut(&machine) {
                    daemon.following.remove(thread);
                }
                ReceiveOutcome::Nothing
            }
            _ => ReceiveOutcome::Nothing,
        }
    }

    fn asked_of(&mut self, machine: Machine) -> &mut VecDeque<PendingRequest> {
        &mut self.each.entry(machine).or_default().asked
    }

    /// The connection that ended follows nothing and answers nothing it was asked. What the daemon had yet to show it
    /// took is sent again on the next connection or, if none is to come, given back.
    pub fn disconnected(&mut self, machine: Machine, disconnected: Disconnected) -> DroppedConnection {
        let daemon = self.each.entry(machine).or_default();
        let retrying = disconnected.retrying;
        daemon.down = Some(disconnected);
        daemon.following.clear();
        daemon.submitted.values_mut().flatten().for_each(|submitted| submitted.handed = false);
        let mut unsent: Vec<(ThreadId, Vec<SubmittedMessage>)> = match retrying {
            true => Vec::new(),
            false => daemon.submitted.drain().collect(),
        };
        unsent.sort_by_key(|(thread, _)| thread.0);
        DroppedConnection { unanswered: std::mem::take(&mut daemon.asked), unsent }
    }

    /// The new connection is asked for the list.
    pub fn reconnected(&mut self, machine: Machine) {
        if let Some(daemon) = self.each.get_mut(&machine) {
            daemon.down = None;
        }
        self.send(machine, ClientMessage::List);
    }

    /// Asks the new connection for each thread followed, `first` before the rest.
    pub fn follow_again(&mut self, machine: Machine, first: Option<ThreadId>) {
        let others = self.held_on(machine).into_iter().filter(|id| Some(*id) != first);
        for id in first.into_iter().chain(others.collect::<Vec<_>>()) {
            self.asked_of(machine).push_back(PendingRequest::Again(id));
            self.send(machine, ClientMessage::Open { thread: id });
        }
    }

    /// Whether the message was handed to the link, which then awaits its answer.
    pub fn ask(&mut self, machine: Machine, message: ClientMessage, asked: PendingRequest) -> bool {
        let sent = self.send(machine, message);
        if sent {
            self.asked_of(machine).push_back(asked);
        }
        sent
    }

    /// Whether the thread is being opened, asked now or before.
    pub fn open(&mut self, id: ThreadAt) -> bool {
        let opening = |asked: &PendingRequest| matches!(asked, PendingRequest::Thread(thread) if *thread == id.id);
        if self.each.get(&id.machine).is_some_and(|daemon| daemon.asked.iter().any(opening)) {
            return true;
        }
        self.up(id.machine)
            && self.ask(id.machine, ClientMessage::Open { thread: id.id }, PendingRequest::Thread(id.id))
    }

    /// Of a thread the daemon opened before the interface began.
    pub fn follow(&mut self, id: ThreadAt, thread: Thread) {
        let daemon = self.each.entry(id.machine).or_default();
        daemon.following.insert(id.id);
        daemon.followed.insert(id.id, thread);
    }

    /// Whether the current connection follows the thread.
    pub fn follows(&self, id: ThreadAt) -> bool {
        self.each.get(&id.machine).is_some_and(|daemon| daemon.following.contains(&id.id))
    }

    pub fn thread(&self, id: ThreadAt) -> Option<&Thread> {
        self.each.get(&id.machine)?.followed.get(&id.id)
    }

    pub fn hold(&mut self, id: ThreadAt, thread: Thread) {
        self.each.entry(id.machine).or_default().followed.insert(id.id, thread);
    }

    /// Every thread a copy is held of.
    pub fn followed(&self) -> Vec<ThreadAt> {
        let held = self
            .each
            .iter()
            .flat_map(|(machine, daemon)| daemon.followed.keys().map(|id| MachineScoped::new(*machine, *id)));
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

    /// Of a thread the daemon no longer has: the copy that was held, and what was sent to it that it had yet to show it
    /// took.
    pub fn let_go(&mut self, id: ThreadAt) -> (Option<Thread>, Vec<SubmittedMessage>) {
        let Some(daemon) = self.each.get_mut(&id.machine) else { return (None, Vec::new()) };
        daemon.chosen.remove(&id.id);
        let unsent = daemon.submitted.remove(&id.id).unwrap_or_default();
        (daemon.followed.remove(&id.id), unsent)
    }

    /// Handed to the link, and sent again to each new connection until the daemon shows it took it.
    pub fn hand(&mut self, id: ThreadAt, mut submitted: SubmittedMessage) {
        submitted.handed = self.send(id.machine, submitted.message(id.id));
        self.each.entry(id.machine).or_default().submitted.entry(id.id).or_default().push(submitted);
    }

    /// A message the user sent, carrying the thread's choice, if one is held.
    pub fn submit(
        &mut self,
        id: ThreadAt,
        text: &str,
        files: Vec<Upload>,
        contexts: Vec<MessageContext>,
        steer: Option<ItemId>,
    ) -> io::Result<()> {
        let send_id = SendId::new()?;
        let selection = self.chosen(id).cloned();
        let submitted =
            SubmittedMessage { send_id, text: text.to_owned(), files, contexts, selection, steer, handed: false };
        self.hand(id, submitted);
        // The daemon leaves releasing held messages to the client, which knows a person sent this one.
        if self.thread(id).is_some_and(Thread::holds_queue) {
            self.send(id.machine, ClientMessage::Resume { thread: id.id });
        }
        Ok(())
    }

    /// What the thread's connection has yet to be handed. The daemon takes each message once, however many times it
    /// comes.
    pub fn resend(&mut self, id: ThreadAt) {
        let Some(daemon) = self.each.get_mut(&id.machine) else { return };
        let untaken = daemon.submitted.get_mut(&id.id).into_iter().flatten().filter(|sent| !sent.handed);
        for untaken in untaken {
            untaken.handed = (self.send.borrow_mut())(id.machine, untaken.message(id.id));
        }
    }

    /// The message the daemon could not keep, which is no longer sent.
    pub fn not_kept(&mut self, id: ThreadAt, send_id: SendId) -> Option<SubmittedMessage> {
        let submitted = self.each.get_mut(&id.machine)?.submitted.get_mut(&id.id)?;
        let at = submitted.iter().position(|submitted| submitted.send_id == send_id)?;
        Some(submitted.remove(at))
    }

    /// Whether something sent to the thread awaits the daemon showing it took it.
    pub fn unsettled(&self, id: ThreadAt) -> bool {
        self.each.get(&id.machine).and_then(|daemon| daemon.submitted.get(&id.id)).is_some_and(|sent| !sent.is_empty())
    }

    pub fn chosen(&self, id: ThreadAt) -> Option<&Selection> {
        self.each.get(&id.machine)?.chosen.get(&id.id)
    }

    pub fn choose(&mut self, id: ThreadAt, selection: Selection) {
        self.each.entry(id.machine).or_default().chosen.insert(id.id, selection);
    }

    /// Whether the daemon was handed the rewind, which then awaits the thread showing it.
    pub fn rewind(&mut self, id: ThreadAt, message: ItemId, files: bool, prompt: String) -> bool {
        let sent = self.send(id.machine, ClientMessage::Rewind { thread: id.id, message, files });
        if sent {
            self.each.entry(id.machine).or_default().rewinding.insert((id.id, message), prompt);
        }
        sent
    }

    pub fn rewinding(&self, id: ThreadAt) -> bool {
        self.each.get(&id.machine).is_some_and(|daemon| daemon.rewinding.keys().any(|(thread, _)| *thread == id.id))
    }

    /// The prompt of the message rewound to before, once the rewind is no longer awaited.
    pub fn rewound(&mut self, id: ThreadAt, message: ItemId) -> Option<String> {
        self.each.get_mut(&id.machine)?.rewinding.remove(&(id.id, message))
    }

    /// The rewinds awaited of the thread that its copy shows done, whose event may have been missed while behind or
    /// while the link was down.
    pub fn rewinds_done(&self, id: ThreadAt) -> Vec<ItemId> {
        let Some(daemon) = self.each.get(&id.machine) else { return Vec::new() };
        let Some(thread) = daemon.followed.get(&id.id) else { return Vec::new() };
        let done =
            |(at, message): &&(ThreadId, ItemId)| *at == id.id && !thread.items.iter().any(|item| item.id == *message);
        daemon.rewinding.keys().filter(done).map(|(_, message)| *message).collect()
    }

    /// Of a machine removed, whose number is never used again.
    pub fn forget(&mut self, machine: Machine) {
        self.each.remove(&machine);
        self.models.forget(machine);
    }

    pub fn up(&self, machine: Machine) -> bool {
        self.down(machine).is_none()
    }

    pub fn down(&self, machine: Machine) -> Option<&Disconnected> {
        self.each.get(&machine)?.down.as_ref()
    }

    /// `None` until the daemon has said something of what it offers.
    pub fn offered(&self, machine: Machine) -> Option<&DaemonOffer> {
        self.each.get(&machine).map(|daemon| &daemon.offered)
    }

    fn offered_mut(&mut self, machine: Machine) -> &mut DaemonOffer {
        &mut self.each.entry(machine).or_default().offered
    }

    pub fn models(&self) -> &Catalog {
        &self.models
    }

    /// Only an agent that takes the user's choice lists its models, and each is asked once.
    pub fn ask_models(&mut self, machine: Machine, agent: String) {
        let chooses = self.offered(machine).is_some_and(|offered| offered.choosing.contains(&agent));
        if chooses
            && !self.models.asked(machine, &agent)
            && (self.send.borrow_mut())(machine, ClientMessage::Models { agent: agent.clone() })
        {
            self.models.ask(machine, agent);
        }
    }

    /// Whether the daemon was told.
    pub fn set_default_mode(&mut self, machine: Machine, mode: RuntimeMode) -> bool {
        let told = self.up(machine) && (self.send.borrow_mut())(machine, ClientMessage::SetDefaultMode { mode });
        if told {
            self.offered_mut(machine).default_mode = mode;
        }
        told
    }

    pub fn head(&self, machine: Machine, folder: &str) -> Option<&GitStanding> {
        self.each.get(&machine)?.heads.get(folder)
    }

    pub fn head_unasked(&self) -> bool {
        self.head_asked.is_none()
    }

    pub fn ask_head(&mut self, machine: Machine, folder: String) {
        if self.up(machine) && (self.send.borrow_mut())(machine, ClientMessage::Head { folder: folder.clone() }) {
            self.head_asked = Some((machine, folder));
        }
    }

    pub fn branches(&self, machine: Machine, folder: &str) -> Option<&BranchList> {
        self.each.get(&machine)?.branches.get(folder)
    }

    pub fn ask_branches(&mut self, machine: Machine, folder: String) {
        if !self.up(machine) || self.each.get(&machine).is_some_and(|daemon| daemon.branches_asked.contains(&folder)) {
            return;
        }
        if (self.send.borrow_mut())(machine, ClientMessage::Branches { folder: folder.clone() }) {
            self.each.entry(machine).or_default().branches_asked.insert(folder);
        }
    }

    /// The branch the folder is moving to, by the name it shows by until the daemon answers.
    pub fn switching(&self, machine: Machine, folder: &str) -> Option<&str> {
        let (switching, held, branch) = self.switching.as_ref()?;
        (*switching == machine && held == folder).then_some(branch.as_str())
    }

    /// `shown` is the name the branch shows by until the daemon answers.
    pub fn switch(&mut self, machine: Machine, folder: String, branch: String, shown: String, create: bool) {
        if (self.send.borrow_mut())(machine, ClientMessage::Switch { folder: folder.clone(), branch, create }) {
            self.switching = Some((machine, folder, shown));
        }
    }
}
