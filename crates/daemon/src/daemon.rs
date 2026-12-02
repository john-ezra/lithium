use crate::account::Account;
use crate::accounts::{Accounts, Launching, Provided, Provider};
use crate::agent::{Agent, Asker, Commander, Constructor, ListFuture, Lister};
use crate::checkpoint::Checkpoints;
use crate::files;
use crate::git::{Git, Made, WorkTree};
use crate::git_actions::Acting;
use crate::head::Heads;
use crate::limits::Asking;
use crate::linear::{self, Linear};
use crate::machines::Machines;
use crate::naming::BranchNaming;
use crate::projects::{Projects, home_of, no_such_project};
use crate::remembered::{DefaultMode, Remembering, Writing};
use crate::schedules::Schedules;
use crate::scratch::{self, Scratch};
use crate::search::{Found, Searching};
use crate::store::{Origin, Store, StoredThread, Worktree};
use crate::subagents::{Natives, Relay, Said};
use crate::sync::Syncing;
use crate::terminal::{Feed, Following, Terminal, Terminals};
use crate::thread::{HeldSummary, ListChange, Listing, Sent, Thread};
use crate::tools::Tools;
use crate::writer::{Write, Writer};
use lithium_protocol::{
    BranchList, CommandList, ContentHash, DaemonMessage, Defaults, DelegatedFrom, Diff, FileEntry, GitStanding,
    GitStatus, ItemId, Model, ModelList, NewWorktree, Project, ProjectId, ProjectRepository, Remembered, Removable,
    RuntimeMode, Selection, SendId, Task, TerminalId, TerminalSize, ThreadEvent, ThreadId, ThreadSummary,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard};
use tokio::sync::{broadcast, watch};

/// The most changes to the list a client may fall behind by before it is sent the whole list again instead.
const LIST_BACKLOG: usize = 1024;

/// The agents a daemon can start threads on, each under the name a client asks for it by, the providers whose
/// accounts are among them, and the tools the daemon serves their programs.
#[derive(Default)]
pub struct Agents {
    registry: RwLock<Registry>,
    /// Each provider, by the name of its first account, with how that account's program is started, in the order
    /// provided.
    providers: Vec<(String, Provider, Launching)>,
    tools: Tools,
    /// Where Linear's API is, if not at [`linear::ENDPOINT`].
    linear: Option<String>,
}

/// The agents, by name.
#[derive(Default)]
struct Registry {
    constructors: BTreeMap<String, Constructor>,
    /// How each agent that takes the user's choice of what it runs on lists the models it offers.
    listers: BTreeMap<String, Lister>,
    /// How each agent whose provider lists commands and skills for a message lists them.
    commanders: BTreeMap<String, Commander>,
    /// How each agent that is one of the user's accounts is asked for its usage limits outside any turn, where its
    /// provider can be.
    askers: BTreeMap<String, Asker>,
    /// The folders in which each agent whose provider says when its commands change has had them change.
    changing: BTreeMap<String, broadcast::Receiver<PathBuf>>,
    /// The agents whose providers learn the models they offer as they go, whose lists are not held.
    live: BTreeSet<String>,
    /// How the program of each agent that is one of the user's accounts is started.
    launchings: BTreeMap<String, Launching>,
    /// How each agent whose provider writes the text Lithium has written for the user writes it, with the
    /// provider's name.
    writers: BTreeMap<String, (String, Write)>,
    /// The first registered, which starts a thread whose start names no agent.
    first: Option<String>,
}

impl Agents {
    pub fn new() -> Self {
        Self::default()
    }

    /// The tools the daemon serving these agents serves, for an agent to issue its programs tokens for, through a
    /// [`Bridge`](crate::Bridge) to them.
    pub fn tools(&self) -> Tools {
        self.tools.clone()
    }

    /// Makes `name` start threads on the agent `constructor` makes for each thread's folder and what the thread's
    /// agent last kept. The first agent registered also starts the threads whose start names none.
    pub fn register(
        mut self,
        name: impl Into<String>,
        constructor: impl Fn(&Path, Option<String>) -> Box<dyn Agent> + Send + Sync + 'static,
    ) -> Self {
        let name = name.into();
        let registry = self.registry.get_mut().expect("the agents are consistent");
        registry.first.get_or_insert_with(|| name.clone());
        registry.constructors.insert(name, Arc::new(constructor));
        self
    }

    /// Registers `name` as [`Self::register`] does, as an agent that takes the user's choice of what it runs on,
    /// which each turn reads from [`Turn::selection`](crate::Turn::selection), offering the models `lister` lists.
    pub fn register_choosing(
        mut self,
        name: impl Into<String>,
        constructor: impl Fn(&Path, Option<String>) -> Box<dyn Agent> + Send + Sync + 'static,
        lister: Lister,
    ) -> Self {
        let name = name.into();
        self.registry.get_mut().expect("the agents are consistent").listers.insert(name.clone(), lister);
        self.register(name, constructor)
    }

    /// Has the agent registered as `name` offer the commands and skills `commander` lists in a thread's folder.
    pub fn listing_commands(mut self, name: impl Into<String>, commander: Commander) -> Self {
        self.registry.get_mut().expect("the agents are consistent").commanders.insert(name.into(), commander);
        self
    }

    /// Has threads run on the user's accounts with `provider`, each an agent of its own that takes the user's choice
    /// of what it runs on: its first account, registered now under the name `kind`, and every other the daemon's
    /// file of accounts holds.
    pub fn provide(mut self, kind: impl Into<String>, provider: Provider) -> Self {
        let (kind, launching) = (kind.into(), Launching::default());
        self.providers.push((kind.clone(), provider, launching.clone()));
        self.add(&kind, &kind, launching);
        self
    }

    /// Each provider, by the name of its first account, with how that account's program is started.
    pub(crate) fn providers(&self) -> impl Iterator<Item = (&str, &Provider, &Launching)> {
        self.providers.iter().map(|(kind, provider, launching)| (kind.as_str(), provider, launching))
    }

    /// Registers the account `id` of the provider named `kind`, whose program is started as `launching` says.
    pub(crate) fn add(&self, id: &str, kind: &str, launching: Launching) {
        let Some((_, provider, _)) = self.providers.iter().find(|(named, ..)| named == kind) else { return };
        let Provided { constructor, lister, commander, asker, changed, live, writer } =
            (provider.agent)(launching.clone());
        let mut registry = self.registry.write().expect("the agents are consistent");
        registry.launchings.insert(id.to_owned(), launching);
        registry.first.get_or_insert_with(|| id.to_owned());
        registry.constructors.insert(id.to_owned(), constructor);
        registry.listers.insert(id.to_owned(), lister);
        registry.commanders.insert(id.to_owned(), commander);
        if let Some(asker) = asker {
            registry.askers.insert(id.to_owned(), asker);
        }
        if let Some(changed) = changed {
            registry.changing.insert(id.to_owned(), changed);
        }
        if live {
            registry.live.insert(id.to_owned());
        }
        if let Some(writer) = writer {
            registry.writers.insert(id.to_owned(), (provider.name.clone(), writer));
        }
    }

    /// Starts no more threads on the agent named `id`.
    pub(crate) fn remove(&self, id: &str) {
        let mut registry = self.registry.write().expect("the agents are consistent");
        registry.constructors.remove(id);
        registry.listers.remove(id);
        registry.commanders.remove(id);
        registry.askers.remove(id);
        registry.changing.remove(id);
        registry.live.remove(id);
        registry.launchings.remove(id);
        registry.writers.remove(id);
    }

    /// The agents whose provider says when their commands change, each with how they are listed and where it says
    /// so, that the daemon has yet to follow, which it follows from then on.
    pub(crate) fn take_changing(&self) -> Vec<(String, Commander, broadcast::Receiver<PathBuf>)> {
        let mut registry = self.registry.write().expect("the agents are consistent");
        let changing = std::mem::take(&mut registry.changing);
        let commander = |agent: &String| registry.commanders.get(agent).cloned();
        changing.into_iter().filter_map(|(agent, changed)| Some((agent.clone(), commander(&agent)?, changed))).collect()
    }

    /// Whether the agent named `name` lists its models anew each time they are asked for.
    fn live(&self, name: &str) -> bool {
        self.read().live.contains(name)
    }

    /// How the agent named `name` is made for a thread, if there is one.
    fn constructor(&self, name: &str) -> Option<Constructor> {
        self.read().constructors.get(name).cloned()
    }

    /// How the program of the agent named `name` is started, as one of the user's accounts says, or as an agent that
    /// is none is.
    fn launching(&self, name: &str) -> Launching {
        self.read().launchings.get(name).cloned().unwrap_or_default()
    }

    fn lister(&self, name: &str) -> Option<Lister> {
        self.read().listers.get(name).cloned()
    }

    /// How each agent that is one of the user's accounts is asked for its usage limits, by its name, where it can be.
    pub(crate) fn askers(&self) -> Vec<(String, Asker)> {
        self.read().askers.iter().map(|(name, asker)| (name.clone(), asker.clone())).collect()
    }

    fn commander(&self, name: &str) -> Option<Commander> {
        self.read().commanders.get(name).cloned()
    }

    fn chooses(&self, name: &str) -> bool {
        self.read().listers.contains_key(name)
    }

    fn first(&self) -> Option<String> {
        self.read().first.clone()
    }

    /// How the agent named `name` writes, if its provider writes, with the provider's name.
    fn write(&self, name: &str) -> Option<(String, Write)> {
        self.read().writers.get(name).cloned()
    }

    /// The names of the agents whose providers write.
    fn writers(&self) -> Vec<String> {
        self.read().writers.keys().cloned().collect()
    }

    /// Has the daemon list again the commands of the agent registered as `name` in each folder `changed` names, and
    /// tell every client that follows the list, as T3 Code tells its clients each time a provider's commands change.
    pub fn telling_commands(mut self, name: impl Into<String>, changed: broadcast::Receiver<PathBuf>) -> Self {
        self.registry.get_mut().expect("the agents are consistent").changing.insert(name.into(), changed);
        self
    }

    /// Has the daemon reach Linear's API at `endpoint` in place of Linear's own, as a test's stand-in for it is.
    pub fn reaching_linear_at(mut self, endpoint: impl Into<String>) -> Self {
        self.linear = Some(endpoint.into());
        self
    }

    /// Has the agent registered as `name` list its models anew each time they are asked for, as one whose provider
    /// learns them as it goes.
    pub fn listing_live(mut self, name: impl Into<String>) -> Self {
        self.registry.get_mut().expect("the agents are consistent").live.insert(name.into());
        self
    }

    /// Has the agent registered as `name` write, where the user chooses its provider to, the text Lithium has
    /// written for the user, as `write` writes it.
    pub fn writing(mut self, name: impl Into<String>, write: Write) -> Self {
        let name = name.into();
        self.registry.get_mut().expect("the agents are consistent").writers.insert(name.clone(), (name, write));
        self
    }

    /// The agents' names: the first registered, then the others by name.
    fn names(&self) -> Vec<String> {
        let registry = self.read();
        let others = registry.constructors.keys().filter(|name| registry.first.as_ref() != Some(*name));
        registry.first.iter().chain(others).cloned().collect()
    }

    fn read(&self) -> RwLockReadGuard<'_, Registry> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.registry.read().expect("the agents are consistent")
    }
}

/// The threads a daemon serves, kept in its store, the agents it can start them on, the `git` it learns of their
/// folders by and makes their worktrees with, and the terminals it opens in their folders.
pub(crate) struct Daemon {
    agents: Agents,
    store: Store,
    git: Git,
    terminals: Terminals,
    pub(crate) machines: Arc<Machines>,
    /// Held while a thread joins it and while the list is taken, so that a client that asks for the list is told
    /// of every thread, as it stands or as it joins.
    threads: Mutex<HashMap<ThreadId, Served>>,
    /// The starts under way, by what their clients named them, each the one place its outcome comes to, so that a
    /// start sent again while it is under way is answered with that outcome. Taken before `threads`, never after.
    starting: Mutex<HashMap<SendId, Arc<Starting>>>,
    list: Listing,
    /// The folders the user added, under which the threads are kept. Never taken while `threads` is held, but by
    /// [`Self::list`].
    projects: Arc<Projects>,
    /// The account each agent's threads run under, by the agent's name, once a thread of it has started or it has been
    /// asked for its limits.
    limits: AccountLimits,
    /// When each account was last asked for its limits outside any turn.
    asking: Asking,
    /// The user's accounts with the providers, each an agent among `agents`.
    accounts: Accounts,
    /// The models each agent offers, by the agent's name, once its provider has listed them, with the options offered
    /// beside each: one list for the agent, held while the daemon runs.
    models: Arc<Mutex<HashMap<String, ModelList>>>,
    remembering: Remembering,
    writing: Writing,
    linear: Arc<Linear>,
    default_mode: DefaultMode,
    schedules: Schedules,
    /// Where the threads without a project are kept, and whether this daemon offers them.
    scratch: Scratch,
    /// What asks for linked pull requests to be read at once, which each thread's moments tell.
    syncing: Arc<Syncing>,
    /// Where each thread's agent says what its provider's subagents do, and where that is heard, until it is taken to
    /// be done, as [`crate::subagents::run`] does it.
    natives: Natives,
    heard: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Said>>>,
}

/// A thread to start, as an agent's launch and a scheduled task's run start one: on `agent`, in `folder` or with
/// `worktree` in a new worktree of it, as the start `start`, with `message`, sent by the name given, as its first.
pub(crate) struct Launch<'a> {
    pub start: SendId,
    pub agent: &'a str,
    pub folder: &'a str,
    pub worktree: Option<&'a NewWorktree>,
    pub message: Option<(String, SendId)>,
    /// What the thread runs on, if its agent takes such a choice.
    pub selection: Option<Selection>,
}

/// Why a launch left no thread holding its message, in words for the user.
pub(crate) enum Unlaunched {
    /// No thread was started.
    Unstarted(String),
    /// The thread was started, but its message was not kept.
    Unkept(Arc<Thread>, String),
}

/// Why no models are listed for an agent that takes no choice of what it runs on.
const NOT_CHOSEN: &str = "Lithium cannot change the model or the permission mode of this agent yet.";

/// The limits of the account each agent's threads run under, by the agent's name, and where each change to them is
/// told.
struct AccountLimits(Mutex<HashMap<String, Account>>, Listing);

impl AccountLimits {
    /// The account of the agent registered as `name`, of which `agent` is one, whose program is started as
    /// `launching` says, made as `agent` says its provider tells of limits if no thread of it has started before.
    fn of(&self, name: &str, agent: &dyn Agent, launching: Launching) -> Account {
        let mut accounts = self.0.lock().expect("the accounts are consistent");
        let made = || Account::telling(agent.hears_limits(), self.1.clone());
        let account = accounts.entry(name.to_owned()).or_insert_with(made).clone();
        account.launched(launching);
        account
    }

    /// The account of the agent registered as `name`, whose provider is asked for its limits, as [`limits`] says.
    ///
    /// [`limits`]: crate::limits
    fn asked(&self, name: &str) -> Account {
        let mut accounts = self.0.lock().expect("the accounts are consistent");
        accounts.entry(name.to_owned()).or_insert_with(|| Account::telling(true, self.1.clone())).clone()
    }

    /// Forgets what was heard of the limits of the account of the agent named `name`, if there is one, as
    /// [`Account::forget`] says.
    fn forget(&self, name: &str) {
        if let Some(account) = self.0.lock().expect("the accounts are consistent").get(name) {
            account.forget();
        }
    }

    /// The limits of the account of the agent named `name`, once a thread of it has started or it has been asked.
    fn limits(&self, name: &str) -> Option<lithium_protocol::Limits> {
        self.0.lock().expect("the accounts are consistent").get(name).map(Account::limits)
    }
}

/// Why the daemon cannot do what a client asked of the thread `id`, which it does not have, in words for the user.
pub(crate) fn no_such_thread(id: ThreadId) -> String {
    format!("this daemon has no thread {}", id.0)
}

/// A thread's terminal, as a client that asked for it is given it.
pub(crate) enum Opened {
    /// The terminal that runs, or was started, to follow.
    Terminal(Following, Feed),
    /// The terminal asked for no longer runs.
    Ended,
    /// None could be started, for this reason, in words for the user.
    Failed(String),
}

/// A start under way, where its outcome comes once it has one. One whose making ends without one, as a making that
/// panics does, closes, once it is no longer under way.
struct Starting(watch::Receiver<Option<Result<Arc<Thread>, String>>>);

/// A start's making, which tells the start's outcome to those that wait on it, and has the start no longer under way
/// however the making ends, a panic included, if the thread it made has not already, as it joined the table, before
/// they hear of it.
struct Ending<'a> {
    daemon: &'a Daemon,
    send_id: SendId,
    under_way: &'a Arc<Starting>,
    telling: watch::Sender<Option<Result<Arc<Thread>, String>>>,
}

impl Ending<'_> {
    fn tell(self, outcome: &Result<Arc<Thread>, String>) {
        self.telling.send_replace(Some(outcome.clone()));
    }
}

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        forget(&mut self.daemon.starting(), self.send_id, self.under_way);
    }
}

/// Has the start named `send_id`, whose outcome `under_way` holds, no longer under way among `starting`, unless another
/// of that name has taken its place there.
fn forget(starting: &mut HashMap<SendId, Arc<Starting>>, send_id: SendId, under_way: &Arc<Starting>) {
    if starting.get(&send_id).is_some_and(|other| Arc::ptr_eq(other, under_way)) {
        starting.remove(&send_id);
    }
}

/// Why a thread's folder is not put back as it rewinds, where it is not in a worktree of its own, as T3 Code says it.
const SHARED_WORKSPACE: &str = "File restore requires an isolated worktree. This workspace may contain changes from \
     another thread or a side chat. Rewind the conversation without restoring files instead, or delete side chats you \
     no longer need.";

/// Whether the thread `id` among `threads` works in a worktree the daemon made for it, that no other thread works in,
/// inside, or around, but its own descendants, its children and theirs, that have ended and have nothing to answer,
/// as T3 Code walks a thread's ancestry to find them.
fn restorable(threads: &HashMap<ThreadId, Served>, id: ThreadId) -> bool {
    let Some(served) = threads.get(&id).filter(|served| served.origin.worktree.is_some()) else { return false };
    let folder = PathBuf::from(served.thread.folder());
    let descends = |thread: &Thread| {
        let mut from = thread.delegated_from().map(|from| from.thread);
        let mut seen = HashSet::new();
        while let Some(parent) = from.filter(|parent| seen.insert(*parent)) {
            if parent == id {
                return true;
            }
            from = threads.get(&parent).and_then(|served| served.thread.delegated_from()).map(|from| from.thread);
        }
        false
    };
    threads.iter().filter(|(other, _)| **other != id).all(|(_, other)| {
        let theirs = PathBuf::from(other.thread.folder());
        let apart = !theirs.starts_with(&folder) && !folder.starts_with(&theirs);
        apart || (other.thread.settled() && descends(&other.thread))
    })
}

/// A thread the daemon serves, what reads where its folder stands in Git, how it began, as its file records it: the
/// worktree the daemon made for it, if it made one, and the commit the folder was at, if Git could say, which what has
/// changed in it is told from; and its terminal, if it has had one, which ends as it is dropped.
struct Served {
    thread: Arc<Thread>,
    head: Heads,
    origin: Origin,
    terminal: Option<Terminal>,
    checkpoints: Checkpoints,
}

/// What is the daemon's own of all that a thread is served with: where its threads are kept, what is told of their
/// changes, the `git` it runs for their folders, what is asked to read their pull requests, and where their agents'
/// subagents are told of.
struct Serving<'a> {
    store: &'a Store,
    list: &'a Listing,
    git: &'a Git,
    syncing: &'a Arc<Syncing>,
    natives: &'a Natives,
}

impl Served {
    /// The thread `stored`, answered by `agent`, as the daemon serves it with `serving`, whether it has just made it
    /// or found it on starting, run under `account`, its agent's.
    fn taken_up(
        mut stored: StoredThread,
        agent: Box<dyn Agent>,
        chooses: bool,
        account: Account,
        serving: Serving<'_>,
    ) -> Self {
        let Serving { store, list, git, syncing, natives } = serving;
        // A thread whose file holds no choice runs on the defaults, if its agent takes one.
        let held = stored.thread.selection.take();
        stored.thread.selection = chooses.then(|| held.unwrap_or_default());
        let origin = std::mem::take(&mut stored.origin);
        let checkpoints = Checkpoints::of(git.clone(), stored.thread.id, stored.thread.started_by);
        let thread = Arc::new(Thread::start_with(
            stored,
            store.clone(),
            agent,
            list.clone(),
            account,
            Some(checkpoints.clone()),
            natives.clone(),
        ));
        crate::sync::follow(&thread, syncing);
        Self { head: Heads::follow(&thread, git.clone()), thread, origin, terminal: None, checkpoints }
    }
}

impl Daemon {
    /// A daemon serving every thread in `store` whose agent is one of `agents`, running `git` for their folders, read
    /// as [`Store::load_threads`] says, and opening `terminals` in them. A thread file that cannot be read, or whose
    /// agent is not among them, is reported on stderr and left as it is. Must be called inside a Tokio runtime; the
    /// error is the failure to list the store's threads.
    pub(crate) fn open(store: Store, agents: Agents, git: Git, terminals: Terminals) -> io::Result<Self> {
        let mut threads = HashMap::new();
        let (list, _) = broadcast::channel(LIST_BACKLOG);
        let limits = AccountLimits(Mutex::default(), list.clone());
        let projects = Arc::new(Projects::open(store.projects().to_owned(), list.clone())?);
        let accounts = Accounts::open(store.accounts().to_owned(), store.profiles().to_owned(), &agents)?;
        for (agent, commander, changed) in agents.take_changing() {
            tokio::spawn(tell_commands(agent, commander, changed, list.downgrade()));
        }
        let schedules = Schedules::open(store.schedules().to_owned())?;
        let syncing = Arc::default();
        let (natives, heard) = Natives::channel();
        let mut stored = Vec::new();
        store.load_threads(|loaded| {
            let loaded = match loaded {
                Ok(loaded) => loaded,
                Err(error) => {
                    eprintln!("lithiumd: {error}");
                    return;
                }
            };
            let id = loaded.thread.id;
            if agents.constructor(&loaded.thread.agent).is_none() {
                eprintln!(
                    "lithiumd: not loading thread {}, which is left as it is: this daemon has no agent named \"{}\"",
                    id.0, loaded.thread.agent
                );
                return;
            }
            stored.push(store.resume(loaded));
        })?;
        place_in_projects(&projects, &mut stored, &git)
            .map_err(|error| io::Error::new(error.kind(), format!("the projects cannot be kept: {error}")))?;
        for mut stored in stored {
            let constructor = agents.constructor(&stored.thread.agent).expect("only a thread of an agent is loaded");
            // A subagent's child shows what its provider ran, and nothing more unless the subagent runs again.
            let agent: Box<dyn Agent> = match stored.thread.delegated_from.as_ref().is_some_and(|from| from.native) {
                true => Box::new(Relay::default()),
                false => constructor(Path::new(&stored.thread.folder), stored.kept.take()),
            };
            let chooses = agents.chooses(&stored.thread.agent);
            let account = limits.of(&stored.thread.agent, agent.as_ref(), agents.launching(&stored.thread.agent));
            let id = stored.thread.id;
            let serving = Serving { store: &store, list: &list, git: &git, syncing: &syncing, natives: &natives };
            threads.insert(id, Served::taken_up(stored, agent, chooses, account, serving));
        }
        let loaded: Vec<Arc<Thread>> = threads.values().map(|served: &Served| served.thread.clone()).collect();
        let machines = Arc::new(Machines::new(store.machines().to_owned()));
        let models = Arc::default();
        let listing = |agent: String| -> ListFuture { Box::pin(listing(&agents, &models, agent)) };
        crate::delegation::resume(&store, &machines, &loaded, &listing);
        let endpoint = agents.linear.clone().unwrap_or_else(|| linear::ENDPOINT.to_owned());
        let linear = Arc::new(Linear::new(store.linear().to_owned(), endpoint));
        Ok(Self {
            linear,
            agents,
            machines,
            remembering: Remembering::open(store.remembered().to_owned()),
            writing: Writing::open(store.writer().to_owned()),
            default_mode: DefaultMode::open(store.defaults().to_owned()),
            scratch: Scratch::new(store.home().clone()),
            store,
            git,
            terminals,
            threads: Mutex::new(threads),
            starting: Mutex::default(),
            list,
            projects,
            limits,
            asking: Asking::default(),
            accounts,
            models,
            schedules,
            syncing,
            natives,
            heard: Mutex::new(Some(heard)),
        })
    }

    /// Where each thread's agent says what its provider's subagents do.
    pub(crate) fn natives(&self) -> &Natives {
        &self.natives
    }

    /// Where each thread's agent says what its provider's subagents do, the first time it is asked, for that to be
    /// done.
    pub(crate) fn take_subagents(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<Said>> {
        self.heard.lock().expect("the subagents' feed is taken once").take()
    }

    /// Starts a thread on the agent registered as `agent`, or on the first registered if `agent` is `None`, working
    /// in `folder`, or with `worktree` in a new worktree of the repository `folder` is in, and keeps the commit the
    /// folder is at as it starts, if Git can say, unless the start its client named `send_id` started one the daemon
    /// still has, the one of lowest id should several carry its name, or is under way, when it is a start sent again,
    /// answered as the first is. The error says, for the user, why there is none, and then there is no new worktree or
    /// branch either, and the start, sent again, is carried out afresh. Must be called inside a Tokio runtime.
    ///
    /// A start in the scratch folder is a thread without a project: it works in a folder of its own, made there and
    /// named by `first`, the text of the message it is to be sent first, as [`scratch::claim`] names it, with no
    /// worktree whatever `worktree` asks, as T3 Code turns such a request into a start in the thread's own folder.
    pub(crate) async fn start(
        &self,
        send_id: SendId,
        agent: Option<&str>,
        folder: &str,
        worktree: Option<&NewWorktree>,
        first: Option<&str>,
    ) -> Result<Arc<Thread>, String> {
        loop {
            let (under_way, making) = {
                let mut starting = self.starting();
                let threads = self.lock();
                // A thread deleted stays in the table a moment after the list is told it left, and is passed over, as
                // a start of it sent after that moment finds none.
                // More than one carries it only where a power cut brought back a thread whose deletion the disk had
                // yet to keep, or a file was copied by hand; the first is the start's.
                let started = threads.iter().filter(|(_, served)| {
                    served.thread.started_by() == Some(send_id) && served.thread.hold_summary().is_some()
                });
                if let Some((_, served)) = started.min_by_key(|(id, _)| id.0) {
                    return Ok(served.thread.clone());
                }
                match starting.get(&send_id) {
                    Some(under_way) => (under_way.clone(), None),
                    None => {
                        let (telling, outcome) = watch::channel(None);
                        let under_way = Arc::new(Starting(outcome));
                        starting.insert(send_id, under_way.clone());
                        (under_way, Some(telling))
                    }
                }
            };
            // Only the start that put its making among those under way makes it, and only while it is there.
            if let Some(telling) = making {
                let ending = Ending { daemon: self, send_id, under_way: &under_way, telling };
                let outcome = self.make(send_id, &under_way, agent, folder, worktree, first).await;
                ending.tell(&outcome);
                return outcome;
            }
            let mut outcome = under_way.0.clone();
            // A making that ended without an outcome is no longer under way, so the start goes back to find where it
            // stands now.
            if let Ok(told) = outcome.wait_for(Option::is_some).await {
                return told.clone().expect("waited for an outcome");
            }
        }
    }

    /// Makes the thread a start named `send_id`, which `under_way` holds the outcome of, asks for, as
    /// [`Self::start`] says, and has the start no longer under way in the moment the thread joins the table.
    async fn make(
        &self,
        send_id: SendId,
        under_way: &Arc<Starting>,
        agent: Option<&str>,
        folder: &str,
        worktree: Option<&NewWorktree>,
        first: Option<&str>,
    ) -> Result<Arc<Thread>, String> {
        let default = self.agents.first();
        let Some(agent) = agent.or(default.as_deref()) else {
            return Err("this daemon has no agents".to_owned());
        };
        let Some(constructor) = self.agents.constructor(agent) else {
            let known: Vec<String> = self.agents.read().constructors.keys().cloned().collect();
            let known = known.join(", ");
            return Err(format!("this daemon has no agent named \"{agent}\"; it has {known}"));
        };
        let (chooses, launching) = (self.agents.chooses(agent), self.agents.launching(agent));
        // Known by its folder, as T3 Code knows its own, where this daemon offers such threads. The scratch folder
        // may be gone, as after the user cleared it, and is made again with the thread's own, as T3 Code makes it.
        let scratch = self.scratch.folder(&self.git).await.ok();
        let folder = match scratch.as_deref() == Some(folder) {
            true => folder.to_owned(),
            false => resolve_folder(folder)?,
        };
        let alone = scratch.is_some_and(|scratch| scratch == folder);
        let (project, folder, worktree) = match alone {
            true => (self.no_project().await?.id, own_folder(folder, first.unwrap_or_default(), send_id).await?, None),
            false => (self.project_of(folder.clone()).await?, folder, worktree),
        };
        let own = alone.then(|| folder.clone());
        let (path, mut origin, made) = self.place(folder, worktree).await?;
        origin.project = Some(project);
        let (store, name) = (self.store.clone(), agent.to_owned());
        // Made before the thread's file is, so that a making that fails in the agent's own code leaves no thread.
        let agent = constructor(Path::new(&path), None);
        let created = tokio::task::spawn_blocking(move || store.create(&name, &path, &origin, send_id)).await;
        let stored = match created.map_err(io::Error::other).flatten() {
            Ok(stored) => stored,
            Err(error) => {
                // Only an empty folder goes, which is the one just made.
                let _ = own.map(std::fs::remove_dir);
                return Err(self.unplaced(made, format!("the daemon cannot keep a new thread: {error}")).await);
            }
        };
        let id = stored.thread.id;
        // A branch the daemon named for itself is named again from the thread's first message, as T3 Code names it.
        let (writer, home) = (self.writer(), self.projects.get(project).map(|project| project.folder));
        let renaming = match (&made, worktree, home) {
            (Some(made), Some(NewWorktree { branch: None, .. }), Some(home)) if writer.can_write() => {
                Some((made.worktree.path.clone(), made.worktree.branch.clone(), home))
            }
            _ => None,
        };
        let mut starting = self.starting();
        let mut threads = self.lock();
        let account = self.limits.of(&stored.thread.agent, agent.as_ref(), launching);
        let served = Served::taken_up(stored, agent, chooses, account, self.serving());
        served.head.read();
        let thread = served.thread.clone();
        if let Some((worktree, branch, project)) = renaming {
            let (git, store, heads) = (self.git.clone(), self.store.clone(), served.head.clone());
            crate::naming::name_branch(&thread, BranchNaming { writer, git, store, project, worktree, branch, heads });
        }
        threads.insert(id, served);
        forget(&mut starting, send_id, under_way);
        drop((threads, starting));
        self.touch(project);
        Ok(thread)
    }

    /// Starts the thread `launch` describes, as [`Self::start`] does, and sends it the launch's message, to run on the
    /// launch's selection, or else, with no message, has it hold that selection until one comes.
    pub(crate) async fn launch(&self, launch: Launch<'_>) -> Result<Arc<Thread>, Unlaunched> {
        let Launch { start, agent, folder, worktree, message, selection } = launch;
        let first = message.as_ref().map(|(text, _)| text.as_str());
        let thread = self.start(start, Some(agent), folder, worktree, first).await.map_err(Unlaunched::Unstarted)?;
        match (message, selection) {
            (Some((text, send_id)), selection) => {
                let sent = Sent { text, send_id, selection, steer: None, attachments: Vec::new(), unattended: true };
                if let Err(why) = thread.send(sent) {
                    return Err(Unlaunched::Unkept(thread, why));
                }
            }
            (None, Some(selection)) => thread.select(selection),
            (None, None) => {}
        }
        Ok(thread)
    }

    /// Starts the child thread of `task`, which `parent` delegated, on the task's agent, in the parent's folder, or
    /// with `worktree` in a new worktree of the repository it is in, waiting on `prompt`, its first message, as the
    /// task's selection says; or none, once the place made for it is taken away, if the task was stopped as it was
    /// made, as [`Thread::disposed`] says. The error says, for the agent, why there is none, in Git's words where Git
    /// refused.
    pub(crate) async fn start_child(
        &self,
        parent: &Thread,
        task: &Task,
        worktree: Option<&NewWorktree>,
        prompt: String,
    ) -> Result<Option<Arc<Thread>>, String> {
        let Some(constructor) = self.agents.constructor(&task.agent) else {
            return Err(format!("this daemon has no agent named \"{}\"", task.agent));
        };
        self.make_child(parent, task, worktree, prompt, |folder| constructor(Path::new(folder), None)).await
    }

    /// Starts the child thread of `task`, a subagent `parent`'s provider runs, in the parent's folder, waiting on
    /// `prompt`, its first message, and shown by `relay`. The error says why there is none.
    pub(crate) async fn start_subagent(
        &self,
        parent: &Thread,
        task: &Task,
        prompt: String,
        relay: Relay,
    ) -> Result<Arc<Thread>, String> {
        let made = self.make_child(parent, task, None, prompt, move |_| Box::new(relay)).await?;
        made.ok_or_else(|| "the task was stopped before its child thread started".to_owned())
    }

    /// Makes the child thread of `task`, as [`Self::start_child`] says, its agent made by `agent` of its folder.
    async fn make_child(
        &self,
        parent: &Thread,
        task: &Task,
        worktree: Option<&NewWorktree>,
        prompt: String,
        agent: impl FnOnce(&str) -> Box<dyn Agent>,
    ) -> Result<Option<Arc<Thread>>, String> {
        let (chooses, launching) = (self.agents.chooses(&task.agent), self.agents.launching(&task.agent));
        let ids = SendId::new().and_then(|start| Ok((start, SendId::new()?)));
        let (start, message) = ids.map_err(|error| format!("the daemon cannot name the child's start: {error}"))?;
        let (folder, mut origin, made) = self.place(parent.folder(), worktree).await?;
        origin.project = Some(parent.project());
        if parent.disposed(task.id) {
            self.unplaced(made, String::new()).await;
            return Ok(None);
        }
        let agent = agent(&folder);
        let first = ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: prompt,
            send_id: Some(message),
            selection: task.selection.clone(),
            attachments: Vec::new(),
            held: false,
            unattended: true,
        };
        let native = task.is_native();
        let from = DelegatedFrom { thread: parent.id(), task: task.id, title: task.title.clone(), native };
        let (store, id, name) = (self.store.clone(), task.child, task.agent.clone());
        let created =
            tokio::task::spawn_blocking(move || store.create_child(id, &name, &folder, &origin, start, from, &first))
                .await;
        let stored = match created.map_err(io::Error::other).flatten() {
            Ok(stored) => stored,
            Err(error) => {
                return Err(self.unplaced(made, format!("the daemon cannot keep a new thread: {error}")).await);
            }
        };
        let mut threads = self.lock();
        let account = self.limits.of(&stored.thread.agent, agent.as_ref(), launching);
        let served = Served::taken_up(stored, agent, chooses, account, self.serving());
        served.head.read();
        let thread = served.thread.clone();
        threads.insert(id, served);
        Ok(Some(thread))
    }

    /// Where a thread starting in `folder` works, or with `worktree`, in a new worktree of the repository `folder` is
    /// in, and how it began, as its file is to record it, with the worktree made for it, held until the thread is
    /// served or [`Self::unplaced`]. The error says, for the user, why there is no such place, in Git's words where
    /// Git refused, and then nothing is made.
    async fn place(
        &self,
        folder: String,
        worktree: Option<&NewWorktree>,
    ) -> Result<(String, Origin, Option<Made>), String> {
        let Some(NewWorktree { branch, base }) = worktree else {
            let started_at = self.git.commit(Path::new(&folder)).await;
            return Ok((folder, Origin { started_at, ..Origin::default() }, None));
        };
        let (worktrees, folder) = (self.store.home().worktrees(), Path::new(&folder));
        let made = self.git.make_worktree(folder, branch.as_deref(), base.as_deref(), &worktrees).await?;
        let (worktree, started_at) = (Some(made.worktree.clone()), Some(made.commit().to_owned()));
        let origin = Origin { worktree, started_at, project: None };
        Ok((made.folder.clone(), origin, Some(made)))
    }

    /// `why` a start failed, once the worktree [`Self::place`] `made` for it, if any, is taken away.
    async fn unplaced(&self, made: Option<Made>, why: String) -> String {
        match made {
            Some(made) => self.git.undone(&made, why).await,
            None => why,
        }
    }

    /// The project of `folder`, absolute and with its links resolved, which is made if no project has it, as `t3
    /// <path>` makes one. The error says, for the user, why there is none.
    async fn project_of(&self, folder: String) -> Result<ProjectId, String> {
        let projects = self.projects.clone();
        let found = tokio::task::spawn_blocking(move || projects.of_folders([folder.as_str()])).await;
        match found.map_err(io::Error::other).flatten() {
            Ok(found) => Ok(found[0].id),
            Err(error) => Err(format!("the daemon cannot keep a new project: {error}")),
        }
    }

    /// Takes it that the project `id` is at work now, as T3 Code counts a project's activity, which its record then
    /// keeps. Written in place, as what is remembered is, so that nothing writes the state after its caller is done.
    pub(crate) fn touch(&self, id: ProjectId) {
        self.projects.touch(id);
    }

    /// Adds the folder at `folder`, as the user typed it, as a project, as [`ClientMessage::AddProject`] says, or
    /// finds the project that has it. The error says, for the user, why there is neither.
    ///
    /// [`ClientMessage::AddProject`]: lithium_protocol::ClientMessage::AddProject
    pub(crate) async fn add_project(&self, folder: String) -> Result<Project, String> {
        let projects = self.projects.clone();
        let added = tokio::task::spawn_blocking(move || {
            let folder = made_folder(&folder)?;
            let found = projects.of_folders([folder.as_str()]);
            found
                .map(|mut found| found.remove(0))
                .map_err(|error| format!("the daemon cannot keep the project: {error}"))
        });
        added.await.unwrap_or_else(|_| Err("the daemon failed in adding the project".to_owned()))
    }

    /// The project that holds the threads without a project, as [`ClientMessage::NoProject`] says: the one whose
    /// folder is the scratch folder, which is made, with that folder, if there is none. The error says, for the user,
    /// why there is none.
    ///
    /// [`ClientMessage::NoProject`]: lithium_protocol::ClientMessage::NoProject
    pub(crate) async fn no_project(&self) -> Result<Project, String> {
        let folder = self.scratch.folder(&self.git).await?;
        let projects = self.projects.clone();
        let found = tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&folder)
                .map_err(|error| format!("cannot make the folder for threads without a project: {error}"))?;
            let found = projects.of_folder_titled(&resolve_folder(&folder)?, scratch::TITLE);
            found.map_err(|error| format!("the daemon cannot keep the project: {error}"))
        });
        found.await.unwrap_or_else(|_| Err("the daemon failed in making the project".to_owned()))
    }

    /// The scratch folder, a start in which is a thread without a project, if this daemon offers such threads.
    pub(crate) async fn scratch_folder(&self) -> Option<String> {
        self.scratch.folder(&self.git).await.ok()
    }

    /// Turns the thread `id`, one without a project, into a project where it stands, as
    /// [`ClientMessage::ProjectFromThread`] says and T3 Code's Turn into project does, refusing what it refuses, in
    /// its words: the project is titled with the thread's title, or by its folder's name where it has none yet, and
    /// has the thread's own folder, and the thread moves to it with every other thread without a project that works
    /// in that folder, and the scheduled tasks bound to them. A thread whose project has that folder already is one
    /// an earlier turning left partly moved, which this ends. The error says, for the user, why it was not done, and
    /// the threads moved until then stay moved.
    ///
    /// [`ClientMessage::ProjectFromThread`]: lithium_protocol::ClientMessage::ProjectFromThread
    pub(crate) async fn project_from_thread(&self, id: ThreadId) -> Result<Project, String> {
        let stands = |thread: &Thread| {
            let held = thread.hold_summary()?;
            let summary = held.summary();
            Some((summary.project, summary.folder.clone(), summary.title.clone()))
        };
        let thread = self.thread(id).ok_or("Thread not found.")?;
        let (project, folder, title) = stands(&thread).ok_or("Thread not found.")?;
        let scratch = self.scratch.folder(&self.git).await.ok();
        let alone = |project: ProjectId| {
            let held = self.projects.get(project).map(|project| project.folder);
            held.is_some() && held == scratch
        };
        let own = scratch.as_deref().is_some_and(|scratch| scratch::holds(scratch, &folder));
        let rooted = self.projects.get(project).is_some_and(|project| project.folder == folder);
        if !own || !(alone(project) || rooted) {
            return Err("Only a No project thread with its own folder can become a project.".to_owned());
        }
        let served: Vec<(ThreadId, Arc<Thread>)> =
            self.lock().iter().map(|(id, served)| (*id, served.thread.clone())).collect();
        let works_there = |(other, thread): (ThreadId, Arc<Thread>)| {
            let (project, theirs, title) = stands(&thread)?;
            (theirs == folder && alone(project)).then_some((other, thread, title))
        };
        let mut moving: Vec<(ThreadId, Arc<Thread>, String)> = served.into_iter().filter_map(works_there).collect();
        // The thread asked of first, as T3 Code names the first that works.
        moving.sort_unstable_by_key(|(other, ..)| (*other != id, other.0));
        if let Some((_, _, title)) = moving.iter().find(|(_, other, _)| other.working()) {
            return Err(format!("\"{title}\" is still working. Finish or stop it first."));
        }
        let projects = self.projects.clone();
        let made = tokio::task::spawn_blocking(move || match title.is_empty() {
            true => projects.of_folders([folder.as_str()]).map(|mut found| found.remove(0)),
            false => projects.of_folder_titled(&folder, &title),
        });
        let Ok(Ok(project)) = made.await else { return Err("Could not create the project.".to_owned()) };
        let threads: Vec<ThreadId> = moving.iter().map(|(id, ..)| *id).collect();
        if self.schedules.move_threads(&threads, project.id).is_err() {
            return Err("Could not move the thread's scheduled tasks.".to_owned());
        }
        for (_, other, title) in &moving {
            if other.move_to(project.id).is_err() {
                return Err(format!("Could not move \"{title}\". Try again."));
            }
        }
        Ok(project)
    }

    /// Renames the project `id` to `title`. The error says, for the user, why not.
    pub(crate) async fn rename_project(&self, id: ProjectId, title: String) -> Result<Project, String> {
        let projects = self.projects.clone();
        let renamed = tokio::task::spawn_blocking(move || projects.rename(id, &title)).await;
        renamed.unwrap_or_else(|_| Err("the daemon failed in renaming the project".to_owned()))
    }

    /// Sets what the new threads of the project `id` start on to `defaults`. The error says, for the user, why not.
    pub(crate) async fn set_project_defaults(&self, id: ProjectId, defaults: Defaults) -> Result<Project, String> {
        let projects = self.projects.clone();
        let set = tokio::task::spawn_blocking(move || projects.set_defaults(id, defaults)).await;
        set.unwrap_or_else(|_| Err("the daemon failed in setting the project's defaults".to_owned()))
    }

    /// Sets the permission mode new threads start in where their project names none, and tells the list if that
    /// changes it.
    pub(crate) fn set_default_mode(&self, mode: RuntimeMode) {
        if self.default_mode.set(mode) {
            // Fails only where no one follows the list.
            let _ = self.list.send(ListChange::NewThreads(mode, self.remembering.last()));
        }
    }

    /// What new threads start on where their project says nothing, as a connection that follows the list is told.
    pub(crate) fn new_threads(&self) -> DaemonMessage {
        DaemonMessage::NewThreads { mode: self.default_mode.get(), agent: self.remembering.last() }
    }

    /// Removes the project `id`: deletes each of its threads, the newest first, as [`Self::delete`] does, leaving its
    /// worktree, and then the project, as T3 Code removes one. The error says, for the user, why it was not removed,
    /// which leaves the threads deleted until then deleted.
    pub(crate) async fn remove_project(&self, id: ProjectId) -> Result<(), String> {
        if self.projects.get(id).is_none() {
            return Err(no_such_project(id));
        }
        let mut threads: Vec<ThreadId> = self
            .lock()
            .iter()
            .filter(|(_, served)| served.thread.hold_summary().is_some() && served.thread.project() == id)
            .map(|(thread, _)| *thread)
            .collect();
        // A child before the thread it was delegated from, as T3 Code deletes them.
        threads.sort_unstable_by_key(|thread| std::cmp::Reverse(thread.0));
        for thread in threads {
            match self.delete(thread, false).await {
                // One another client deleted meanwhile is gone already.
                Err(_) if self.thread(thread).is_none() => {}
                Err(reason) => return Err(format!("thread {} was not deleted, nor the project: {reason}", thread.0)),
                Ok(_) => {}
            }
        }
        let projects = self.projects.clone();
        let removed = tokio::task::spawn_blocking(move || projects.remove(id)).await;
        removed.unwrap_or_else(|_| Err("the daemon failed in removing the project".to_owned()))
    }

    /// The daemon's scheduled tasks.
    pub(crate) fn schedules(&self) -> &Schedules {
        &self.schedules
    }

    /// Whether `folder` is in a Git repository the daemon could make a worktree of, one with a commit.
    pub(crate) async fn in_repository(&self, folder: &str) -> bool {
        self.git.commit(Path::new(folder)).await.is_some()
    }

    /// The daemon's connection to Linear.
    pub(crate) fn linear(&self) -> &Arc<Linear> {
        &self.linear
    }

    pub(crate) fn thread(&self, id: ThreadId) -> Option<Arc<Thread>> {
        self.lock().get(&id).map(|served| served.thread.clone())
    }

    /// The thread `id`, for a client to follow, after asking where its folder stands now.
    pub(crate) fn open_thread(&self, id: ThreadId) -> Option<Arc<Thread>> {
        let threads = self.lock();
        let served = threads.get(&id)?;
        served.head.read();
        Some(served.thread.clone())
    }

    /// What reads what has changed in the folder of the thread `id`, if there is one, since the commit the folder was
    /// at when the thread started, or else since the commit it is at now; or, given `turn`, what the turn that item
    /// opened changed, once it has ended. The error says, for the user, why that cannot be told.
    pub(crate) fn diff(
        &self,
        id: ThreadId,
        turn: Option<ItemId>,
    ) -> Option<impl Future<Output = Result<Diff, String>> + Send + 'static> {
        let threads = self.lock();
        let served = threads.get(&id)?;
        let (git, folder, started_at) = (self.git.clone(), served.thread.folder(), served.origin.started_at.clone());
        let (checkpoints, number) = (served.checkpoints.clone(), turn.map(|turn| served.thread.ended_turn(turn)));
        Some(async move {
            let folder = Path::new(&folder);
            match (turn, number) {
                (Some(turn), Some(Some(number))) => checkpoints.diff(folder, number, turn).await,
                (Some(_), _) => Err("that turn has not ended, or is no longer in the conversation".to_owned()),
                (None, _) => git.diff(folder, started_at.as_deref()).await,
            }
        })
    }

    /// What rewinds the conversation of the thread `id` to before the user's message `message`, and with `files` puts
    /// its folder back as it was then, as [`Thread::rewind`] says; which, as in T3 Code, puts back only the folder of
    /// a thread in a worktree the daemon made for it that no other thread works in, inside, or around, but a
    /// descendant of its own that has ended and has nothing to answer. The error says, for the user, why it was not done.
    pub(crate) fn rewind(
        &self,
        id: ThreadId,
        message: ItemId,
        files: bool,
    ) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let thread = {
            let threads = self.lock();
            match threads.get(&id) {
                None => Err(no_such_thread(id)),
                Some(_) if files && !restorable(&threads, id) => Err(SHARED_WORKSPACE.to_owned()),
                Some(served) => Ok(served.thread.clone()),
            }
        };
        async move { thread?.rewind(message, files).await }
    }

    /// What stops the subagent that runs as the task `task` of the thread `thread`, as [`Natives::stop`] says. The
    /// error says, for the user, why it was not stopped.
    pub(crate) fn stop_subagent(
        &self,
        thread: ThreadId,
        task: u32,
    ) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let natives = self.natives.clone();
        async move { natives.stop(thread, task).await }
    }

    /// What tells `tell` where the folder of the thread `id` stands for its Git actions, as
    /// [`crate::git_actions::tell_status`] tells it, if there is such a thread. Each error told says, for the user,
    /// why Git cannot say.
    pub(crate) fn git_status<F: Future<Output = ()> + Send + 'static>(
        &self,
        id: ThreadId,
        tell: impl Fn(Result<GitStatus, String>) -> F + Send + Sync + 'static,
    ) -> Option<impl Future<Output = ()> + Send + 'static> {
        let folder = self.lock().get(&id)?.thread.folder();
        let (git, syncing) = (self.git.clone(), self.syncing.clone());
        Some(async move { crate::git_actions::tell_status(&git, Path::new(&folder), &syncing, tell).await })
    }

    /// The `git` the daemon runs, which runs the user's own programs for a thread too, as `gh`.
    pub(crate) fn git(&self) -> &Git {
        &self.git
    }

    /// What asks for linked pull requests to be read at once.
    pub(crate) fn syncing(&self) -> &Syncing {
        &self.syncing
    }

    fn serving(&self) -> Serving<'_> {
        Serving { store: &self.store, list: &self.list, git: &self.git, syncing: &self.syncing, natives: &self.natives }
    }

    /// Who writes the text Lithium has written for the user, as the user chose.
    pub(crate) fn writing(&self) -> lithium_protocol::Writer {
        self.writing.get()
    }

    /// The names of the agents that can write it.
    pub(crate) fn writers(&self) -> Vec<String> {
        self.agents.writers()
    }

    /// Has `writer` write from now on, if its agent is among those that can, and tells the list if that changes who
    /// does.
    pub(crate) fn set_writer(&self, writer: lithium_protocol::Writer) {
        if self.agents.write(&writer.agent).is_some() && self.writing.set(writer.clone()) {
            // Fails only where no one follows the list.
            let _ = self.list.send(ListChange::Writer(writer));
        }
    }

    /// What a Git action of the thread `id` is carried out with, if there is such a thread.
    pub(crate) fn acting(&self, id: ThreadId) -> Option<Acting> {
        let threads = self.lock();
        let served = threads.get(&id)?;
        Some(Acting {
            git: self.git.clone(),
            thread: served.thread.clone(),
            heads: served.head.clone(),
            writer: self.writer(),
        })
    }

    /// Who writes the text Lithium has written for the user, as the user chose.
    pub(crate) fn writer(&self) -> Writer {
        let chosen = self.writing.get();
        let (provider, write) = self.agents.write(&chosen.agent).unzip();
        let (lister, models) = (self.agents.lister(&chosen.agent), Arc::clone(&self.models));
        let (agent, live) = (chosen.agent.clone(), self.agents.live(&chosen.agent));
        let listing = Arc::new(move || -> ListFuture {
            Box::pin(held_or_listed(agent.clone(), lister.clone(), live, Arc::clone(&models)))
        });
        Writer::new(chosen.clone(), provider.unwrap_or(chosen.agent), write, listing)
    }

    /// What reads the whole of the content kept by `hash`, as text. The error says, for the user, why it cannot be
    /// read.
    pub(crate) fn content(&self, hash: ContentHash) -> impl Future<Output = Result<String, String>> + Send + 'static {
        let store = self.store.clone();
        async move {
            match tokio::task::spawn_blocking(move || store.kept(&hash)).await {
                Ok(Ok(bytes)) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
                Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => Err("it is no longer kept".to_owned()),
                Ok(Err(error)) => Err(format!("the daemon could not read it: {error}")),
                Err(_) => Err("the daemon failed in reading it".to_owned()),
            }
        }
    }

    /// The models the agent named `agent` offers: those its provider listed before, or else those it lists now, which
    /// are held from then on; or, for an agent whose provider learns its models as it goes, those it lists now.
    pub(crate) fn models(&self, agent: String) -> impl Future<Output = ModelList> + Send + 'static {
        listing(&self.agents, &self.models, agent)
    }

    /// The commands and skills the agent named `agent` offers a message in `folder`, as its provider lists them now;
    /// an agent whose provider lists none offers none.
    pub(crate) fn commands(&self, agent: &str, folder: &str) -> impl Future<Output = CommandList> + Send + 'static {
        let commander = self.agents.commander(agent);
        let folder = PathBuf::from(folder);
        async move {
            match commander {
                Some(commander) if folder.is_absolute() => commander(&folder).await,
                _ => CommandList::Listed { commands: Vec::new(), skills: Vec::new() },
            }
        }
    }

    /// The files and folders under `folder` that match `query`, best first, and whether more matched, as
    /// [`files::find`] finds them.
    pub(crate) fn files(
        &self,
        folder: &str,
        query: String,
    ) -> impl Future<Output = (Vec<FileEntry>, bool)> + Send + 'static {
        let (git, folder) = (self.git.clone(), PathBuf::from(folder));
        async move {
            if !folder.is_absolute() {
                return (Vec::new(), false);
            }
            files::find(&git, &folder, &query).await
        }
    }

    /// Where `folder` stands in Git now: in a repository at the head [`Git::head`] reads, in none, as
    /// [`Git::work_tree`] finds it, or unsaid where Git cannot say, as of a folder that is not an absolute path.
    pub(crate) fn standing(&self, folder: &str) -> impl Future<Output = GitStanding> + Send + 'static {
        let (git, folder) = (self.git.clone(), PathBuf::from(folder));
        async move { standing(&git, &folder).await }
    }

    /// The branches of the repository `folder` is in, as [`Git::branches`] lists them, or why Git cannot say, as of a
    /// folder that is not an absolute path.
    pub(crate) fn branches(&self, folder: &str) -> impl Future<Output = BranchList> + Send + 'static {
        let (git, folder) = (self.git.clone(), PathBuf::from(folder));
        async move {
            let listed = match folder.is_absolute() {
                true => git.branches(&folder).await,
                false => Err(format!("{} is not an absolute path", folder.display())),
            };
            match listed {
                Ok(branches) => BranchList::Listed { branches },
                Err(reason) => BranchList::Unsaid { reason },
            }
        }
    }

    /// Moves `folder` to `branch`, or to a new branch of that name with `create`, as [`Git::switch`] does, unless a
    /// thread of the daemon's is at work in the folder's checkout, as T3 Code's server refuses to move a checkout
    /// under a thread at work; and then where the folder stands. The error says, for the user, why it did not move.
    pub(crate) fn switch(
        &self,
        folder: &str,
        branch: String,
        create: bool,
    ) -> impl Future<Output = (Result<(), String>, GitStanding)> + Send + 'static {
        let at_work: Vec<(String, String)> = self
            .lock()
            .values()
            .filter(|served| served.thread.working())
            .map(|served| (served.thread.title(), served.thread.folder()))
            .collect();
        let (git, folder) = (self.git.clone(), PathBuf::from(folder));
        async move {
            if !folder.is_absolute() {
                return (Err(format!("{} is not an absolute path", folder.display())), GitStanding::Unsaid);
            }
            let switched = match at_work_in(&git, &folder, at_work).await {
                Some(busy) => Err(busy),
                None => git.switch(&folder, &branch, create).await,
            };
            (switched, standing(&git, &folder).await)
        }
    }

    /// The threads that match `query`, as [`crate::search`] finds them.
    pub(crate) fn search(&self, query: String) -> impl Future<Output = Found> + Send + 'static {
        let mut threads: Vec<(ThreadId, Arc<Thread>)> =
            self.lock().iter().map(|(id, served)| (*id, served.thread.clone())).collect();
        threads.sort_unstable_by_key(|(id, _)| std::cmp::Reverse(id.0));
        let (projects, ()) = self.projects.listed(|| ());
        let titles: HashMap<ProjectId, String> =
            projects.into_iter().map(|project| (project.id, project.title)).collect();
        async move {
            let searched = tokio::task::spawn_blocking(move || {
                let mut searching = Searching::new(&query);
                for (_, thread) in &threads {
                    thread.read(|snapshot| searching.read(snapshot, titles.get(&snapshot.project).map(String::as_str)));
                }
                searching.found()
            });
            searched.await.unwrap_or_default()
        }
    }

    /// Opens the terminal of the thread `id` for a client whose room for it is `size`: the one that runs, or else one
    /// started in the thread's folder; or `None` if the daemon has no such thread.
    pub(crate) fn open_terminal(&self, id: ThreadId, size: TerminalSize) -> Option<Opened> {
        let mut threads = self.lock();
        let served = threads.get_mut(&id)?;
        served.terminal.take_if(|terminal| terminal.ended());
        if let Some(terminal) = &served.terminal {
            let (following, feed) = terminal.open(size);
            return Some(Opened::Terminal(following, feed));
        }
        let folder = served.thread.folder();
        // The terminal tells a thread that has gone nothing, and does not keep it.
        let thread = Arc::downgrade(&served.thread);
        let told = move |running| thread.upgrade().into_iter().for_each(|thread| thread.terminal_running(running));
        Some(match self.terminals.start(id, Path::new(&folder), size, told) {
            Ok(terminal) => {
                let (following, feed) = served.terminal.insert(terminal).open(size);
                Opened::Terminal(following, feed)
            }
            Err(error) => Opened::Failed(format!("cannot start a shell in {folder}: {error}")),
        })
    }

    /// Follows the terminal `terminal` of the thread `id`, if it runs, for a client whose room for it is `size`,
    /// starting none, or else says it has ended; or `None` if the daemon has no such thread. The daemon keeps only a
    /// thread's last terminal, until another is opened, and one it keeps nothing of has ended.
    pub(crate) fn follow_terminal(&self, id: ThreadId, terminal: TerminalId, size: TerminalSize) -> Option<Opened> {
        let threads = self.lock();
        let kept = threads.get(&id)?.terminal.as_ref().filter(|kept| kept.id() == terminal);
        Some(match kept.filter(|kept| !kept.ended()) {
            Some(kept) => {
                let (following, feed) = kept.follow(size);
                Opened::Terminal(following, feed)
            }
            None => Opened::Ended,
        })
    }

    /// Ends the terminal of the thread `id`, if one runs, as a client asked: it begins to end as it is dropped, as
    /// every follower of it is told, and the thread too, once every process in its shell's session has ended.
    pub(crate) fn close_terminal(&self, id: ThreadId) {
        if let Some(served) = self.lock().get_mut(&id) {
            served.terminal = None;
        }
    }

    /// Asks where the folder of the thread `id` stands now, for a client that shows it again, if the daemon still
    /// has it.
    pub(crate) fn look(&self, id: ThreadId) {
        if let Some(served) = self.lock().get(&id) {
            served.head.read();
        }
    }

    /// Asks where each thread's folder stands now, for a client that has begun to follow the list.
    pub(crate) fn read_heads(&self) {
        self.lock().values().for_each(|served| served.head.read());
    }

    /// What deleting the thread `id` could remove: the worktree the daemon made for it, if no other thread works in
    /// it, with what removing it would lose; or `None`, as for a thread the daemon does not have.
    pub(crate) fn removable(&self, id: ThreadId) -> impl Future<Output = Option<Removable>> + Send + 'static {
        let (worktree, git) = (self.unshared_worktree(id), self.git.clone());
        async move {
            let folder = worktree?.path;
            let uncommitted = git.uncommitted(Path::new(&folder)).await;
            Some(Removable { folder, uncommitted })
        }
    }

    /// The worktree the daemon made for the thread `id`, if it has the thread and no other thread works in it.
    fn unshared_worktree(&self, id: ThreadId) -> Option<Worktree> {
        let threads = self.lock();
        let worktree = threads.get(&id)?.origin.worktree.clone()?;
        // Every folder is named with its links resolved, as the daemon made the worktree's.
        let works_in = |served: &Served| Path::new(&served.thread.folder()).starts_with(&worktree.path);
        let shared = threads.iter().any(|(other, served)| *other != id && works_in(served));
        (!shared).then_some(worktree)
    }

    /// Deletes the thread `id`, as [`Thread::delete`] says, takes it out of the table once it is gone from disk, ends
    /// its agent and its terminal, as [`Thread::stop`] and [`Terminals::end_all_of`] say, and then lets go of its
    /// checkpoints, as [`Checkpoints::forget_all`] says. It returns once the thread is gone from disk; or, if
    /// `remove_worktree`, once the worktree the daemon made for it is removed, if it made one, which Git does only once
    /// nothing of the thread runs, with why not if it was not. The error says, for the user, why the thread was not
    /// deleted.
    pub(crate) async fn delete(&self, id: ThreadId, remove_worktree: bool) -> Result<Option<String>, String> {
        let thread = self.thread(id).ok_or_else(|| no_such_thread(id))?;
        thread.delete(self.store.clone()).await.map_err(|error| error.to_string())?;
        let served = self.lock().remove(&id);
        self.schedules.forget_thread(id);
        let worktree = served.as_ref().and_then(|served| served.origin.worktree.clone()).filter(|_| remove_worktree);
        let forgetting = served.as_ref().map(|served| {
            let repository = served.origin.worktree.as_ref().map(|worktree| worktree.repository.clone());
            (served.checkpoints.clone(), [Some(thread.folder()), repository])
        });
        // Its terminal, if one runs, begins to end as it is dropped, as every follower of it is told.
        drop(served);
        let terminals = self.terminals.clone();
        let ending = async move {
            tokio::join!(thread.stop(), terminals.end_all_of(id));
            if let Some((checkpoints, places)) = forgetting {
                let places: Vec<&Path> = places.iter().flatten().map(Path::new).collect();
                checkpoints.forget_all(&places).await;
            }
        };
        let Some(worktree) = worktree else {
            tokio::spawn(ending);
            return Ok(None);
        };
        ending.await;
        Ok(self.git.remove_worktree(&worktree).await.err())
    }

    /// The names of the agents threads start on, the first being the one a start that names none is on.
    pub(crate) fn agents(&self) -> Vec<String> {
        self.agents.names()
    }

    /// The agents an agent's tools tell a thread on `own` of: those of the user's accounts, in the order of
    /// [`Self::agents`], as T3 Code tells of its provider instances, and `own`, so that the built-in test agent is
    /// named only to a thread on it.
    pub(crate) fn told_agents(&self, own: &str) -> Vec<String> {
        let accounts: Vec<String> = self.accounts().into_iter().map(|account| account.id).collect();
        self.agents().into_iter().filter(|agent| agent == own || accounts.contains(agent)).collect()
    }

    /// Whether the agent named `agent` takes the user's choice of what it runs on.
    pub(crate) fn chooses(&self, agent: &str) -> bool {
        self.agents.chooses(agent)
    }

    /// The models the agent named `agent` offers, if its provider has listed them while the daemon runs.
    pub(crate) fn held_models(&self, agent: &str) -> Option<Vec<Model>> {
        match self.models.lock().expect("the models are consistent").get(agent) {
            Some(ModelList::Listed { models, .. }) => Some(models.clone()),
            _ => None,
        }
    }

    /// What the daemon remembers of the user's choices on each agent, by the agent's name.
    pub(crate) fn remembered(&self) -> BTreeMap<String, Remembered> {
        self.remembering.all()
    }

    /// The agent the user last sent a message on, if any is remembered.
    pub(crate) fn last_agent(&self) -> Option<String> {
        self.remembering.last()
    }

    /// Takes `selection` as what the user last sent on the agent named `agent`, which new threads of the agent start
    /// on, and tells the list if that changes what is remembered.
    pub(crate) fn remember(&self, agent: &str, selection: &Selection) {
        if let Some(remembered) = self.remembering.take(agent, selection) {
            // Fails only where no one follows the list.
            let _ = self.list.send(ListChange::Remembered(agent.to_owned(), remembered));
        }
    }

    /// The model the agent named `agent` names `id`, as its provider listed it, or by its id alone.
    pub(crate) fn model_named(&self, agent: &str, id: String) -> Model {
        crate::delegation::model(self.held_models(agent), id)
    }

    /// The model the agent named `agent` lists that its provider's program says it runs on as `id`: the one listed
    /// under that id, or else the one whose name the provider says stands for it, as Claude's `haiku` stands for a
    /// dated id, but for the one a thread runs on where none is chosen, which names no model of its own; or else one
    /// known by its id alone.
    pub(crate) fn reported_model(&self, agent: &str, id: String) -> Model {
        let models = self.models.lock().expect("the models are consistent");
        let Some(ModelList::Listed { models, resolved, default, .. }) = models.get(agent) else {
            return crate::delegation::model(None, id);
        };
        let named = |model: &&Model| {
            let stands_for = || resolved.get(&model.id).is_some_and(|ids| ids.contains(&id));
            Some(&model.id) != default.as_ref() && stands_for()
        };
        let found = models.iter().find(|model| model.id == id).or_else(|| models.iter().find(named));
        found.cloned().unwrap_or_else(|| crate::delegation::model(None, id))
    }

    /// The daemon's state.
    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    /// The names of the agents that take the user's choice of what they run on.
    pub(crate) fn choosing(&self) -> Vec<String> {
        self.agents.read().listers.keys().cloned().collect()
    }

    /// Whether any client follows the list, for whom the accounts' limits are asked for.
    pub(crate) fn followed(&self) -> bool {
        self.list.receiver_count() > 0
    }

    /// When each account was last asked for its limits.
    pub(crate) fn asking(&self) -> &Asking {
        &self.asking
    }

    /// How each account whose provider can be asked for its limits outside any turn is asked, by the account's id.
    pub(crate) fn askers(&self) -> Vec<(String, Asker)> {
        self.agents.askers()
    }

    /// The account `id`, which is being asked for its limits.
    pub(crate) fn account_asked(&self, id: &str) -> Account {
        self.limits.asked(id)
    }

    /// The user's accounts with the providers, each with its limits.
    pub(crate) fn accounts(&self) -> Vec<lithium_protocol::Account> {
        self.accounts.listed(&self.agents, |id| self.limits.limits(id))
    }

    /// Carries out `change` to the accounts, as [`Accounts::change`] says, and tells the list, returning the id of
    /// the account changed. The models an account offers are asked of its program again after a change, which may
    /// have changed them, and so are its limits, after any change but a new name.
    pub(crate) fn change_account(&self, change: lithium_protocol::AccountChange) -> Result<String, String> {
        // Every change but a new name has the account's program start otherwise, which may sign it in to another
        // account of the provider's, as T3 Code takes a new snapshot of an instance whose settings changed.
        let starts_otherwise = !matches!(change, lithium_protocol::AccountChange::Rename { .. });
        let id = self.accounts.change(&self.agents, change)?;
        self.models.lock().expect("the models are consistent").remove(&id);
        if starts_otherwise {
            self.asking.afresh(&id, || self.limits.forget(&id));
        }
        for (agent, commander, changed) in self.agents.take_changing() {
            tokio::spawn(tell_commands(agent, commander, changed, self.list.downgrade()));
        }
        // Fails only where no one follows the list. The agents that write are told again, as an account added or
        // removed is one more or one fewer.
        let _ = self.list.send(ListChange::Accounts);
        let _ = self.list.send(ListChange::Writer(self.writing()));
        Ok(id)
    }

    /// The tools the daemon serves its agents' programs.
    pub(crate) fn tools(&self) -> &Tools {
        &self.agents.tools
    }

    /// Every thread's summary, in increasing order of id, and every change to the list from then on: the summary of
    /// each thread that starts, and of each whose summary changes, and each thread deleted, after its last summary.
    /// A summary may come again unchanged, but never after a later one of its thread's, so a list that takes each as
    /// it comes ends as every thread stands.
    pub(crate) fn list(&self) -> (Vec<ThreadSummary>, broadcast::Receiver<ListChange>, Vec<Project>) {
        let threads = self.lock();
        // Each summary is held as the list is followed, and the projects too, so that each change is either in the
        // summary read or among those that follow it, never both. A thread deleted stays in the table a moment after
        // the list is told it left, and is left out.
        let held: Vec<HeldSummary> = threads.values().filter_map(|served| served.thread.hold_summary()).collect();
        let (projects, changes) = self.projects.listed(|| self.list.subscribe());
        let mut summaries: Vec<ThreadSummary> = held.iter().map(|held| held.summary().clone()).collect();
        drop(held);
        summaries.sort_unstable_by_key(|summary| summary.id.0);
        (summaries, changes, projects)
    }

    /// Every thread the daemon has, in increasing order of id, but those being deleted.
    pub(crate) fn threads(&self) -> Vec<Arc<Thread>> {
        let threads = self.lock();
        let mut listed: Vec<Arc<Thread>> = threads
            .values()
            .filter(|served| served.thread.hold_summary().is_some())
            .map(|served| served.thread.clone())
            .collect();
        drop(threads);
        listed.sort_unstable_by_key(|thread| thread.id().0);
        listed
    }

    /// The project `id`, if the daemon has it.
    pub(crate) fn project(&self, id: ProjectId) -> Option<Project> {
        self.projects.get(id)
    }

    /// The repository of each project's folder, as Git says now, in increasing order of the project's id.
    pub(crate) fn repositories(&self) -> impl Future<Output = Vec<ProjectRepository>> + Send + 'static {
        let (projects, ()) = self.projects.listed(|| ());
        let git = self.git.clone();
        async move {
            let mut repositories = Vec::with_capacity(projects.len());
            for project in projects {
                let repository = git.repository(Path::new(&project.folder)).await;
                repositories.push(ProjectRepository { project: project.id, repository });
            }
            repositories
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ThreadId, Served>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.threads.lock().expect("the thread table is consistent")
    }

    fn starting(&self) -> MutexGuard<'_, HashMap<SendId, Arc<Starting>>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.starting.lock().expect("the starts under way are consistent")
    }
}

/// Where `folder` stands in Git now: in a repository at the head [`Git::head`] reads, in none, as [`Git::work_tree`]
/// finds it, or unsaid where Git cannot say, as of a folder that is not an absolute path.
async fn standing(git: &Git, folder: &Path) -> GitStanding {
    if !folder.is_absolute() {
        return GitStanding::Unsaid;
    }
    match git.work_tree(folder).await {
        WorkTree::Inside(_) => git.head(folder).await.map_or(GitStanding::Unsaid, GitStanding::At),
        WorkTree::Outside => GitStanding::Outside,
        WorkTree::Unsaid => GitStanding::Unsaid,
    }
}

/// Why `folder`'s checkout may not move to another branch now, as T3 Code's server says it, where any of `at_work`,
/// each thread at work by its title and its folder, works in it: in a folder whose repository's top is the folder's.
async fn at_work_in(git: &Git, folder: &Path, at_work: Vec<(String, String)>) -> Option<String> {
    let top = git.top(folder).await?;
    let mut titles = Vec::new();
    for (title, thread_folder) in at_work {
        if git.top(Path::new(&thread_folder)).await.as_ref() == Some(&top) {
            titles.push(format!("'{title}'"));
        }
    }
    let names = match &titles[..] {
        [] => return None,
        [one] => one.clone(),
        [one, other] => format!("{one} and {other}"),
        [one, other, rest @ ..] => format!("{one}, {other} and {} more", rest.len()),
    };
    let (is, it) = if titles.len() == 1 { ("is", "it") } else { ("are", "them") };
    Some(format!(
        "{names} {is} still working in this checkout. Wait for {it} to finish, or use a worktree for a separate branch."
    ))
}

/// The models the agent named `agent`, of `agents`, offers, as [`held_or_listed`] gives them, holding them in `held`.
fn listing(
    agents: &Agents,
    held: &Arc<Mutex<HashMap<String, ModelList>>>,
    agent: String,
) -> impl Future<Output = ModelList> + Send + 'static + use<> {
    let (lister, live) = (agents.lister(&agent), agents.live(&agent));
    held_or_listed(agent, lister, live, Arc::clone(held))
}

/// The models the agent named `agent` offers, among `models`, which holds those each provider listed before, or else
/// those `lister` lists now, which are held from then on; those it lists now where its provider learns them as it goes,
/// as `live` says; none for an agent with no lister.
async fn held_or_listed(
    agent: String,
    lister: Option<Lister>,
    live: bool,
    models: Arc<Mutex<HashMap<String, ModelList>>>,
) -> ModelList {
    let Some(lister) = lister else { return ModelList::Unavailable { reason: NOT_CHOSEN.to_owned() } };
    let held = models.lock().expect("the models are consistent").get(&agent).cloned().filter(|_| !live);
    if let Some(held) = held {
        return held;
    }
    let listed = lister().await;
    if let ModelList::Listed { .. } = &listed {
        models.lock().expect("the models are consistent").insert(agent, listed.clone());
    }
    listed
}

/// Lists the commands `commander` lists in each folder `changed` names, and tells them to every client that follows
/// `list`, as the commands of `agent`, until the daemon has gone. A folder whose path is not UTF-8 has no client to tell.
async fn tell_commands(
    agent: String,
    commander: Commander,
    mut changed: broadcast::Receiver<PathBuf>,
    list: broadcast::WeakSender<ListChange>,
) {
    loop {
        let folder = match changed.recv().await {
            Ok(folder) => folder,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        let Some(named) = folder.to_str().map(str::to_owned) else { continue };
        let commands = commander(&folder).await;
        let Some(list) = list.upgrade() else { return };
        let _ = list.send(ListChange::Commands(agent.clone(), named, commands));
    }
}

/// Gives each of `stored`, the threads loaded as the daemon starts, in increasing order of id, its project: the one its
/// file records, which is the one it was last moved to, if it was moved, and else the one it started in, while there
/// is one, and else, for a thread kept before projects were, its parent's, for a thread an
/// agent delegated a task to, or the project of its folder, as [`home_of`] says, which is made if none has it. The
/// error says why a project made for one could not be kept.
fn place_in_projects(projects: &Projects, stored: &mut [StoredThread], git: &Git) -> io::Result<()> {
    let mut placed = HashMap::new();
    for thread in stored {
        let recorded = Some(thread.thread.project).filter(|project| projects.get(*project).is_some());
        // A parent has a lower id than its child, so it is placed first.
        let parent = || thread.thread.delegated_from.as_ref().and_then(|from| placed.get(&from.thread)).copied();
        let project = match recorded.or_else(parent) {
            Some(project) => project,
            None => {
                let home = home_of(&thread.thread.folder, thread.origin.worktree.as_ref(), git);
                projects.of_folders([home.as_str()])?[0].id
            }
        };
        placed.insert(thread.thread.id, project);
        thread.origin.project = Some(project);
        thread.thread.project = project;
    }
    Ok(())
}

/// The folder at `typed`, as the user typed it for a new project, made, with those above it, if it is not there, as
/// T3 Code makes a project's, and named absolute, with every link resolved: `~` names the home directory. The error
/// says, for the user, why there is no such folder.
fn made_folder(typed: &str) -> Result<String, String> {
    let typed = typed.trim();
    let home = || std::env::var("HOME").ok().filter(|home| !home.is_empty());
    let path = match typed.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            let home = home().ok_or("the daemon does not know its home directory, which ~ names")?;
            format!("{home}{rest}")
        }
        _ => typed.to_owned(),
    };
    if !Path::new(&path).is_absolute() {
        return Err(format!("the folder \"{typed}\" is not an absolute path"));
    }
    if std::fs::symlink_metadata(&path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
        std::fs::create_dir_all(&path).map_err(|error| format!("cannot make the folder {path}: {error}"))?;
    }
    resolve_folder(&path)
}

/// A new folder in the scratch folder `scratch`, for the thread the start named `start` starts, whose first message
/// is `first`, as [`scratch::claim`] makes and names it. The error says, for the user, why there is none.
async fn own_folder(scratch: String, first: &str, start: SendId) -> Result<String, String> {
    let (first, now) = (first.to_owned(), i64::try_from(crate::projects::now() / 1000).unwrap_or(i64::MAX));
    let claimed = tokio::task::spawn_blocking(move || scratch::claim(Path::new(&scratch), now, &first, start)).await;
    let cannot = |error: io::Error| format!("the daemon cannot make the thread a folder of its own: {error}");
    let folder = claimed.map_err(io::Error::other).flatten().map_err(cannot)?;
    folder.into_os_string().into_string().map_err(|_| cannot(io::Error::other("its name is not UTF-8")))
}

/// The folder at the absolute path `folder`, with every link resolved, so that a thread names its folder the same
/// way however a client reached it.
fn resolve_folder(folder: &str) -> Result<String, String> {
    let path = Path::new(folder);
    if !path.is_absolute() {
        return Err(format!("the folder \"{folder}\" is not an absolute path"));
    }
    let resolved = std::fs::canonicalize(path).map_err(|error| format!("cannot open the folder {folder}: {error}"))?;
    if !resolved.is_dir() {
        return Err(format!("{folder} is not a folder"));
    }
    resolved.into_os_string().into_string().map_err(|_| format!("the folder {folder} has a name that is not UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::Setup;
    use crate::agent::{Start, Turn, TurnFailed, TurnFuture};
    use crate::git::tests::git;
    use crate::store::tests::TestDirectory;
    use crate::test_agent::TestAgent;
    use crate::thread::Sent;
    use lithium_protocol::AccountChange;
    use lithium_protocol::{Attachment, ItemId, ItemKind, ThreadEvent, ThreadState};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    /// The `git` a test runs, reading no one's settings.
    fn isolated() -> Git {
        Git::with_settings("/dev/null")
    }

    /// Terminals for a test that opens none.
    fn no_terminals() -> Terminals {
        Terminals::with_shell(["/bin/false"])
    }

    /// Returns once `holds` does, which it must within a few seconds, or else fails, saying `what` never came.
    fn until(what: &str, holds: &dyn Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !holds() {
            assert!(Instant::now() < deadline, "{what} never came");
            std::thread::yield_now();
        }
    }

    /// A client that takes the list as a thread starts is told of that thread, in the list or after it, so that a
    /// list followed from any moment holds every thread there is.
    #[test]
    fn a_list_taken_as_a_thread_starts_is_told_of_that_thread() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let agents = Agents::new().register("test", |_, _| -> Box<dyn Agent> { Box::new(TestAgent::default()) });
        let daemon = Daemon::open(Store::open(&directory.0).unwrap(), agents, isolated(), no_terminals()).unwrap();
        let folder = directory.0.to_str().unwrap();
        // A thread joins in a window of a few instructions, which a list taken over and over meets in enough rounds.
        for round in 0..100 {
            let taking = AtomicBool::new(true);
            let (started, taken) = std::thread::scope(|scope| {
                let lister = scope.spawn(|| {
                    let mut taken = Vec::new();
                    while taking.load(Ordering::Relaxed) {
                        // Each round starts one thread more, so a list holds this round's when it is one longer.
                        let (threads, changes, _) = daemon.list();
                        taken.push((threads.len() > round, changes));
                    }
                    taken
                });
                let started =
                    runtime.block_on(daemon.start(SendId::new().unwrap(), None, folder, None, None)).unwrap().id();
                taking.store(false, Ordering::Relaxed);
                (started, lister.join().unwrap())
            });

            for (holds_it, mut changes) in taken {
                let mut changes = std::iter::from_fn(|| changes.try_recv().ok());
                let told = holds_it
                    || changes.any(|change| matches!(change, ListChange::Listed(thread) if thread.id == started));
                assert!(told, "round {round}: a list taken as thread {} started was never told of it", started.0);
            }
        }
    }

    /// An agent whose every turn ends at once, having done nothing.
    struct Quiet;

    impl Agent for Quiet {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, _turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async { Ok(()) })
        }
    }

    /// A client that takes the list as a thread changes ends, once it has taken every change after the list, with
    /// the thread as it stands, never as it stood before a change it was not told of.
    #[test]
    fn a_list_taken_as_a_thread_changes_ends_with_the_thread_as_it_stands() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let agents = Agents::new().register("quiet", |_, _| -> Box<dyn Agent> { Box::new(Quiet) });
        let daemon = Daemon::open(Store::open(&directory.0).unwrap(), agents, isolated(), no_terminals()).unwrap();
        let thread = runtime
            .block_on(daemon.start(SendId::new().unwrap(), None, directory.0.to_str().unwrap(), None, None))
            .unwrap();
        // Each turn changes the thread to working and back to idle, in a window of a few instructions that lists
        // taken over and over, by several clients at once, meet in enough turns.
        const LISTERS: usize = 4;
        for turn in 0..2000 {
            let (taking, listing) = (AtomicBool::new(true), Barrier::new(LISTERS + 1));
            let taken: Vec<_> = std::thread::scope(|scope| {
                let listers: Vec<_> = (0..LISTERS)
                    .map(|_| {
                        scope.spawn(|| {
                            listing.wait();
                            let mut taken = Vec::new();
                            while taking.load(Ordering::Relaxed) {
                                taken.push(daemon.list());
                            }
                            taken
                        })
                    })
                    .collect();
                listing.wait();
                thread.send(Sent::typed(format!("message {turn}"))).unwrap();
                let ended = Instant::now() + Duration::from_secs(10);
                while thread.hold_summary().unwrap().summary().state != ThreadState::Idle {
                    assert!(Instant::now() < ended, "turn {turn} did not end within ten seconds");
                    std::thread::yield_now();
                }
                taking.store(false, Ordering::Relaxed);
                listers.into_iter().flat_map(|lister| lister.join().unwrap()).collect()
            });

            let now = thread.hold_summary().unwrap().summary().clone();
            for (threads, mut changes, _) in taken {
                let mut last = threads.into_iter().next_back();
                while let Ok(ListChange::Listed(change)) = changes.try_recv() {
                    last = Some(change);
                }
                assert_eq!(last.as_ref(), Some(&now), "turn {turn}: a list ended with the thread as it stood before");
            }
        }
    }

    /// A list taken as a thread changes is never told of a summary older than one it has: what it takes, the list
    /// and then each change, follows the thread forward.
    #[test]
    fn a_list_taken_as_a_thread_changes_is_never_told_of_it_as_it_stood_before() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let agents = Agents::new().register("quiet", |_, _| -> Box<dyn Agent> { Box::new(Quiet) });
        let daemon = Daemon::open(Store::open(&directory.0).unwrap(), agents, isolated(), no_terminals()).unwrap();
        const LISTERS: usize = 4;
        for round in 0..500 {
            // A new thread's summaries each differ from the last: untitled and idle, working on its first message,
            // and idle under that message's title.
            let thread = runtime
                .block_on(daemon.start(SendId::new().unwrap(), None, directory.0.to_str().unwrap(), None, None))
                .unwrap();
            let title = format!("message {round}");
            let (taking, listing) = (AtomicBool::new(true), Barrier::new(LISTERS + 1));
            let taken: Vec<_> = std::thread::scope(|scope| {
                let listers: Vec<_> = (0..LISTERS)
                    .map(|_| {
                        scope.spawn(|| {
                            listing.wait();
                            let mut taken = Vec::new();
                            while taking.load(Ordering::Relaxed) {
                                taken.push(daemon.list());
                            }
                            taken
                        })
                    })
                    .collect();
                listing.wait();
                thread.send(Sent::typed(title.clone())).unwrap();
                let ended = Instant::now() + Duration::from_secs(10);
                while thread.hold_summary().unwrap().summary().state != ThreadState::Idle {
                    assert!(Instant::now() < ended, "round {round}: the turn did not end within ten seconds");
                    std::thread::yield_now();
                }
                taking.store(false, Ordering::Relaxed);
                listers.into_iter().flat_map(|lister| lister.join().unwrap()).collect()
            });

            let stage = |summary: &ThreadSummary| match (summary.title.is_empty(), summary.state) {
                (true, _) => 0,
                (false, ThreadState::Working) => 1,
                (false, _) => 2,
            };
            for (threads, mut changes, _) in taken {
                let mut seen: Vec<_> = threads.iter().filter(|listed| listed.id == thread.id()).map(stage).collect();
                while let Ok(ListChange::Listed(change)) = changes.try_recv() {
                    if change.id == thread.id() {
                        seen.push(stage(&change));
                    }
                }
                assert!(seen.is_sorted(), "round {round}: a list was told of the thread going back: {seen:?}");
            }
        }
    }

    /// A thread file that holds a message handed to the agent as the daemon stopped, before the agent took it up, is
    /// read once at start as any other: the thread loads, its message's turn saying it was handed over, and the
    /// content the file refers to is kept.
    #[test]
    fn a_thread_file_holding_a_hand_over_loads_and_what_it_refers_to_is_kept() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let image = {
            let store = Store::open(&directory.0).unwrap();
            let thread = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
            let Attachment::Stored { sha256, .. } = store.keep(thread.thread.id, "image/png", vec![7; 1000]).unwrap()
            else {
                panic!("the image was not stored")
            };
            store.close();
            drop(thread);
            directory.state().join("content").join(sha256.to_string())
        };
        let waiting = ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: "First".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        };
        let lines = [
            String::from_utf8(lithium_protocol::encode(&waiting)).unwrap(),
            "{\"type\":\"handed_over\",\"message\":0}\n".to_owned(),
            format!("{{\"type\":\"agent_kept\",\"kept\":\"{}\"}}\n", image.file_name().unwrap().display()),
        ];
        let mut file = std::fs::OpenOptions::new().append(true).open(directory.thread_file(1)).unwrap();
        std::io::Write::write_all(&mut file, lines.concat().as_bytes()).unwrap();

        let agents = Agents::new().register("test", |_, _| -> Box<dyn Agent> { Box::new(TestAgent::default()) });
        let daemon = Daemon::open(Store::open(&directory.0).unwrap(), agents, isolated(), no_terminals()).unwrap();

        let thread = daemon.thread(ThreadId(1)).expect("the thread was not loaded").subscribe().unwrap().0;
        let kinds: Vec<_> = thread.items.iter().map(|item| item.kind).collect();
        assert_eq!(kinds, [ItemKind::UserMessage, ItemKind::Failure], "the handed message's turn: {thread:?}");
        assert!(image.exists(), "content the thread refers to was swept");
    }

    /// A daemon serving the test agent, as each agent `made` makes it, from a store of its own in `directory`, and
    /// that directory as a folder to start threads in.
    fn testing(
        directory: &TestDirectory,
        made: impl Fn() -> Box<dyn Agent> + Send + Sync + 'static,
    ) -> (Arc<Daemon>, Store, String) {
        let store = Store::open(&directory.0).unwrap();
        let agents = Agents::new().register("test", move |_, _| made());
        let daemon = Arc::new(Daemon::open(store.clone(), agents, isolated(), no_terminals()).unwrap());
        (daemon, store, directory.0.to_str().unwrap().to_owned())
    }

    /// A start sent again just after its thread was deleted, in the moment between the deletion's telling the list
    /// and the daemon's letting go of the thread, finds no thread, as one sent once the daemon has let go does: it
    /// starts another, which is not the one being deleted.
    #[test]
    fn a_start_sent_again_as_its_thread_is_being_deleted_starts_another() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let (daemon, store, folder) = testing(&directory, || Box::new(TestAgent::default()));
        let send_id = SendId::new().unwrap();
        let first = runtime.block_on(daemon.start(send_id, None, &folder, None, None)).unwrap();

        // All that [`Daemon::delete`] does before it takes the thread out of the table.
        runtime.block_on(first.delete(store)).unwrap();
        let again = runtime.block_on(daemon.start(send_id, None, &folder, None, None)).unwrap();

        assert_ne!(again.id(), first.id(), "the start sent again was given the thread being deleted");
        assert!(again.subscribe().is_some(), "the thread started again cannot be followed");
    }

    /// A daemon that starts on state kept before projects were loses no thread: each belongs to the project of its
    /// folder, one in a worktree the daemon made to the project of the folder it was made from, a submodule's as much
    /// as any, and one an agent delegated a task to, working in its parent's worktree, to its parent's; the projects
    /// made for them are kept, so that the daemon started again finds each thread in the same one.
    #[test]
    fn threads_kept_before_projects_each_belong_to_the_project_of_their_folder_or_their_parents() {
        let directory = TestDirectory::new();
        let folder = |name: &str| {
            let folder = directory.beside(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::canonicalize(folder).unwrap().into_os_string().into_string().unwrap()
        };
        let (plain, repository, worktree) =
            (folder("plain"), folder("repository/sub"), folder("worktrees/repository/b"));
        let (library, outer, library_worktree) = (folder("library"), folder("outer"), folder("worktrees/library/c"));
        git(Path::new(&library), &["init", "--quiet"]);
        let identity = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
        git(Path::new(&library), &[&identity[..], &["commit", "--quiet", "--allow-empty", "-m", "First"]].concat());
        git(Path::new(&outer), &["init", "--quiet"]);
        let adding = ["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", &library, "libs/library"];
        git(Path::new(&outer), &adding);
        let repository = repository.strip_suffix("/sub").unwrap().to_owned();
        let made =
            Worktree { path: worktree.clone(), branch: "b".to_owned(), repository: format!("{repository}/.git") };
        let in_worktree = Origin { worktree: Some(made), ..Origin::default() };
        let store = Store::open(&directory.0).unwrap();
        let send_id = || SendId::new().unwrap();
        store.create("test", &plain, &Origin::default(), send_id()).unwrap();
        let parent = store.create("test", &format!("{worktree}/sub"), &in_worktree, send_id()).unwrap().thread.id;
        let child = store.reserve().unwrap();
        let from = DelegatedFrom { thread: parent, task: 0, title: "Check it".to_owned(), native: false };
        let first = ThreadEvent::MessageWaiting {
            attachments: Vec::new(),
            item: ItemId(0),
            text: "Check".to_owned(),
            send_id: None,
            selection: None,
            held: false,
            unattended: false,
        };
        store
            .create_child(child, "test", &format!("{worktree}/sub"), &Origin::default(), send_id(), from, &first)
            .unwrap();
        let made = Worktree {
            path: library_worktree.clone(),
            branch: "c".to_owned(),
            repository: format!("{outer}/.git/modules/libs/library"),
        };
        let in_submodule = Origin { worktree: Some(made), ..Origin::default() };
        store.create("test", &library_worktree, &in_submodule, send_id()).unwrap();
        store.close();
        drop(store);

        // Each daemon on a runtime of its own, whose end lets go of the state for the next.
        let placed = || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let _entered = runtime.enter();
            let (daemon, _store, _) = testing(&directory, || Box::new(TestAgent::default()));
            let (threads, _, projects) = daemon.list();
            let folder_of = |thread: &ThreadSummary| {
                projects.iter().find(|project| project.id == thread.project).map(|project| project.folder.clone())
            };
            threads.iter().map(|thread| (thread.id.0, folder_of(thread))).collect::<Vec<_>>()
        };
        let first = placed();
        let again = placed();

        let home = Some(format!("{repository}/sub"));
        let submodule = Some(format!("{outer}/libs/library"));
        assert_eq!(first, [(1, Some(plain)), (2, home.clone()), (3, home), (4, submodule)]);
        assert_eq!(again, first, "the daemon started again placed the threads otherwise");
    }

    /// A thread without a project turned into a project belongs, with the thread its agent delegated a task to, which
    /// works in its folder, to the project of that folder, titled as it is, and so both do once the daemon has started
    /// again; a thread without a project that works in another folder stays where it was.
    #[test]
    fn a_thread_turned_into_a_project_takes_those_in_its_folder_and_no_other_and_keeps_them_over_a_restart() {
        let directory = TestDirectory::new();
        // Each thread's title and its project's title and folder, by the thread's id.
        let placed = |daemon: &Daemon| {
            let (threads, _, projects) = daemon.list();
            let of = |thread: &ThreadSummary| {
                let project = projects.iter().find(|project| project.id == thread.project).unwrap();
                (thread.id, (project.title.clone(), project.folder.clone()))
            };
            threads.iter().map(of).collect::<HashMap<_, _>>()
        };
        let (turned, child, other, folder, scratch, first) = {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let _entered = runtime.enter();
            let (daemon, _store, _) = testing(&directory, || Box::new(TestAgent::new(Duration::ZERO)));
            let scratch = runtime.block_on(daemon.no_project()).unwrap().folder;
            let alone = |text: &str| {
                let start = SendId::new().unwrap();
                let thread = runtime.block_on(daemon.start(start, None, &scratch, None, Some(text))).unwrap();
                thread.send(Sent::typed(text.to_owned())).unwrap();
                thread
            };
            let (turned, other) = (alone("Sort the photos"), alone("Count the words"));
            let asked = crate::delegation::Asked {
                task: "Check the dates".to_owned(),
                title: None,
                worktree: false,
                role: None,
                agent: None,
                model: None,
                mode: None,
                plan: None,
                request: None,
            };
            let Ok(task) = runtime.block_on(crate::delegation::delegate(&daemon, turned.id(), asked)) else {
                panic!("the task was not delegated")
            };
            let child = daemon.thread(task.child).unwrap();
            let told = || turned.task(task.id).is_some_and(|task| task.delivered.is_some());
            until("the end of every turn", &|| {
                told() && ![&turned, &child, &other].iter().any(|thread| thread.working())
            });

            let project = runtime.block_on(daemon.project_from_thread(turned.id())).unwrap();

            assert_eq!((project.title.as_str(), &project.folder), ("Sort the photos", &turned.folder()));
            (turned.id(), child.id(), other.id(), turned.folder(), scratch, placed(&daemon))
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let (daemon, _store, _) = testing(&directory, || Box::new(TestAgent::new(Duration::ZERO)));
        let again = placed(&daemon);

        let project = ("Sort the photos".to_owned(), folder);
        assert_eq!(first[&turned], project);
        assert_eq!(first[&child], project, "the thread working in the folder was left behind");
        assert_eq!(first[&other].1, scratch, "a thread working in another folder was moved");
        assert_eq!(again, first, "the daemon started again placed the threads otherwise");
    }

    /// An account added with a variable of its own is kept for the daemon started again, which loads the thread
    /// started on it, and that thread's agent is started under the variable; a client is told the variable's name
    /// alone, never its value, and the first account, which every thread kept before there were accounts runs on, is
    /// there without having been added.
    #[test]
    fn an_account_added_runs_its_threads_under_its_own_variables_and_no_client_is_told_their_values() {
        let directory = TestDirectory::new();
        let folder = directory.0.to_str().unwrap().to_owned();
        // The variables each agent made was started under.
        let started: Arc<Mutex<Vec<Vec<_>>>> = Arc::default();
        // Each daemon on a runtime of its own, whose end lets go of the state for the next.
        let serving = |act: &dyn Fn(&tokio::runtime::Runtime, &Daemon)| {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let _entered = runtime.enter();
            let started = started.clone();
            let agent = Arc::new(move |launching: Launching| {
                let started = started.clone();
                let constructor: Constructor = Arc::new(move |_: &Path, _| {
                    started.lock().unwrap().push(launching.now().variables);
                    Box::new(TestAgent::default()) as Box<dyn Agent>
                });
                let commander: Commander = Arc::new(|_: &Path| {
                    Box::pin(std::future::ready(CommandList::Listed { commands: Vec::new(), skills: Vec::new() }))
                        as crate::agent::CommandsFuture
                });
                Provided {
                    constructor,
                    lister: TestAgent::lister(),
                    commander,
                    asker: None,
                    changed: None,
                    live: false,
                    writer: None,
                }
            });
            let provider = Provider {
                name: "Claude".to_owned(),
                hears_limits: true,
                takes_arguments: true,
                takes_key: false,
                agent,
            };
            let agents = Agents::new().provide("claude", provider);
            let daemon = Daemon::open(Store::open(&directory.0).unwrap(), agents, isolated(), no_terminals()).unwrap();
            act(&runtime, &daemon);
        };
        let secret = "a value no client is told";

        serving(&|runtime, daemon| {
            let add = AccountChange::Add { provider: "claude".to_owned(), name: "Work".to_owned() };
            let id = daemon.change_account(add).unwrap();
            let (account, name, value) = (id.clone(), "ANTHROPIC_API_KEY".to_owned(), secret.to_owned());
            daemon.change_account(AccountChange::SetVariable { account, name, value }).unwrap();
            runtime.block_on(daemon.start(SendId::new().unwrap(), Some(&id), &folder, None, None)).unwrap();
        });
        serving(&|_, daemon| {
            let told = serde_json::to_string(&daemon.accounts()).unwrap();
            let named: Vec<(String, String, Vec<String>)> =
                daemon.accounts().into_iter().map(|account| (account.id, account.name, account.variables)).collect();
            assert_eq!(
                named,
                [
                    ("claude".to_owned(), "Claude".to_owned(), Vec::new()),
                    ("claude_work".to_owned(), "Work".to_owned(), vec!["ANTHROPIC_API_KEY".to_owned()])
                ]
            );
            assert!(!told.contains(secret), "a client is told {told}");
            assert_eq!(daemon.thread(ThreadId(1)).map(|thread| thread.runs_on().0).as_deref(), Some("claude_work"));
        });
        let variables = vec![("ANTHROPIC_API_KEY".to_owned(), secret.to_owned())];
        assert_eq!(*started.lock().unwrap(), [variables.clone(), variables]);
        let mode = std::fs::metadata(directory.state().join("accounts.json")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// An agent whose program, as it fails, says every value and key its account started it with.
    struct Echoing(Launching);

    impl Agent for Echoing {
        fn run_turn<'a>(&'a mut self, _: Start<'a>, _: &'a mut Turn) -> TurnFuture<'a> {
            let Setup { variables, key, .. } = self.0.now();
            let said: Vec<String> =
                variables.iter().map(|(name, value)| format!("{name}={value}")).chain(key).collect();
            Box::pin(std::future::ready(Err(TurnFailed(format!("Could not sign in: {}", said.join(", "))))))
        }
    }

    /// What an account's program says as its turn fails is kept in the thread, and so told to its clients and to a
    /// parent's agent, with each of the account's values and its key hidden, but for a value too short to be told
    /// from words, and the rest of what it said kept.
    #[test]
    fn a_turns_failure_is_kept_without_the_values_and_key_of_its_account() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let folder = directory.0.to_str().unwrap().to_owned();
        let agent = Arc::new(|launching: Launching| {
            let constructor: Constructor =
                Arc::new(move |_: &Path, _| Box::new(Echoing(launching.clone())) as Box<dyn Agent>);
            let commander: Commander = Arc::new(|_: &Path| {
                Box::pin(std::future::ready(CommandList::Listed { commands: Vec::new(), skills: Vec::new() }))
                    as crate::agent::CommandsFuture
            });
            Provided {
                constructor,
                lister: TestAgent::lister(),
                commander,
                asker: None,
                changed: None,
                live: false,
                writer: None,
            }
        });
        let provider = Provider {
            name: "Antigravity".to_owned(),
            hears_limits: false,
            takes_arguments: false,
            takes_key: true,
            agent,
        };
        let agents = Agents::new().provide("antigravity", provider);
        let daemon = Daemon::open(Store::open(&directory.0).unwrap(), agents, isolated(), no_terminals()).unwrap();
        let add = AccountChange::Add { provider: "antigravity".to_owned(), name: "Work".to_owned() };
        let account = daemon.change_account(add).unwrap();
        for (name, value) in [("HTTPS_PROXY", "http://user:a-long-password@127.0.0.1:8"), ("SHORT", "seven77")] {
            let (account, name, value) = (account.clone(), name.to_owned(), value.to_owned());
            daemon.change_account(AccountChange::SetVariable { account, name, value }).unwrap();
        }
        let key = "AIza-a-key-no-one-is-told".to_owned();
        daemon.change_account(AccountChange::SignInWithApiKey { account: account.clone(), key }).unwrap();
        let thread =
            runtime.block_on(daemon.start(SendId::new().unwrap(), Some(&account), &folder, None, None)).unwrap();

        thread.send(Sent::typed("Hello")).unwrap();
        until("the turn's failure", &|| thread.hold_summary().unwrap().summary().state == ThreadState::Failed);

        let items = thread.subscribe().unwrap().0.items;
        let failure = items.iter().find(|item| item.kind == ItemKind::Failure).map(|item| item.text.as_str());
        assert_eq!(failure, Some("Could not sign in: HTTPS_PROXY=[hidden], SHORT=seven77, [hidden]"));
    }

    /// Removing a project deletes every thread of it, and no other's, and leaves its folder as it was.
    #[test]
    fn removing_a_project_deletes_its_threads_and_no_others_and_leaves_its_folder() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let (daemon, _store, here) = testing(&directory, || Box::new(TestAgent::default()));
        let elsewhere = directory.beside("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let start =
            |folder: &str| runtime.block_on(daemon.start(SendId::new().unwrap(), None, folder, None, None)).unwrap();
        let (removed, also) = (start(&here), start(&here));
        let kept = start(elsewhere.to_str().unwrap());

        runtime.block_on(daemon.remove_project(removed.project())).unwrap();

        let (threads, _, projects) = daemon.list();
        let threads: Vec<ThreadId> = threads.iter().map(|thread| thread.id).collect();
        assert_eq!(threads, [kept.id()], "{} and {} were to go", removed.id().0, also.id().0);
        assert_eq!(projects.iter().map(|project| project.id).collect::<Vec<_>>(), [kept.project()]);
        assert!(Path::new(&here).is_dir(), "the project's folder went with it");
    }

    /// Thread files carrying one start's identifier, as a power cut may leave by bringing back a thread whose deletion
    /// the disk had yet to keep after the start, sent again, was carried out afresh, are each loaded as the thread it
    /// is, and the start sent again is answered with the first of them, the lowest id, every time.
    #[test]
    fn a_start_that_several_threads_carry_is_answered_with_the_first() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let send_id = SendId::new().unwrap();
        let store = Store::open(&directory.0).unwrap();
        for _ in 0..6 {
            store.create("test", "/", &Origin::default(), send_id).unwrap();
        }
        store.close();
        drop(store);
        let (daemon, _store, folder) = testing(&directory, || Box::new(TestAgent::default()));

        let listed = daemon.list().0.len();
        let again = runtime.block_on(daemon.start(send_id, None, &folder, None, None)).unwrap();

        assert_eq!(listed, 6, "a thread file carrying a start another carries was not loaded");
        assert_eq!(again.id(), ThreadId(1), "the start sent again was answered with a later thread");
    }

    /// Two starts of one identifier, the second sent while the first is still being made, are answered with the one
    /// thread the first makes.
    #[test]
    fn a_start_sent_again_while_the_first_is_being_made_is_answered_with_the_thread_the_first_makes() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Mutex::new(held);
        let (daemon, _store, folder) = testing(&directory, move || {
            held.lock().unwrap().recv().unwrap();
            Box::new(TestAgent::default())
        });
        let send_id = SendId::new().unwrap();
        let start = || {
            let (daemon, folder) = (daemon.clone(), folder.clone());
            runtime
                .spawn(async move { daemon.start(send_id, None, &folder, None, None).await.map(|thread| thread.id()) })
        };

        let first = start();
        let under_way = || daemon.starting().get(&send_id).map(Arc::strong_count);
        // The start's own hold, and the table's.
        until("the first making", &|| under_way() == Some(2));
        let second = start();
        until("the second waiting", &|| under_way() == Some(3));
        release.send(()).unwrap();
        let (first, second) = (runtime.block_on(first).unwrap(), runtime.block_on(second).unwrap());

        assert_eq!(first, second, "two starts of one identifier were answered with two threads");
        assert!(first.is_ok(), "{first:?}");
        assert!(daemon.starting().is_empty(), "a start that ended is still under way");
    }

    /// A start that fails in the middle of its making, as one whose agent panics as it is made does, is no longer
    /// under way however it ended: the daemon holds nothing of it, and the same start sent again is carried out.
    #[test]
    fn a_start_that_panicked_is_no_longer_under_way_and_is_carried_out_when_sent_again() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let first = AtomicBool::new(true);
        let (daemon, _store, folder) = testing(&directory, move || {
            assert!(!first.swap(false, Ordering::SeqCst), "the agent would not start");
            Box::new(TestAgent::default())
        });
        let send_id = SendId::new().unwrap();

        let panicked = runtime.block_on(runtime.spawn({
            let (daemon, folder) = (daemon.clone(), folder.clone());
            async move { daemon.start(send_id, None, &folder, None, None).await.map(|thread| thread.id()) }
        }));
        let left = daemon.starting().len();
        let again = runtime.block_on(daemon.start(send_id, None, &folder, None, None));

        // What a daemon that comes back loads, each file a thread of its own.
        let files = std::fs::read_dir(directory.state().join("threads")).unwrap().count();

        assert!(panicked.is_err_and(|error| error.is_panic()), "the start did not panic");
        assert_eq!(left, 0, "the start that panicked is still under way");
        assert!(again.is_ok(), "the start sent again was not carried out");
        assert_eq!(files, 1, "the start left a thread's file beside the one it was answered with");
    }

    /// Three starts of one identifier, the second waiting on the first's making, which panics, and the third coming
    /// once it has: one making runs at a time, however its waiters and the start that comes after meet, so the two
    /// left are answered with one thread, and the start made one file.
    #[test]
    fn a_start_whose_making_panics_while_others_wait_on_it_is_made_once_by_one_of_them() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(3).enable_all().build().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (held, made) = (Mutex::new(held), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
        let (daemon, _store, folder) = testing(&directory, {
            let made = made.clone();
            move || {
                let call = made.fetch_add(1, Ordering::SeqCst);
                held.lock().unwrap().recv().unwrap();
                assert!(call > 0, "the agent would not start");
                Box::new(TestAgent::default())
            }
        });
        let send_id = SendId::new().unwrap();
        let start = || {
            let (daemon, folder) = (daemon.clone(), folder.clone());
            runtime
                .spawn(async move { daemon.start(send_id, None, &folder, None, None).await.map(|thread| thread.id()) })
        };
        let under_way = || daemon.starting().get(&send_id).map(Arc::strong_count);

        let first = start();
        until("the first making", &|| made.load(Ordering::SeqCst) == 1);
        let second = start();
        // The table's hold, the first's, and the second's.
        until("the second waiting", &|| under_way() == Some(3));
        release.send(()).unwrap();
        until("the first's end", &|| first.is_finished());
        until("a making after it", &|| made.load(Ordering::SeqCst) == 2);
        let third = start();
        until("the third making or waiting", &|| made.load(Ordering::SeqCst) == 3 || under_way() == Some(3));
        let makings = made.load(Ordering::SeqCst);
        for _ in 0..2 {
            let _ = release.send(());
        }
        let (second, third) = (runtime.block_on(second).unwrap(), runtime.block_on(third).unwrap());

        assert_eq!(makings, 2, "a making ran beside another of the same start");
        assert_eq!(second, third, "the starts left were answered with two threads");
        assert_eq!(
            std::fs::read_dir(directory.state().join("threads")).unwrap().count(),
            1,
            "one start made more files"
        );
    }
}
