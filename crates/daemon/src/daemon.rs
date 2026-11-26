use crate::agent::{Agent, Constructor};
use crate::store::Store;
use crate::thread::{Listing, Thread};
use nullcode_protocol::{ThreadId, ThreadSummary};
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
}

/// The threads a daemon serves, kept in its store, and the agents it can start them on.
pub(crate) struct Daemon {
    agents: Agents,
    store: Store,
    /// Held while a thread joins it and while the list is taken, so that a client that asks for the list is told
    /// of every thread, as it stands or as it joins.
    threads: Mutex<HashMap<ThreadId, Arc<Thread>>>,
    list: Listing,
}

impl Daemon {
    /// A daemon serving every thread in `store` whose agent is one of `agents`. A thread file that cannot be read,
    /// or whose agent is not among them, is reported on stderr and left as it is. Must be called inside a Tokio
    /// runtime; the error is the failure to list the store's threads.
    pub(crate) fn open(store: Store, agents: Agents) -> io::Result<Self> {
        let mut threads = HashMap::new();
        let (list, _) = broadcast::channel(LIST_BACKLOG);
        for id in store.thread_ids()? {
            let mut stored = match store.load(id) {
                Ok(stored) => stored,
                Err(error) => {
                    eprintln!("nullcoded: {error}");
                    continue;
                }
            };
            let Some(constructor) = agents.constructors.get(&stored.thread.agent) else {
                eprintln!(
                    "nullcoded: not loading thread {}, which is left as it is: this daemon has no agent named \"{}\"",
                    id.0, stored.thread.agent
                );
                continue;
            };
            let agent = constructor(Path::new(&stored.thread.folder), stored.kept.take());
            threads.insert(id, Arc::new(Thread::start(stored, store.clone(), agent, list.clone())));
        }
        Ok(Self { agents, store, threads: Mutex::new(threads), list })
    }

    /// Starts a thread on the agent registered as `agent`, or on the first registered if `agent` is `None`, working
    /// in `folder`. The error says, for the user, why there is none. Must be called inside a Tokio runtime.
    pub(crate) async fn start(&self, agent: Option<&str>, folder: &str) -> Result<Arc<Thread>, String> {
        let Some(agent) = agent.or(self.agents.first.as_deref()) else {
            return Err("this daemon has no agents".to_owned());
        };
        let Some(constructor) = self.agents.constructors.get(agent) else {
            let known: Vec<&str> = self.agents.constructors.keys().map(String::as_str).collect();
            return Err(format!("this daemon has no agent named \"{agent}\"; it has {}", known.join(", ")));
        };
        let folder = resolve_folder(folder)?;
        let (store, name, path) = (self.store.clone(), agent.to_owned(), folder.clone());
        let created = tokio::task::spawn_blocking(move || store.create(&name, &path)).await;
        let stored = created
            .map_err(io::Error::other)
            .flatten()
            .map_err(|error| format!("the daemon cannot keep a new thread: {error}"))?;
        let (id, agent) = (stored.thread.id, constructor(Path::new(&folder), None));
        let mut threads = self.lock();
        let thread = Arc::new(Thread::start(stored, self.store.clone(), agent, self.list.clone()));
        threads.insert(id, thread.clone());
        Ok(thread)
    }

    pub(crate) fn thread(&self, id: ThreadId) -> Option<Arc<Thread>> {
        self.lock().get(&id).cloned()
    }

    /// Every thread's summary, in increasing order of id, and every summary sent from then on: each thread's that
    /// starts, and each thread's whose summary changes. A summary may come again unchanged, but never after a later
    /// one of its thread's, so a list that takes each as it comes ends as every thread stands.
    pub(crate) fn list(&self) -> (Vec<ThreadSummary>, broadcast::Receiver<ThreadSummary>) {
        let threads = self.lock();
        let changes = self.list.subscribe();
        let mut summaries: Vec<ThreadSummary> = threads.values().map(|thread| thread.summary()).collect();
        summaries.sort_unstable_by_key(|summary| summary.id.0);
        (summaries, changes)
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ThreadId, Arc<Thread>>> {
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
