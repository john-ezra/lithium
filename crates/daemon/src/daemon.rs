use crate::account::Account;
use crate::agent::{Agent, Constructor};
use crate::git::Git;
use crate::head::Heads;
use crate::store::{Origin, Store};
use crate::terminal::{Feed, Following, Terminal, Terminals};
use crate::thread::{HeldSummary, ListChange, Listing, Thread};
use nullcode_protocol::{Diff, NewWorktree, TerminalId, TerminalSession, TerminalSize, ThreadId, ThreadSummary};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::broadcast;

/// The most changes to the list a client may fall behind by before it is sent the whole list again instead.
const LIST_BACKLOG: usize = 1024;

/// The agents a daemon can start threads on, each under the name a client asks for it by.
#[derive(Default)]
pub struct Agents {
    constructors: BTreeMap<String, Constructor>,
    /// The first registered, which starts a thread whose start names no agent.
    first: Option<String>,
}

impl Agents {
    pub fn new() -> Self {
        Self::default()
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
    /// Held while a thread joins it and while the list is taken, so that a client that asks for the list is told
    /// of every thread, as it stands or as it joins.
    threads: Mutex<HashMap<ThreadId, Served>>,
    list: Listing,
    /// The account each agent's threads run under, by the agent's name, once a thread of it has started.
    accounts: Accounts,
}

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

/// A thread the daemon serves, what reads where its folder stands in Git, the commit the folder was at when the
/// thread started, if Git could say, which what has changed in it is told from, and its terminal, if it has had one,
/// which ends as it is dropped.
struct Served {
    thread: Arc<Thread>,
    head: Heads,
    started_at: Option<String>,
    terminal: Option<Terminal>,
}

impl Served {
    fn new(thread: Thread, started_at: Option<String>, git: &Git) -> Self {
        let thread = Arc::new(thread);
        Self { head: Heads::follow(&thread, git.clone()), thread, started_at, terminal: None }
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
            let mut loaded = match loaded {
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
            let agent = constructor(Path::new(&loaded.thread.folder), loaded.kept.take());
            // What lasts only while the program that took it runs is never written as what the thread runs on.
            if loaded.runs_on.skips_checks(agent.skips_checks()) {
                eprintln!(
                    "nullcoded: not loading thread {}, which is left as it is: its file says it runs on a choice that \
                     skips the permission checks, which the daemon never writes",
                    id.0
                );
                return;
            }
            let mut stored = store.resume(loaded);
            let started_at = stored.started_at.take();
            let account = accounts.of(&stored.thread.agent, agent.as_ref());
            let thread = Thread::start(stored, store.clone(), agent, list.clone(), account);
            threads.insert(id, Served::new(thread, started_at, &git));
        })?;
        if let Some(why) = unknown {
            eprintln!(
                "nullcoded: cannot read every thread file to see what stored content it refers to, so no stored \
                 content is removed until the daemon starts again: {why}"
            );
        }
        Ok(Self { agents, store, git, terminals, threads: Mutex::new(threads), list, accounts })
    }

    /// Starts a thread on the agent registered as `agent`, or on the first registered if `agent` is `None`, working
    /// in `folder`, or with `worktree` in a new worktree of the repository `folder` is in, and keeps the commit the
    /// folder is at as it starts, if Git can say. The error says, for the user, why there is none, and then there is
    /// no new worktree or branch either. Must be called inside a Tokio runtime.
    pub(crate) async fn start(
        &self,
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
        let kept = path.clone();
        let created = tokio::task::spawn_blocking(move || store.create(&name, &kept, &origin)).await;
        let mut stored = match created.map_err(io::Error::other).flatten() {
            Ok(stored) => stored,
            Err(error) => {
                let why = format!("the daemon cannot keep a new thread: {error}");
                return Err(match &made {
                    Some(made) => self.git.undone(made, why).await,
                    None => why,
                });
            }
        };
        let (id, agent, started_at) = (stored.thread.id, constructor(Path::new(&path), None), stored.started_at.take());
        let account = self.accounts.of(&stored.thread.agent, agent.as_ref());
        let mut threads = self.lock();
        let thread = Thread::start(stored, self.store.clone(), agent, self.list.clone(), account);
        let served = Served::new(thread, started_at, &self.git);
        served.head.read();
        let thread = served.thread.clone();
        threads.insert(id, served);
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
        let (git, folder, started_at) = (self.git.clone(), served.thread.folder(), served.started_at.clone());
        Some(async move { git.diff(Path::new(&folder), started_at.as_deref()).await })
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

    /// Deletes the thread `id`, as [`Thread::delete`] says, and once it is gone from disk takes it out of the table,
    /// and returns once nothing its agent started still runs, nor anything in its terminal, with whether that is
    /// known, as [`Thread::stop`] and [`Terminals::end_all_of`] say. The error says, for the user, why it was not
    /// deleted.
    pub(crate) async fn delete(&self, id: ThreadId) -> Result<bool, String> {
        let thread = self.thread(id).ok_or_else(|| no_such_thread(id))?;
        thread.delete(self.store.clone()).await.map_err(|error| error.to_string())?;
        let served = self.lock().remove(&id);
        // Its terminal, if one runs, begins to end as it is dropped, as every follower of it is told.
        drop(served);
        let (agent, terminal) = tokio::join!(thread.stop(), self.terminals.end_all_of(id));
        Ok(agent && terminal)
    }

    /// The names of the agents threads start on, the first being the one a start that names none is on.
    pub(crate) fn agents(&self) -> Vec<String> {
        self.agents.names()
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
    use nullcode_protocol::{Attachment, ItemId, ItemKind, Part, Pick, Stands, ThreadEvent, ThreadState};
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
                let started = runtime.block_on(daemon.start(None, folder, None)).unwrap().id();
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
                store.create(agent, "/", &Origin::default()).unwrap();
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

    /// Whether a choice skips the permission checks is the agent's to know by the choice's identity, never what a
    /// file says of it: a thread whose file says it runs on one is not served, and its file is not held open, though
    /// the line says it skips nothing, and a pick of one read back lapses.
    #[test]
    fn a_choice_that_skips_the_checks_is_known_by_its_identity_whatever_a_file_says_of_it() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let unmarked = nullcode_protocol::Choosable {
            id: "skips".to_owned(),
            name: "skips checks".to_owned(),
            description: String::new(),
            said_as: None,
        };
        {
            let store = Store::open(&directory.0).unwrap();
            for _ in 0..2 {
                store.create("test", "/", &Origin::default()).unwrap();
            }
            store.close();
        }
        let ran_on = crate::store::RanOn { part: Part::Mode, choice: unmarked.clone() };
        let pick = Pick { choice: unmarked, stands: Stands::Waiting };
        let picked = ThreadEvent::Picked { part: Part::Mode, pick };
        for (id, line) in [(1, serde_json::to_string(&ran_on).unwrap()), (2, serde_json::to_string(&picked).unwrap())] {
            let line = line.replace(r#""id":"skips""#, r#""id":"skips","skips_checks":false"#);
            let mut file = std::fs::OpenOptions::new().append(true).open(directory.thread_file(id)).unwrap();
            std::io::Write::write_all(&mut file, format!("{line}\n").as_bytes()).unwrap();
        }
        let store = Store::open(&directory.0).unwrap();
        let agents = Agents::new().register("test", |_, _| -> Box<dyn Agent> { Box::new(TestAgent::default()) });

        let daemon = Daemon::open(store.clone(), agents, isolated(), no_terminals()).unwrap();

        assert!(
            daemon.thread(ThreadId(1)).is_none(),
            "a thread said to run on a choice that skips the checks was served"
        );
        assert_eq!(store.recording(), [directory.thread_file(2)]);
        let (snapshot, _) = daemon.thread(ThreadId(2)).unwrap().subscribe().unwrap();
        assert_eq!(snapshot.chosen.mode.map(|pick| pick.stands), Some(Stands::Lapsed));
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
        let thread = runtime.block_on(daemon.start(None, directory.0.to_str().unwrap(), None)).unwrap();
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
                thread.send(format!("message {turn}"));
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
            let thread = runtime.block_on(daemon.start(None, directory.0.to_str().unwrap(), None)).unwrap();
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
                thread.send(title.clone());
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
            let first = store.create("test", "/", &Origin::default()).unwrap();
            let second = store.create("test", "/", &Origin::default()).unwrap();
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
            let thread = store.create("test", "/", &Origin::default()).unwrap();
            let Attachment::Stored { sha256, .. } = store.keep(thread.thread.id, "image/png", vec![7; 1000]).unwrap()
            else {
                panic!("the image was not stored")
            };
            store.close();
            drop(thread);
            directory.0.join("content").join(sha256.to_string())
        };
        let waiting = ThreadEvent::MessageWaiting { item: ItemId(0), text: "First".to_owned() };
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
        let thread = daemon.start(None, directory.0.to_str().unwrap(), None).await.unwrap().id();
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
