use crate::account::Account;
use crate::agent::{Agent, Constructor};
use crate::git::Git;
use crate::head::Heads;
use crate::machines::Machines;
use crate::store::{Origin, Store, StoredThread, Worktree};
use crate::terminal::{Feed, Following, Terminal, Terminals};
use crate::thread::{HeldSummary, ListChange, Listing, Thread};
use crate::tools::Tools;
use nullcode_protocol::{
    Diff, Model, ModelList, NewWorktree, Removable, SendId, TerminalId, TerminalSession, TerminalSize, ThreadId,
    ThreadSummary,
};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{broadcast, watch};

/// The most changes to the list a client may fall behind by before it is sent the whole list again instead.
const LIST_BACKLOG: usize = 1024;

/// The agents a daemon can start threads on, each under the name a client asks for it by, and the tools the daemon
/// serves their programs.
#[derive(Default)]
pub struct Agents {
    constructors: BTreeMap<String, Constructor>,
    /// The first registered, which starts a thread whose start names no agent.
    first: Option<String>,
    tools: Tools,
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
        self.first.get_or_insert_with(|| name.clone());
        self.constructors.insert(name, Box::new(constructor));
        self
    }

    /// The agents' names: the first registered, then the others by name.
    fn names(&self) -> Vec<String> {
        let others = self.constructors.keys().filter(|name| self.first.as_ref() != Some(*name));
        self.first.iter().chain(others).cloned().collect()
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
    /// The account each agent's threads run under, by the agent's name, once a thread of it has started.
    accounts: Accounts,
    /// The models each agent offers, by the agent's name, once its provider has listed them: one list for the agent,
    /// held while the daemon runs.
    models: Arc<Mutex<HashMap<String, Vec<Model>>>>,
}

/// Why no models are listed for a thread whose agent takes no choice of what it runs on.
const NOT_CHOSEN: &str = "Null Code cannot change the model or the permission mode of this agent yet.";

/// The account each agent's threads run under, by the agent's name.
#[derive(Default)]
struct Accounts(Mutex<HashMap<String, Account>>);

impl Accounts {
    /// The account of the agent registered as `name`, of which `agent` is one, made as `agent` says its provider
    /// tells of limits if no thread of it has started before.
    fn of(&self, name: &str, agent: &dyn Agent) -> Account {
        let mut accounts = self.0.lock().expect("the accounts are consistent");
        accounts.entry(name.to_owned()).or_insert_with(|| Account::new(agent.hears_limits())).clone()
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
    /// The terminal asked for no longer runs, with what the daemon knows of what ran in it.
    Ended(TerminalSession),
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

/// A thread the daemon serves, what reads where its folder stands in Git, how it began, as its file records it: the
/// worktree the daemon made for it, if it made one, and the commit the folder was at, if Git could say, which what has
/// changed in it is told from; and its terminal, if it has had one, which ends as it is dropped.
struct Served {
    thread: Arc<Thread>,
    head: Heads,
    origin: Origin,
    terminal: Option<Terminal>,
}

impl Served {
    /// The thread `stored` in `store`, answered by `agent`, as the daemon serves it, whether it has just made it or
    /// found it on starting, telling `list` of its changes, run under the account of its agent's among `accounts`.
    fn taken_up(
        mut stored: StoredThread,
        agent: Box<dyn Agent>,
        store: &Store,
        list: &Listing,
        accounts: &Accounts,
        git: &Git,
    ) -> Self {
        let (account, origin) = (accounts.of(&stored.thread.agent, agent.as_ref()), std::mem::take(&mut stored.origin));
        let thread = Arc::new(Thread::start(stored, store.clone(), agent, list.clone(), account));
        Self { head: Heads::follow(&thread, git.clone()), thread, origin, terminal: None }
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
        let accounts = Accounts::default();
        let unknown = store.load_threads(|loaded| {
            let loaded = match loaded {
                Ok(loaded) => loaded,
                Err(error) => {
                    eprintln!("nullcoded: {error}");
                    return;
                }
            };
            let id = loaded.thread.id;
            let Some(constructor) = agents.constructors.get(&loaded.thread.agent) else {
                eprintln!(
                    "nullcoded: not loading thread {}, which is left as it is: this daemon has no agent named \"{}\"",
                    id.0, loaded.thread.agent
                );
                return;
            };
            let mut stored = store.resume(loaded);
            let agent = constructor(Path::new(&stored.thread.folder), stored.kept.take());
            threads.insert(id, Served::taken_up(stored, agent, &store, &list, &accounts, &git));
        })?;
        if let Some(why) = unknown {
            eprintln!(
                "nullcoded: cannot read every thread file to see what stored content it refers to, so no stored \
                 content is removed until the daemon starts again: {why}"
            );
        }
        Ok(Self {
            agents,
            machines: Arc::new(Machines::new(store.machines().to_owned())),
            store,
            git,
            terminals,
            threads: Mutex::new(threads),
            starting: Mutex::default(),
            list,
            accounts,
            models: Arc::default(),
        })
    }

    /// Starts a thread on the agent registered as `agent`, or on the first registered if `agent` is `None`, working
    /// in `folder`, or with `worktree` in a new worktree of the repository `folder` is in, and keeps the commit the
    /// folder is at as it starts, if Git can say, unless the start its client named `send_id` started one the daemon
    /// still has, the one of lowest id should several carry its name, or is under way, when it is a start sent again,
    /// answered as the first is. The error says, for the user, why there is none, and then there is no new worktree or
    /// branch either, and the start, sent again, is carried out afresh. Must be called inside a Tokio runtime.
    pub(crate) async fn start(
        &self,
        send_id: SendId,
        agent: Option<&str>,
        folder: &str,
        worktree: Option<&NewWorktree>,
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
                let outcome = self.make(send_id, &under_way, agent, folder, worktree).await;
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
    ) -> Result<Arc<Thread>, String> {
        let Some(agent) = agent.or(self.agents.first.as_deref()) else {
            return Err("this daemon has no agents".to_owned());
        };
        let Some(constructor) = self.agents.constructors.get(agent) else {
            let known: Vec<&str> = self.agents.constructors.keys().map(String::as_str).collect();
            return Err(format!("this daemon has no agent named \"{agent}\"; it has {}", known.join(", ")));
        };
        let folder = resolve_folder(folder)?;
        let made = match worktree {
            Some(NewWorktree { branch }) => {
                Some(self.git.make_worktree(Path::new(&folder), branch.as_deref(), self.store.worktrees()).await?)
            }
            None => None,
        };
        let (store, name) = (self.store.clone(), agent.to_owned());
        let (path, origin) = match &made {
            Some(made) => {
                let started_at = Some(made.commit().to_owned());
                (made.folder.clone(), Origin { worktree: Some(made.worktree.clone()), started_at })
            }
            None => (folder.clone(), Origin { worktree: None, started_at: self.git.commit(Path::new(&folder)).await }),
        };
        // Made before the thread's file is, so that a making that fails in the agent's own code leaves no thread.
        let agent = constructor(Path::new(&path), None);
        let kept = path.clone();
        let created = tokio::task::spawn_blocking(move || store.create(&name, &kept, &origin, send_id)).await;
        let stored = match created.map_err(io::Error::other).flatten() {
            Ok(stored) => stored,
            Err(error) => {
                let why = format!("the daemon cannot keep a new thread: {error}");
                return Err(match &made {
                    Some(made) => self.git.undone(made, why).await,
                    None => why,
                });
            }
        };
        let id = stored.thread.id;
        let mut starting = self.starting();
        let mut threads = self.lock();
        let served = Served::taken_up(stored, agent, &self.store, &self.list, &self.accounts, &self.git);
        served.head.read();
        let thread = served.thread.clone();
        threads.insert(id, served);
        forget(&mut starting, send_id, under_way);
        Ok(thread)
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
    /// at when the thread started, or else since the commit it is at now. The error says, for the user, why that
    /// cannot be told.
    pub(crate) fn diff(&self, id: ThreadId) -> Option<impl Future<Output = Result<Diff, String>> + Send + 'static> {
        let threads = self.lock();
        let served = threads.get(&id)?;
        let (git, folder, started_at) = (self.git.clone(), served.thread.folder(), served.origin.started_at.clone());
        Some(async move { git.diff(Path::new(&folder), started_at.as_deref()).await })
    }

    /// The models the agent of the thread `id` offers, if there is such a thread: those its provider listed before, or
    /// else those it lists now, which are held from then on.
    pub(crate) fn models(&self, id: ThreadId) -> Option<impl Future<Output = ModelList> + Send + 'static> {
        let (agent, lister) = self.lock().get(&id)?.thread.lister();
        let held = self.models.lock().expect("the models are consistent").get(&agent).cloned();
        let models = Arc::clone(&self.models);
        Some(async move {
            let Some(lister) = lister else { return ModelList::Unavailable { reason: NOT_CHOSEN.to_owned() } };
            if let Some(models) = held {
                return ModelList::Listed { models };
            }
            let listed = lister(id).await;
            if let ModelList::Listed { models: listed } = &listed {
                models.lock().expect("the models are consistent").insert(agent, listed.clone());
            }
            listed
        })
    }

    /// Opens the terminal of the thread `id` for a client whose room for it is `size`: the one that runs, or else one
    /// started in the thread's folder; or `None` if the daemon has no such thread.
    pub(crate) fn open_terminal(&self, id: ThreadId, size: TerminalSize) -> Option<Opened> {
        let mut threads = self.lock();
        let served = threads.get_mut(&id)?;
        served.terminal.take_if(|terminal| terminal.ended().is_some());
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

    /// Whether the terminal the thread `id` has kept has ended, and how many things hold it but the daemon, as
    /// [`Terminal::holders`] says; if it has one.
    #[cfg(test)]
    pub(crate) fn terminal_held(&self, id: ThreadId) -> Option<(bool, usize)> {
        let threads = self.lock();
        let terminal = threads.get(&id)?.terminal.as_ref()?;
        Some((terminal.ended().is_some(), terminal.holders()))
    }

    /// Follows the terminal `terminal` of the thread `id`, if it runs, for a client whose room for it is `size`,
    /// starting none, or else says what the daemon still knows of it; or `None` if the daemon has no such thread. The
    /// daemon keeps only a thread's last terminal, until another is opened.
    pub(crate) fn follow_terminal(&self, id: ThreadId, terminal: TerminalId, size: TerminalSize) -> Option<Opened> {
        let threads = self.lock();
        let kept = threads.get(&id)?.terminal.as_ref().filter(|kept| kept.id() == terminal);
        Some(match kept.map(|kept| (kept, kept.ended())) {
            Some((kept, None)) => {
                let (following, feed) = kept.follow(size);
                Opened::Terminal(following, feed)
            }
            Some((_, Some(session))) => Opened::Ended(session),
            // Ended long enough ago that another has been opened since, or under a daemon run before this one, of
            // which the daemon keeps nothing.
            None => Opened::Ended(TerminalSession::Unknown),
        })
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

    /// Deletes the thread `id`, as [`Thread::delete`] says, takes it out of the table once it is gone from disk, and
    /// ends its agent and its terminal, as [`Thread::stop`] and [`Terminals::end_all_of`] say. It returns once the
    /// thread is gone from disk; or, if `remove_worktree`, once the worktree the daemon made for it is removed, if it
    /// made one, which Git does only once nothing of the thread runs, with why not if it was not. The error says, for
    /// the user, why the thread was not deleted.
    pub(crate) async fn delete(&self, id: ThreadId, remove_worktree: bool) -> Result<Option<String>, String> {
        let thread = self.thread(id).ok_or_else(|| no_such_thread(id))?;
        thread.delete(self.store.clone()).await.map_err(|error| error.to_string())?;
        let served = self.lock().remove(&id);
        let worktree = served.as_ref().and_then(|served| served.origin.worktree.clone()).filter(|_| remove_worktree);
        // Its terminal, if one runs, begins to end as it is dropped, as every follower of it is told.
        drop(served);
        let terminals = self.terminals.clone();
        let ending = async move {
            tokio::join!(thread.stop(), terminals.end_all_of(id));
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

    /// The tools the daemon serves its agents' programs.
    pub(crate) fn tools(&self) -> &Tools {
        &self.agents.tools
    }

    /// Every thread's summary, in increasing order of id, and every change to the list from then on: the summary of
    /// each thread that starts, and of each whose summary changes, and each thread deleted, after its last summary.
    /// A summary may come again unchanged, but never after a later one of its thread's, so a list that takes each as
    /// it comes ends as every thread stands.
    pub(crate) fn list(&self) -> (Vec<ThreadSummary>, broadcast::Receiver<ListChange>) {
        let threads = self.lock();
        // Each summary is held as the list is followed, so that each change is either in the summary read or among
        // those that follow it, never both. A thread deleted stays in the table a moment after the list is told it
        // left, and is left out.
        let held: Vec<HeldSummary> = threads.values().filter_map(|served| served.thread.hold_summary()).collect();
        let changes = self.list.subscribe();
        let mut summaries: Vec<ThreadSummary> = held.iter().map(|held| held.summary().clone()).collect();
        drop(held);
        summaries.sort_unstable_by_key(|summary| summary.id.0);
        (summaries, changes)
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
    use crate::agent::{Start, Turn, TurnFuture};
    use crate::store::tests::TestDirectory;
    use crate::test_agent::TestAgent;
    use nullcode_protocol::{Attachment, ItemId, ItemKind, ThreadEvent, ThreadState};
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
                        let (threads, changes) = daemon.list();
                        taken.push((threads.len() > round, changes));
                    }
                    taken
                });
                let started = runtime.block_on(daemon.start(SendId::new().unwrap(), None, folder, None)).unwrap().id();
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

    /// A daemon started without one of its agents, as one upgraded without a provider is, serves the threads of the
    /// agents it has. It holds no file open for the others, which nothing can write to, so that however many there are
    /// they cannot use up the files the daemon may open.
    #[test]
    fn a_thread_on_an_agent_the_daemon_lacks_is_not_served_and_its_file_is_not_held_open() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        {
            let store = Store::open(&directory.0).unwrap();
            for agent in ["gone", "test", "gone"] {
                store.create(agent, "/", &Origin::default(), SendId::new().unwrap()).unwrap();
            }
            store.close();
        }
        let store = Store::open(&directory.0).unwrap();
        let agents = Agents::new().register("test", |_, _| -> Box<dyn Agent> { Box::new(TestAgent::default()) });

        let daemon = Daemon::open(store.clone(), agents, isolated(), no_terminals()).unwrap();

        let served: Vec<u64> = (1..=3).filter(|id| daemon.thread(ThreadId(*id)).is_some()).collect();
        assert_eq!(served, [2]);
        assert_eq!(store.recording(), [directory.thread_file(2)], "a file is held open for a thread not served");
        // Linux names the file of each descriptor the process holds; macOS lists none without a call for each.
        if cfg!(target_os = "linux") {
            let descriptors = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
            let held: Vec<_> =
                descriptors.filter_map(|descriptor| std::fs::read_link(descriptor.path()).ok()).collect();
            let held_for = |id| held.contains(&directory.thread_file(id));
            assert_eq!([1, 2, 3].map(held_for), [false, true, false], "the threads whose files are open are wrong");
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
        let thread =
            runtime.block_on(daemon.start(SendId::new().unwrap(), None, directory.0.to_str().unwrap(), None)).unwrap();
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
                thread.send(format!("message {turn}"), SendId::new().unwrap()).unwrap();
                let ended = Instant::now() + Duration::from_secs(10);
                while thread.hold_summary().unwrap().summary().state != ThreadState::Idle {
                    assert!(Instant::now() < ended, "turn {turn} did not end within ten seconds");
                    std::thread::yield_now();
                }
                taking.store(false, Ordering::Relaxed);
                listers.into_iter().flat_map(|lister| lister.join().unwrap()).collect()
            });

            let now = thread.hold_summary().unwrap().summary().clone();
            for (threads, mut changes) in taken {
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
                .block_on(daemon.start(SendId::new().unwrap(), None, directory.0.to_str().unwrap(), None))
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
                thread.send(title.clone(), SendId::new().unwrap()).unwrap();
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
            for (threads, mut changes) in taken {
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

    /// What a thread's file refers to is taken from the very bytes the thread is loaded from, so that content the
    /// thread it loads refers to is never swept, whatever was put at the file's name after the store opened.
    #[test]
    fn content_a_thread_file_put_in_place_after_the_store_opened_refers_to_is_kept_as_the_thread_loads() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let (header, image) = {
            let store = Store::open(&directory.0).unwrap();
            let first = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
            let second = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
            let Attachment::Stored { sha256, .. } = store.keep(second.thread.id, "image/png", vec![7; 1000]).unwrap()
            else {
                panic!("the image was not stored")
            };
            store.close();
            drop((first, second));
            let header = std::fs::read_to_string(directory.thread_file(1)).unwrap();
            std::fs::remove_file(directory.thread_file(2)).unwrap();
            (header, directory.0.join("content").join(sha256.to_string()))
        };
        let store = Store::open(&directory.0).unwrap();
        let replacement = directory.0.join("replacement");
        let referring = format!("{{\"type\":\"agent_kept\",\"kept\":\"{}\"}}\n", image.file_name().unwrap().display());
        std::fs::write(&replacement, header + &referring).unwrap();
        std::fs::rename(&replacement, directory.thread_file(1)).unwrap();

        let agents = Agents::new().register("test", |_, _| -> Box<dyn Agent> { Box::new(TestAgent::default()) });
        let daemon = Daemon::open(store, agents, isolated(), no_terminals()).unwrap();

        assert!(daemon.thread(ThreadId(1)).is_some(), "the thread put in place was not loaded");
        assert!(image.exists(), "content the loaded thread refers to was swept");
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
            directory.0.join("content").join(sha256.to_string())
        };
        let waiting = ThreadEvent::MessageWaiting { item: ItemId(0), text: "First".to_owned(), send_id: None };
        let lines = [
            String::from_utf8(nullcode_protocol::encode(&waiting)).unwrap(),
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
        let first = runtime.block_on(daemon.start(send_id, None, &folder, None)).unwrap();

        // All that [`Daemon::delete`] does before it takes the thread out of the table.
        runtime.block_on(first.delete(store)).unwrap();
        let again = runtime.block_on(daemon.start(send_id, None, &folder, None)).unwrap();

        assert_ne!(again.id(), first.id(), "the start sent again was given the thread being deleted");
        assert!(again.subscribe().is_some(), "the thread started again cannot be followed");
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
        let again = runtime.block_on(daemon.start(send_id, None, &folder, None)).unwrap();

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
            runtime.spawn(async move { daemon.start(send_id, None, &folder, None).await.map(|thread| thread.id()) })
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
            async move { daemon.start(send_id, None, &folder, None).await.map(|thread| thread.id()) }
        }));
        let left = daemon.starting().len();
        let again = runtime.block_on(daemon.start(send_id, None, &folder, None));

        // What a daemon that comes back loads, each file a thread of its own.
        let files = std::fs::read_dir(directory.0.join("threads")).unwrap().count();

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
            runtime.spawn(async move { daemon.start(send_id, None, &folder, None).await.map(|thread| thread.id()) })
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
        assert_eq!(std::fs::read_dir(directory.0.join("threads")).unwrap().count(), 1, "one start made more files");
    }

    /// What a terminal's feed hands on, until `until` holds of all of it, as text.
    async fn handed_until(feed: &mut Feed, until: impl Fn(&str) -> bool) -> (Option<TerminalId>, String) {
        let (mut named, mut handed) = (None, String::new());
        let waited = tokio::time::timeout(Duration::from_secs(30), async {
            while !until(&handed) {
                match feed.next().await.expect("the terminal ended") {
                    nullcode_protocol::TerminalEvent::Screen { terminal, screen, .. } => {
                        named = Some(terminal);
                        handed.push_str(&String::from_utf8_lossy(&screen.0));
                    }
                    nullcode_protocol::TerminalEvent::Output { bytes } => {
                        handed.push_str(&String::from_utf8_lossy(&bytes.0));
                    }
                    _ => {}
                }
            }
        });
        waited.await.expect("the terminal never handed on what was waited for");
        (named, handed)
    }

    /// A client back after its link dropped asks to follow the terminal it showed, which ended meanwhile with the
    /// daemon giving up on a process in its session; and the daemon says so while it keeps that terminal, and once
    /// another client has opened another in its place, says it no longer knows, never that all of it ended.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_terminal_that_ended_with_some_of_it_given_up_on_is_never_said_to_have_emptied_once_it_is_forgotten() {
        let directory = TestDirectory::new();
        let agents = Agents::new().register("test", |_, _| -> Box<dyn Agent> { Box::new(TestAgent::default()) });
        // Each shell says who it is, and the first exits once the test says so.
        let script = "echo \"shell $$.\"; while [ ! -e go ]; do sleep 0.01; done; rm go; exit 0";
        let terminals = Terminals::with_shell(["/bin/sh", "-c", script]);
        let daemon = Daemon::open(Store::open(&directory.0).unwrap(), agents, isolated(), terminals).unwrap();
        let thread =
            daemon.start(SendId::new().unwrap(), None, directory.0.to_str().unwrap(), None).await.unwrap().id();
        let size = TerminalSize { cols: 80, rows: 24 };
        let shows_shell = |handed: &str| handed.split("shell ").skip(1).any(|after| after.contains('.'));

        let Some(Opened::Terminal(showing, mut shown)) = daemon.open_terminal(thread, size) else {
            panic!("no terminal was opened")
        };
        let (first, handed) = handed_until(&mut shown, shows_shell).await;
        let shell: libc::pid_t =
            handed.split("shell ").nth(1).and_then(|id| id.split('.').next()?.parse().ok()).unwrap();
        let _given_up = crate::child::group::tests::untold(shell);
        drop((showing, shown));
        std::fs::write(directory.0.join("go"), "").unwrap();
        let waited = Instant::now();
        while !daemon.terminal_held(thread).is_some_and(|(ended, _)| ended) {
            assert!(waited.elapsed() < Duration::from_secs(30), "the terminal never ended");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let first = first.unwrap();
        let kept = daemon.follow_terminal(thread, first, size);
        let Some(Opened::Terminal(_other, mut another)) = daemon.open_terminal(thread, size) else {
            panic!("no other terminal was opened")
        };
        let (second, _) = handed_until(&mut another, shows_shell).await;
        let forgotten = daemon.follow_terminal(thread, first, size);

        assert!(matches!(kept, Some(Opened::Ended(TerminalSession::GivenUp))), "while kept");
        assert_ne!(second, Some(first), "the same terminal was opened again");
        assert!(matches!(forgotten, Some(Opened::Ended(TerminalSession::Unknown))), "once another was opened");
    }
}
