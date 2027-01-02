use crate::account::Subscriptions;
use crate::accounts::Accounts;
use crate::adding::Adding;
use crate::agent::{Conversation, ListFuture};
use crate::agents::Agents;
use crate::checkpoint::Checkpoints;
use crate::connection::RecentListings;
use crate::delegation::remote::Archives;
use crate::git::{CreatedWorktree, Git, WorkTree};
use crate::git_actions::ActionContext;
use crate::linear::{self, Linear};
use crate::machines::{Machines, Standing};
use crate::naming::BranchNaming;
use crate::projects::{Projects, home_of, no_such_project, resolve_folder, title_of};
use crate::proxies::{Proxies, affinity};
use crate::remembered::Remembered;
use crate::rereads::Rereads;
use crate::schedules::Schedules;
use crate::scratch::{self, Scratch};
use crate::setup::AskedBy;
use crate::store::{Kin, NewThread, Origin, Store, StoredThread, Worktree};
use crate::subagents::{Natives, Relay, SubagentEvent};
use crate::sync::SyncQueue;
use crate::terminal::{Histories, Terminals, ThreadTerminals};
use crate::thread::{ForkAt, HeldSummary, ListChanges, ListSender, Seated, Seating, SentMessage, Thread};
use crate::usage::Reporting;
use crate::workflows::{self, Given, Values, Workflows};
use crate::writer::Writers;
use lithium_protocol::runs::ListedThread;
use lithium_protocol::{
    ArchiveWorktree, At, DefaultModel, DelegatedFrom, GitStanding, ItemId, ItemKind, NewWorktree, NotLoadedReason,
    OrganizeAction, Project, ProjectAction, ProjectId, RememberedChoice, RemovableWorktree, Selection, SendId, Source,
    Task, ThreadEvent, ThreadId, ThreadNotLoaded, ThreadSummary, UsageReport, request,
};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::watch;
use tokio::task::JoinHandle;

const LIST_BACKLOG: usize = 1024;

pub(crate) type ThreadTable = Mutex<HashMap<ThreadId, ServedThread>>;

pub(crate) struct Daemon {
    agents: Arc<Agents>,
    store: Store,
    git: Git,
    terminals: ThreadTerminals,
    pub(crate) machines: Arc<Machines>,
    /// Held while a thread joins it and while the list is taken, so that a client taking the list is told of every
    /// thread, as it stands or as it joins.
    threads: Arc<ThreadTable>,
    /// Each start's one place its outcome comes to, so that a start sent again while under way is answered with that
    /// outcome. Taken before `threads`, never after.
    starting: Mutex<HashMap<SendId, Arc<PendingStart>>>,
    list: ListSender,
    pub(crate) recent_listings: RecentListings,
    /// Never taken while `threads` is held, but by [`Self::list`].
    projects: Arc<Projects>,
    pub(crate) adding: Adding,
    accounts: Arc<Accounts>,
    proxies: Arc<Proxies>,
    remembered: Arc<Remembered>,
    schedules: Schedules,
    workflows: Arc<Workflows>,
    /// Where the threads without a project are kept, and whether this daemon offers them.
    scratch: Scratch,
    syncing: Arc<SyncQueue>,
    natives: Natives,
    heard: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<SubagentEvent>>>,
    /// Found as it started, and told to every list so that no thread goes missing from it unsaid.
    not_loaded: Vec<ThreadNotLoaded>,
}

pub(crate) struct Launch<'a> {
    pub start: SendId,
    pub agent: &'a str,
    pub folder: &'a str,
    pub worktree: Option<&'a NewWorktree>,
    pub message: Option<(String, SendId)>,
    /// The title of the scheduled task whose run this is, as [`lithium_protocol::WaitingMessage::scheduled_task`]
    /// says of the message.
    pub scheduled_task: Option<String>,
    /// None where the agent takes no such choice.
    pub selection: Option<Selection>,
    pub asked_by: AskedBy,
}

pub(crate) enum LaunchFailure {
    Unstarted(String),
    Unkept(Arc<Thread>, String),
}

pub(crate) fn no_such_thread(id: ThreadId) -> String {
    format!("this daemon has no thread {}", id.0)
}

/// Closes without an outcome when its making ends without one, as on a panic.
struct PendingStart(watch::Receiver<Option<Result<Arc<Thread>, String>>>);

#[derive(Clone)]
pub(crate) enum Start {
    /// `for_workflow` as [`Origin::for_workflow`] says.
    Thread {
        start: request::Start,
        asked_by: AskedBy,
        for_workflow: bool,
    },
    Fork {
        send_id: SendId,
        thread: ThreadId,
        at: ForkAt,
    },
}

/// Dropped however the making ends, a panic included, so that the start is never left under way.
struct StartGuard<'a> {
    daemon: &'a Daemon,
    send_id: SendId,
    under_way: &'a Arc<PendingStart>,
    telling: watch::Sender<Option<Result<Arc<Thread>, String>>>,
}

impl StartGuard<'_> {
    fn tell(self, outcome: &Result<Arc<Thread>, String>) {
        self.telling.send_replace(Some(outcome.clone()));
    }
}

impl Drop for StartGuard<'_> {
    fn drop(&mut self) {
        forget(&mut self.daemon.starting(), self.send_id, self.under_way);
    }
}

/// Unless another start of that name has taken its place.
fn forget(starting: &mut HashMap<SendId, Arc<PendingStart>>, send_id: SendId, under_way: &Arc<PendingStart>) {
    if starting.get(&send_id).is_some_and(|other| Arc::ptr_eq(other, under_way)) {
        starting.remove(&send_id);
    }
}

/// Seats any agent the daemon has, a disabled one too, on a thread, to work in the folder the thread has then.
fn seating(agents: &Arc<Agents>, accounts: &Arc<Accounts>) -> Seating {
    let (agents, accounts) = (agents.clone(), accounts.clone());
    Arc::new(move |name, conversation, folder| {
        let (make, launching, chooses) = agents.restore(name)?;
        let agent = make(folder, conversation);
        let account = accounts.of(name, agent.as_ref(), launching);
        Some(Seated { agent, account, chooses })
    })
}

const SHARED_WORKSPACE: &str = "File restore requires an isolated worktree. This workspace may contain changes from \
     another thread or a side chat. Rewind the conversation without restoring files instead, or delete side chats you \
     no longer need.";

fn restorable(threads: &HashMap<ThreadId, ServedThread>, id: ThreadId) -> bool {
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
    // An idle side chat that ran no tool does not count: one that only answered changed nothing in the folder.
    let only_answered = |thread: &Thread| {
        let ran_none = thread.read(|thread| {
            thread.side_chat_of().is_some() && thread.items.iter().all(|item| item.kind != ItemKind::ToolCall)
        });
        ran_none == Some(true)
    };
    threads.iter().filter(|(other, _)| **other != id).all(|(_, other)| {
        let theirs = PathBuf::from(other.thread.folder());
        let apart = !theirs.starts_with(&folder) && !folder.starts_with(&theirs);
        apart || (other.thread.settled() && (descends(&other.thread) || only_answered(&other.thread)))
    })
}

/// The threads inside `id`: its side chats and the threads of its subagents, a provider's own included, and theirs in
/// turn. Parents come before their children.
fn within(threads: &HashMap<ThreadId, ServedThread>, id: ThreadId) -> Vec<ThreadId> {
    let parent = |thread: &lithium_protocol::Thread| {
        thread.delegated_from.as_ref().map(|from| from.thread).or(thread.side_chat_of())
    };
    let mut inside: Vec<(ThreadId, ThreadId)> =
        threads.iter().filter_map(|(child, served)| Some((*child, served.thread.glance(parent)??))).collect();
    inside.sort_unstable_by_key(|(child, _)| child.0);
    let mut found = vec![id];
    let mut next = 0;
    while let Some(&at) = found.get(next) {
        let children = inside.iter().filter(|(child, parent)| *parent == at && !found.contains(child));
        let children: Vec<ThreadId> = children.map(|(child, _)| *child).collect();
        found.extend(children);
        next += 1;
    }
    found.split_off(1)
}

/// A thread as the daemon serves it, with what it keeps beside it.
#[derive(Clone)]
pub(crate) struct ServedThread {
    pub(crate) thread: Arc<Thread>,
    /// Where the thread's folder stands.
    pub(crate) head: Rereads,
    /// Which account of its proxy's the thread is on.
    pooled_account: Rereads,
    pub(crate) origin: Origin,
    /// A start or unarchive can claim the folder before it shows in the list. Cleanup needs it exclusively.
    worktree_use: Arc<tokio::sync::RwLock<()>>,
    pub(crate) checkpoints: Checkpoints,
}

struct ThreadServices<'a> {
    standing: watch::Receiver<Standing>,
    threads: &'a Arc<ThreadTable>,
    store: &'a Store,
    list: &'a ListSender,
    git: &'a Git,
    syncing: &'a Arc<SyncQueue>,
    natives: &'a Natives,
    proxies: &'a Arc<Proxies>,
}

impl ServedThread {
    fn taken_up(
        mut stored: StoredThread,
        seated: Seated,
        seating: Seating,
        serving: ThreadServices<'_>,
        setting_up: bool,
    ) -> Self {
        let ThreadServices { standing, threads, store, list, git, syncing, natives, proxies } = serving;
        let held = stored.thread.selection.take();
        stored.thread.selection = seated.chooses.then(|| held.unwrap_or_default());
        stored.thread.rewinds = seated.agent.rewinds();
        let origin = std::mem::take(&mut stored.origin);
        let checkpoints = Checkpoints::of(git.clone(), stored.thread.id, stored.thread.started_by);
        // None for a side chat, which only answers beside its thread in the thread's folder.
        let captures = stored.thread.side_chat_of().is_none().then(|| checkpoints.clone());
        let thread = Arc::new(Thread::start_with(
            stored,
            store.clone(),
            seated,
            seating,
            list.clone(),
            captures,
            natives.clone(),
            standing,
            setting_up,
        ));
        crate::sync::follow(&thread, syncing);
        let head = crate::head::follow(&thread, git.clone(), Arc::downgrade(threads));
        let pooled_account = affinity::follow(&thread, proxies);
        Self { head, pooled_account, thread, origin, checkpoints, worktree_use: Arc::default() }
    }
}

impl Daemon {
    /// Must be called inside a Tokio runtime. Leave unreadable threads and unrecognized agents untouched,
    /// and report them on stderr and to every list.
    pub(crate) fn open(store: Store, agents: Agents, git: Git, terminals: Terminals) -> io::Result<Self> {
        let table = Arc::new(ThreadTable::default());
        let mut threads = table.lock().expect("the thread table is consistent");
        let list = ListSender::new(LIST_BACKLOG);
        let endpoint = agents.linear_endpoint().unwrap_or(linear::ENDPOINT);
        let machines =
            Arc::new(Machines::new(&store, list.clone(), endpoint).with_git(git.clone()).with_threads(&table));
        let agents = Arc::new(agents);
        let projects =
            Arc::new(Projects::open(store.projects().to_owned(), list.clone(), machines.follow_reachability())?);
        let workflows = Workflows::open(store.workflows().to_owned(), list.clone())?;
        machines.attach_projects(&projects, &workflows);
        let remembered = Arc::new(Remembered::open(&store, list.clone()));
        let schedules = Schedules::open(store.schedules().to_owned())?;
        workflows::register(&agents, &workflows);
        let syncing = Arc::default();
        let (natives, heard) = Natives::channel();
        let (mut history, mut not_loaded) = (Vec::new(), Vec::new());
        store.load_threads(|loaded| {
            let loaded = match loaded {
                Ok(loaded) => loaded,
                Err(error) => {
                    eprintln!("lithiumd: {error}");
                    not_loaded.push(error.not_loaded());
                    return;
                }
            };
            history.push(loaded);
        })?;
        let secrets = crate::secrets::Secrets::open(store.secrets())?;
        let subscriptions = Subscriptions::telling(list.clone());
        let proxies = Proxies::open(store.proxies().to_owned(), secrets, subscriptions.clone(), list.clone(), &agents)?;
        let accounts = Accounts::open(
            store.accounts().to_owned(),
            proxies.clone(),
            subscriptions,
            &agents,
            list.clone(),
            machines.standing().runs_agents(),
            || {
                let mut used: HashSet<_> = history.iter().map(|loaded| loaded.thread.agent.clone()).collect();
                used.extend(remembered.choices().into_keys());
                used.extend(schedules.list().into_iter().map(|task| task.agent));
                if let Some(writer) = remembered.writer() {
                    used.insert(writer.agent);
                }
                used
            },
        )?;
        let accounts = Arc::new(accounts);
        machines.attach_accounts(&accounts);
        agents.follow_commands(&list);
        let mut stored = Vec::with_capacity(history.len());
        for loaded in history {
            let id = loaded.thread.id;
            if !agents.recognizes(&loaded.thread.agent) {
                eprintln!(
                    "lithiumd: not loading thread {}, which is left as it is: this daemon has no agent named \"{}\"",
                    id.0, loaded.thread.agent
                );
                not_loaded.push(loaded.not_loaded(NotLoadedReason::NoAgent));
                continue;
            }
            stored.push(store.resume(loaded));
        }
        place_in_projects(&projects, &mut stored, &git)
            .map_err(|error| io::Error::new(error.kind(), format!("the projects cannot be kept: {error}")))?;
        // A fork is newer than the thread it was forked from, which is served first.
        stored.sort_unstable_by_key(|stored| stored.thread.id.0);
        for stored in stored {
            let name = stored.thread.agent.clone();
            let (seating, folder) = (seating(&agents, &accounts), PathBuf::from(&stored.thread.folder));
            let forked = stored.thread.forked_from.as_ref().and_then(|from| {
                threads.get(&from.thread).and_then(|source: &ServedThread| source.thread.fork().point_of(from))
            });
            // A fork with no turn of its own, as one rewound to its start, carries on from where it was forked, unless
            // its conversation was cleared, after which it has none but what it kept since.
            let cleared = stored.thread.items.iter().any(|item| item.kind == ItemKind::Cleared);
            let conversation = match (stored.kept.get(&name).cloned(), &forked) {
                (kept, Some(point)) if !cleared && (kept.is_none() || stored.thread.turns.is_empty()) => {
                    point.conversation(&name)
                }
                (kept, _) => Conversation::kept(kept),
            };
            let mut seated = seating(&name, conversation, &folder).unwrap_or_else(|| {
                let label = lithium_protocol::Account::label_from_id(&name).expect("only recognized agents are loaded");
                Seated::removed(label)
            });
            // A subagent's child shows what its provider ran, and nothing more unless the subagent runs again.
            if stored.thread.delegated_from.as_ref().is_some_and(|from| from.native) {
                seated.agent = Box::new(Relay::default());
            }
            let id = stored.thread.id;
            let serving = ThreadServices {
                standing: machines.follow_reachability(),
                threads: &table,
                store: &store,
                list: &list,
                git: &git,
                syncing: &syncing,
                natives: &natives,
                proxies: &proxies,
            };
            let served = ServedThread::taken_up(stored, seated, seating, serving, false);
            if let Some(point) = &forked {
                served.thread.fork().carry_on_from(point);
            }
            threads.insert(id, served);
        }
        let loaded: Vec<Arc<Thread>> = threads.values().map(|served: &ServedThread| served.thread.clone()).collect();
        drop(threads);
        tokio::spawn(relist_as_hosting_changes(projects.clone(), machines.follow_reachability()));
        let listing = |agent: String| -> ListFuture { Box::pin(agents.models(agent)) };
        crate::delegation::resume(&store, &machines, &loaded, &listing);
        let terminals = ThreadTerminals::new(terminals, Histories::in_userdata(&store.home().userdata()));
        Ok(Self {
            agents,
            machines,
            remembered,
            scratch: Scratch::new(store.home().clone()),
            store,
            git,
            terminals,
            threads: table,
            starting: Mutex::default(),
            list,
            recent_listings: RecentListings::default(),
            projects,
            adding: Adding::default(),
            accounts,
            proxies,
            schedules,
            workflows,
            syncing,
            natives,
            heard: Mutex::new(Some(heard)),
            not_loaded,
        })
    }

    pub(crate) fn natives(&self) -> &Natives {
        &self.natives
    }

    pub(crate) fn take_subagents(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<SubagentEvent>> {
        self.heard.lock().expect("the subagents' feed is taken once").take()
    }

    #[cfg(test)]
    pub(crate) async fn start(
        &self,
        send_id: SendId,
        agent: Option<&str>,
        folder: &str,
        worktree: Option<&NewWorktree>,
        first: Option<&str>,
    ) -> Result<Arc<Thread>, String> {
        let start = request::Start {
            agent: agent.map(str::to_owned),
            selection: None,
            folder: folder.to_owned(),
            worktree: worktree.cloned(),
            first: first.map(str::to_owned),
            send_id,
        };
        self.start_once(Start::Thread { start, asked_by: AskedBy::User, for_workflow: false }).await
    }

    /// A start whose `send_id` started a thread the daemon still has, or is under way, is a start sent again, answered
    /// as the first was. On an error nothing is made, no worktree nor branch, and the same start sent again is carried
    /// out afresh. A start in the scratch folder works in a new folder of its own there, named from `first`, with no
    /// worktree whatever `worktree` asks. Must be called inside a Tokio runtime.
    pub(crate) async fn start_once(&self, making: Start) -> Result<Arc<Thread>, String> {
        let send_id = match &making {
            Start::Thread { start, .. } => start.send_id,
            Start::Fork { send_id, .. } => {
                self.machines.standing().require_threads()?;
                *send_id
            }
        };
        loop {
            let (under_way, claimed) = {
                let mut starting = self.starting();
                let threads = self.lock();
                // A thread being deleted stays in the table a moment after the list is told it left, and is passed
                // over. Several threads carry one `send_id` only after a power cut or a file copied by hand; the lowest
                // id is the start's.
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
                        let under_way = Arc::new(PendingStart(outcome));
                        starting.insert(send_id, under_way.clone());
                        (under_way, Some(telling))
                    }
                }
            };
            // Only the start that put its making among those under way makes it, and only while it is there.
            if let Some(telling) = claimed {
                let ending = StartGuard { daemon: self, send_id, under_way: &under_way, telling };
                let outcome = match making {
                    Start::Thread { start, asked_by, for_workflow } => {
                        self.make(start, &under_way, asked_by, for_workflow).await
                    }
                    Start::Fork { thread, at, .. } => self.make_fork(send_id, &under_way, thread, at).await,
                };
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

    /// The start stops being under way in the moment the thread joins the table.
    async fn make(
        &self,
        start: request::Start,
        under_way: &Arc<PendingStart>,
        asked_by: AskedBy,
        for_workflow: bool,
    ) -> Result<Arc<Thread>, String> {
        self.machines.standing().require_agents()?;
        let request::Start { agent, selection, folder, worktree, first, send_id } = start;
        let (agent, folder, worktree, first) = (agent.as_deref(), folder.as_str(), worktree.as_ref(), first.as_deref());
        let default = if agent.is_none() { self.agents.first().map(|agent| self.preferred_agent(agent)) } else { None };
        let Some(agent) = agent.or(default.as_deref()) else {
            return Err("Open Providers in the machine’s settings and enable a provider.".to_owned());
        };
        self.agents.require(agent)?;
        // The scratch folder may be gone, as after the user cleared it, and is made again.
        let scratch = self.scratch.folder(&self.git).await.ok();
        let folder = match scratch.as_deref() == Some(folder) {
            true => folder.to_owned(),
            false => resolve_folder(folder)?,
        };
        let _using = self.using_worktree(&folder)?;
        let alone = scratch.is_some_and(|scratch| scratch == folder);
        let (project, folder, worktree) = match alone {
            true => {
                let project = self.scratch.project(&self.git, &self.projects).await?.0.id;
                (project, own_folder(folder, first.unwrap_or_default(), send_id).await?, None)
            }
            // A library comparison already has an isolated folder. Starting a
            // conversation there must not add a permanent project per conflict.
            false if self.machines.is_library_merge(&folder) => {
                self.machines.standing().require_threads()?;
                (self.scratch.project(&self.git, &self.projects).await?.0.id, folder, None)
            }
            false => (self.project_of(folder.clone()).await?, folder, worktree),
        };
        let own = alone.then(|| folder.clone());
        let copy = if let Some(choice) = worktree.filter(|choice| choice.current) {
            if choice.branch.is_some() || choice.base.is_some() {
                return Err("Only a new Git worktree takes a branch or base.".into());
            }
            Some(crate::copies::local(self, project, Path::new(&folder), send_id, asked_by).await?)
        } else {
            None
        };
        let (path, mut origin, made) = match &copy {
            Some(copy) => self.place(copy.path.clone(), None, project, asked_by).await?,
            None => self.place(folder, worktree, project, asked_by).await?,
        };
        let unplaced = async |made, why| match &copy {
            Some(copy) => copy.undo(self, why).await,
            None => self.unplaced(made, why).await,
        };
        (origin.project, origin.for_workflow) = (Some(project), for_workflow);
        let store = self.store.clone();
        // Made before the thread's file is, so that a making that fails in the agent's own code leaves no thread.
        let seating = seating(&self.agents, &self.accounts);
        let Some(seated) = seating(agent, Conversation::New, Path::new(&path)) else {
            return Err(unplaced(made, self.agents.none_named(agent)).await);
        };
        let new = NewThread { agent: agent.to_owned(), folder: path, origin, send_id, selection };
        let created = tokio::task::spawn_blocking(move || store.create_thread(new, Kin::Alone)).await;
        let stored = match created.map_err(io::Error::other).flatten() {
            Ok(stored) => stored,
            Err(error) => {
                // Only an empty folder goes, which is the one just made.
                let _ = own.map(std::fs::remove_dir);
                return Err(unplaced(made, format!("the daemon cannot keep a new thread: {error}")).await);
            }
        };
        let id = stored.thread.id;
        let setup = self.setup_of(project, copy.is_some() || made.is_some(), asked_by);
        let renaming = match (&made, worktree) {
            (Some(made), Some(NewWorktree { branch: None, .. })) => self
                .projects
                .get(project)
                .map(|project| (made.worktree.path.clone(), made.worktree.branch.clone(), project.folder)),
            _ => None,
        };
        let mut starting = self.starting();
        let mut threads = self.lock();
        let served = ServedThread::taken_up(stored, seated, seating, self.serving(), setup.is_some());
        served.head.read();
        let thread = served.thread.clone();
        if let Some((worktree, branch, project)) = renaming {
            let (git, store, heads) = (self.git.clone(), self.store.clone(), served.head.clone());
            let naming = BranchNaming { git, store, project, worktree, branch, heads, writers: self.writers() };
            crate::naming::name_branch(&thread, naming);
        }
        threads.insert(id, served);
        forget(&mut starting, send_id, under_way);
        drop((threads, starting));
        self.set_up(&thread, setup);
        self.projects.touch(project);
        Ok(thread)
    }

    /// The fork stops being under way in the moment it joins the table. It works in the folder of the thread it was
    /// forked from and made no worktree, so deleting it removes none.
    async fn make_fork(
        &self,
        send_id: SendId,
        under_way: &Arc<PendingStart>,
        thread: ThreadId,
        at: ForkAt,
    ) -> Result<Arc<Thread>, String> {
        let source = self.thread(thread).ok_or_else(|| no_such_thread(thread))?;
        let mut point = source.fork().point(at)?;
        self.agents.require(&point.agent)?;
        let _using = self.using_worktree(&point.folder)?;
        let (folder, mut origin, _) = self.place(point.folder.clone(), None, point.project, AskedBy::User).await?;
        origin.project = Some(point.project);
        let seating = seating(&self.agents, &self.accounts);
        let seated = seating(&point.agent, point.conversation(&point.agent), Path::new(&folder));
        let seated = seated.ok_or_else(|| self.agents.none_named(&point.agent))?;
        let store = self.store.clone();
        let new = NewThread { agent: point.agent.clone(), folder, origin, send_id, selection: point.selection.take() };
        let kin = Kin::Fork(point.from.clone(), point.first_item());
        let created = tokio::task::spawn_blocking(move || store.create_thread(new, kin)).await;
        let stored = match created.map_err(io::Error::other).flatten() {
            Ok(stored) => stored,
            Err(error) => return Err(format!("the daemon cannot keep a new thread: {error}")),
        };
        let id = stored.thread.id;
        let mut starting = self.starting();
        let mut threads = self.lock();
        let served = ServedThread::taken_up(stored, seated, seating, self.serving(), false);
        if point.from.is_handoff() {
            // A watch still wakes the original thread alone.
            for mut link in source.pull_requests().links() {
                link.watch = None;
                served.thread.pull_requests().link(link)?;
            }
            for link in source.issues().links() {
                served.thread.issues().link(link).ok_or("Lithium is stopping, so the link was not kept.")?;
            }
        } else {
            served.thread.fork().carry_on_from(&point);
        }
        served.head.read();
        let thread = served.thread.clone();
        threads.insert(id, served);
        forget(&mut starting, send_id, under_way);
        drop((threads, starting));
        self.projects.touch(point.project);
        Ok(thread)
    }

    pub(crate) async fn launch(&self, launch: Launch<'_>) -> Result<Arc<Thread>, LaunchFailure> {
        let Launch { start, agent, folder, worktree, message, scheduled_task, selection, asked_by } = launch;
        let start = request::Start {
            agent: Some(agent.to_owned()),
            selection: selection.clone(),
            folder: folder.to_owned(),
            worktree: worktree.cloned(),
            first: message.as_ref().map(|(text, _)| text.clone()),
            send_id: start,
        };
        let starting = Start::Thread { start, asked_by, for_workflow: false };
        let thread = self.start_once(starting).await.map_err(LaunchFailure::Unstarted)?;
        if let Some((text, send_id)) = message {
            let sent = SentMessage {
                text,
                send_id,
                agent: Some(agent.to_owned()),
                selection,
                steer: None,
                attachments: Vec::new(),
                unattended: true,
                scheduled_task,
                values: None,
            };
            if let Err(why) = thread.send(sent) {
                return Err(LaunchFailure::Unkept(thread, why));
            }
        }
        Ok(thread)
    }

    /// None when the task was stopped as the child was made, once its place is taken away. The error is for the agent,
    /// in Git's words where Git refused.
    pub(crate) async fn start_child(
        &self,
        parent: &Thread,
        task: &Task,
        worktree: Option<&NewWorktree>,
        prompt: String,
        values: Option<Values>,
    ) -> Result<Option<Arc<Thread>>, String> {
        self.agents.require(&task.agent)?;
        self.make_child(parent, task, worktree, prompt, values, None).await
    }

    pub(crate) async fn start_subagent(
        &self,
        parent: &Thread,
        task: &Task,
        prompt: String,
        relay: Relay,
    ) -> Result<Arc<Thread>, String> {
        let made = self.make_child(parent, task, None, prompt, None, Some(relay)).await?;
        made.ok_or_else(|| "the task was stopped before its child thread started".to_owned())
    }

    /// With a `relay`, which shows what the provider runs, for a subagent of the provider's own.
    async fn make_child(
        &self,
        parent: &Thread,
        task: &Task,
        worktree: Option<&NewWorktree>,
        prompt: String,
        values: Option<Values>,
        relay: Option<Relay>,
    ) -> Result<Option<Arc<Thread>>, String> {
        self.machines.standing().require_agents()?;
        // Named as the task names the message it begins with, where it names one.
        let ids = SendId::new().and_then(|start| Ok((start, task.child_message.map_or_else(SendId::new, Ok)?)));
        let (start, message) = ids.map_err(|error| format!("the daemon cannot name the child's start: {error}"))?;
        let asked_by = AskedBy::agent(&parent.selection().unwrap_or_default());
        let folder = parent.folder();
        let _using = self.using_worktree(&folder)?;
        let (folder, mut origin, made) = self.place(folder, worktree, parent.project(), asked_by).await?;
        origin.project = Some(parent.project());
        let setup = self.setup_of(parent.project(), made.is_some(), asked_by);
        if parent.tasks().disposed(task.id) {
            self.unplaced(made, String::new()).await;
            return Ok(None);
        }
        let seating = seating(&self.agents, &self.accounts);
        let Some(mut seated) = seating(&task.agent, Conversation::New, Path::new(&folder)) else {
            return Err(self.unplaced(made, self.agents.none_named(&task.agent)).await);
        };
        if let Some(relay) = relay {
            seated.agent = Box::new(relay);
        }
        let first = ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: prompt,
            send_id: Some(message),
            agent: Some(task.agent.clone()),
            selection: task.selection.clone(),
            attachments: Vec::new(),
            held: false,
            unattended: true,
            scheduled_task: None,
        };
        let given = values.map(|values| Given { message, values });
        let native = task.is_native();
        let from = DelegatedFrom { thread: parent.id(), task: task.id, title: task.title.clone(), native };
        let store = self.store.clone();
        let new =
            NewThread { agent: task.agent.clone(), folder, origin, send_id: start, selection: task.selection.clone() };
        let child = task.child;
        let created =
            tokio::task::spawn_blocking(move || store.create_thread(new, Kin::Child(child, from, &first, given))).await;
        let stored = match created.map_err(io::Error::other).flatten() {
            Ok(stored) => stored,
            Err(error) => {
                return Err(self.unplaced(made, format!("the daemon cannot keep a new thread: {error}")).await);
            }
        };
        let mut threads = self.lock();
        let served = ServedThread::taken_up(stored, seated, seating, self.serving(), setup.is_some());
        served.head.read();
        let thread = served.thread.clone();
        threads.insert(child, served);
        drop(threads);
        self.set_up(&thread, setup);
        Ok(Some(thread))
    }

    /// The worktree made is held until the thread is served or [`Self::unplaced`] takes it away. On an error nothing is
    /// made.
    async fn place(
        &self,
        folder: String,
        worktree: Option<&NewWorktree>,
        project: ProjectId,
        asked_by: AskedBy,
    ) -> Result<(String, Origin, Option<CreatedWorktree>), String> {
        let Some(NewWorktree { branch, base, .. }) = worktree else {
            let started_at = self.git.commit(Path::new(&folder)).await;
            return Ok((folder, Origin { started_at, ..Origin::default() }, None));
        };
        let (worktrees, folder) = (self.store.home().worktrees(), Path::new(&folder));
        // Renaming a branch frees its original name. A new worktree must never reopen an old conversation in it.
        let reserved: Vec<_> = self.lock().values().map(|served| PathBuf::from(served.thread.folder())).collect();
        let made = self.git.make_worktree(folder, branch.as_deref(), base.as_deref(), &worktrees, &reserved).await?;
        if asked_by.runs_setup()
            && let Err(why) = self.machines.prepare_worktree(project, Path::new(&made.folder)).await
        {
            return Err(self.git.undone(&made, why).await);
        }
        let (worktree, started_at) = (Some(made.worktree.clone()), Some(made.commit().to_owned()));
        let origin = Origin { worktree, started_at, ..Origin::default() };
        Ok((made.folder.clone(), origin, Some(made)))
    }

    /// The project's setup action and folder, where a worktree was made for a thread whose asker may run it.
    fn setup_of(&self, project: ProjectId, made: bool, asked_by: AskedBy) -> Option<(ProjectAction, String)> {
        let project = self.projects.get(project).filter(|_| made && asked_by.runs_setup())?;
        Some((project.setup()?.clone(), project.folder))
    }

    fn set_up(&self, thread: &Arc<Thread>, setup: Option<(ProjectAction, String)>) {
        if let Some((action, root)) = setup {
            crate::setup::run(self.git.clone(), self.store.clone(), thread.clone(), &action, root);
        }
    }

    /// For the threads whose setup the agent waited for as the daemon stopped, before any is given a message.
    pub(crate) fn set_up_again(&self) {
        let pending: Vec<Arc<Thread>> = self
            .lock()
            .values()
            .map(|served| served.thread.clone())
            .filter(|thread| thread.setup().pending())
            .collect();
        for thread in pending {
            let setup = self.projects.get(thread.project()).and_then(|project| {
                let action = project.setup()?.clone();
                Some((action, project.folder))
            });
            match setup {
                Some(setup) => self.set_up(&thread, Some(setup)),
                None => thread.setup().release(),
            }
        }
    }

    async fn unplaced(&self, made: Option<CreatedWorktree>, why: String) -> String {
        match made {
            Some(made) => self.git.undone(&made, why).await,
            None => why,
        }
    }

    /// Made if no project has the folder.
    async fn project_of(&self, folder: String) -> Result<ProjectId, String> {
        let projects = self.projects.clone();
        let found = tokio::task::spawn_blocking(move || projects.of_folders([folder.as_str()])).await;
        match found.map_err(io::Error::other).flatten() {
            Ok((found, _)) => Ok(found[0].id),
            Err(error) => Err(format!("the daemon cannot keep a new project: {error}")),
        }
    }

    /// A thread whose project already has that folder was left partly moved by an earlier turning, which this ends.
    /// Threads moved before an error stay moved.
    pub(crate) async fn project_from_thread(&self, id: ThreadId) -> Result<At, String> {
        self.machines.standing().require_threads()?;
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
        moving.sort_unstable_by_key(|(other, ..)| (*other != id, other.0));
        if let Some((_, _, title)) = moving.iter().find(|(_, other, _)| other.working()) {
            return Err(format!("\"{title}\" is still working. Finish or stop it first."));
        }
        let projects = self.projects.clone();
        let made = tokio::task::spawn_blocking(move || match title.is_empty() {
            true => projects.of_folders([folder.as_str()]).map(|(mut found, listed)| (found.remove(0), listed)),
            false => projects.of_folder_titled(&folder, &title),
        });
        let Ok(Ok((project, listed))) = made.await else { return Err("Could not create the project.".to_owned()) };
        let mut at = At::of(Source::Workspace, listed);
        let threads: Vec<ThreadId> = moving.iter().map(|(id, ..)| *id).collect();
        match self.schedules.move_threads(&threads, project.id) {
            Ok(moved) => at = at.and(moved.map(|moved| At::of(Source::Schedules, moved)).unwrap_or_default()),
            Err(_) => return Err("Could not move the thread's scheduled tasks.".to_owned()),
        }
        for (_, other, title) in &moving {
            match other.move_to(project.id) {
                Ok(moved) => at = at.and(moved),
                Err(_) => return Err(format!("Could not move \"{title}\". Try again.")),
            }
        }
        Ok(at)
    }

    /// Each thread of the project that worked in its folder, or under it, works at the same place in `folder`, and only
    /// then is the project kept there: so one left partly moved by an error is still a project whose folder is not
    /// there, and asking again ends what the first asking began.
    pub(crate) async fn locate_project(&self, id: ProjectId, folder: String) -> Result<At, String> {
        let (was, folder) = self.projects.moved(id, folder).await?;
        let moving: Vec<(Arc<Thread>, String)> = {
            let threads = self.lock();
            let there = |served: &ServedThread| {
                let held = served.thread.hold_summary()?;
                let summary = held.summary();
                // What is left of its folder past the project's: nothing, or a path below it.
                let below = summary.folder.strip_prefix(was.as_str()).filter(|_| summary.project == id)?;
                let within = below.is_empty() || below.starts_with(std::path::MAIN_SEPARATOR);
                within.then(|| (served.thread.clone(), format!("{folder}{below}")))
            };
            threads.values().filter_map(there).collect()
        };
        if let Some((thread, _)) = moving.iter().find(|(thread, _)| thread.working()) {
            return Err(format!("\"{}\" is still working. Finish or stop it first.", thread.title()));
        }
        let mut at = At::default();
        for (thread, folder) in moving {
            match thread.move_folder(folder) {
                Ok(moved) => at = at.and(moved),
                Err(_) => return Err(format!("Could not move \"{}\". Try again.", thread.title())),
            }
        }
        let mut listed = self.projects.relocate(id, was.clone(), folder.clone()).await?;
        // Its worktrees are the daemon's own folders, which have not moved, but Git finds the repository from each by
        // the path it had. A folder outside a repository has none to repair.
        if let Err(why) = self.git.repair_worktrees(Path::new(&folder)).await
            && self.in_repository(&folder).await
        {
            eprintln!("lithiumd: the worktrees of {folder} were not linked to it again: {why}");
        }
        self.read_heads();
        // A name the user gave it stays. One a group shares is renamed for the group, by the checkout it prefers.
        let (named, name) = (title_of(&was), title_of(&folder));
        if named != name && self.projects.get(id).is_some_and(|project| !project.checkout && project.title == named) {
            let rename =
                request::EditProject { machine: None, project: id, change: request::ProjectChange::Rename(name) };
            listed = self.machines.edit_project(&self.projects, rename).await.unwrap_or(listed);
        }
        Ok(at.and(At::of(Source::Workspace, listed)))
    }

    /// Threads deleted before an error stay deleted.
    pub(crate) async fn remove_project(&self, id: ProjectId) -> Result<At, String> {
        if self.projects.get(id).is_none() {
            return Err(no_such_project(id));
        }
        let mut archives = Archives::default();
        let removed = self.remove_project_here(id, &mut archives).await;
        archives.send(&self.machines).await;
        removed
    }

    async fn remove_project_here(&self, id: ProjectId, archives: &mut Archives) -> Result<At, String> {
        let mut threads: Vec<ThreadId> = self
            .lock()
            .iter()
            .filter(|(_, served)| served.thread.hold_summary().is_some() && served.thread.project() == id)
            .map(|(thread, _)| *thread)
            .collect();
        // Newest first, so that a child goes before the thread it was delegated from.
        threads.sort_unstable_by_key(|thread| std::cmp::Reverse(thread.0));
        let mut at = At::default();
        for thread in threads {
            match self.delete_tree(thread, false, archives).await {
                // One another client deleted meanwhile is gone already.
                Err(_) if self.thread(thread).is_none() => {}
                Err(reason) => return Err(format!("thread {} was not deleted, nor the project: {reason}", thread.0)),
                Ok((_, deleted)) => at = at.and(deleted),
            }
        }
        let gone = self.projects.remove(id).await?;
        self.workflows.forget(id);
        self.machines.forget_environment(id).await?;
        Ok(at.and(At::of(Source::Workspace, gone)))
    }

    pub(crate) fn schedules(&self) -> &Schedules {
        &self.schedules
    }

    pub(crate) fn workflows(&self) -> &Arc<Workflows> {
        &self.workflows
    }

    /// One with a commit, which a worktree needs.
    pub(crate) async fn in_repository(&self, folder: &str) -> bool {
        self.git.commit(Path::new(folder)).await.is_some()
    }

    pub(crate) fn linear(&self) -> &Arc<Linear> {
        &self.machines.linear
    }

    pub(crate) fn thread(&self, id: ThreadId) -> Option<Arc<Thread>> {
        self.lock().get(&id).map(|served| served.thread.clone())
    }

    pub(crate) fn served(&self, id: ThreadId) -> Option<ServedThread> {
        self.lock().get(&id).cloned()
    }

    /// The branch belongs to the checkout, including threads in subfolders but not nested repositories.
    pub(crate) async fn standing(&self, folder: &Path) -> GitStanding {
        if !folder.is_absolute() {
            return GitStanding::Unsaid;
        }
        let top = match self.git.work_tree(folder).await {
            WorkTree::Inside(top) => PathBuf::from(top),
            WorkTree::Outside => return GitStanding::Outside,
            WorkTree::Unread | WorkTree::Unsaid => return GitStanding::Unsaid,
        };
        let Some(head) = self.git.head(folder).await else { return GitStanding::Unsaid };
        crate::head::share(&self.threads, &self.git, folder, &top, &head).await;
        GitStanding::At(head)
    }

    pub(crate) async fn refresh_head(&self, thread: &Thread) {
        crate::head::refresh(thread, &self.git, Some(&self.threads)).await;
    }

    /// The title and folder of each thread at work.
    pub(crate) fn at_work(&self) -> Vec<(String, String)> {
        let threads = self.lock();
        let working = threads.values().filter(|served| served.thread.working());
        working.map(|served| (served.thread.title(), served.thread.folder())).collect()
    }

    /// Once a client follows the thread, reads again what is read only for those who do.
    pub(crate) fn opened(&self, id: ThreadId) {
        if let Some(served) = self.lock().get(&id) {
            served.head.read();
            served.pooled_account.read();
        }
    }

    pub(crate) fn rewind(
        &self,
        id: ThreadId,
        message: ItemId,
        files: bool,
    ) -> impl Future<Output = Result<At, String>> + Send + 'static {
        let thread = {
            let threads = self.lock();
            match threads.get(&id) {
                None => Err(no_such_thread(id)),
                Some(_) if files && !restorable(&threads, id) => Err(SHARED_WORKSPACE.to_owned()),
                Some(served) => Ok(served.thread.clone()),
            }
        };
        let using = thread.and_then(|thread| {
            let guard = if files { self.using_worktree(&thread.folder())? } else { None };
            Ok((thread, guard))
        });
        async move {
            let (thread, _using) = using?;
            thread.rewind(message, files).await
        }
    }

    /// Also runs the user's own programs for a thread, such as `gh`.
    pub(crate) fn git(&self) -> &Git {
        &self.git
    }

    pub(crate) fn syncing(&self) -> &Arc<SyncQueue> {
        &self.syncing
    }

    pub(crate) fn projects(&self) -> &Arc<Projects> {
        &self.projects
    }

    pub(crate) fn scratch(&self) -> &Scratch {
        &self.scratch
    }

    pub(crate) fn terminals(&self) -> &ThreadTerminals {
        &self.terminals
    }

    fn serving(&self) -> ThreadServices<'_> {
        ThreadServices {
            standing: self.machines.follow_reachability(),
            threads: &self.threads,
            store: &self.store,
            list: &self.list,
            git: &self.git,
            syncing: &self.syncing,
            natives: &self.natives,
            proxies: &self.proxies,
        }
    }

    pub(crate) fn acting(&self, id: ThreadId) -> Option<ActionContext> {
        let threads = self.lock();
        let served = threads.get(&id)?;
        Some(ActionContext {
            git: self.git.clone(),
            thread: served.thread.clone(),
            heads: served.head.clone(),
            writers: self.writers(),
        })
    }

    pub(crate) fn writers(&self) -> Writers {
        Writers {
            agents: self.agents.clone(),
            remembered: self.remembered.clone(),
            standing: self.machines.follow_reachability(),
        }
    }

    /// A task can finish with other work still running. Check that work here, including side chats, since
    /// ordinary archiving tears down terminals, ends watches and prevents scheduled messages from arriving.
    pub(crate) fn archive_subagents(&self, threads: Vec<ThreadId>) -> At {
        let scheduled = self.schedules.enabled_threads();
        let idle = |thread: &Thread| {
            !scheduled.contains(&thread.id())
                && thread.browser.session().is_none()
                && thread.glance(|t| {
                    t.settled()
                        && t.waiting.is_empty()
                        && t.commands.is_empty()
                        && t.terminals.is_empty()
                        && t.watched().next().is_none()
                }) == Some(true)
        };
        let mut at = At::default();
        for id in threads {
            let Some(thread) = self.thread(id) else { continue };
            if !idle(&thread) {
                continue;
            }
            let chats = self.side_chats_of(id);
            if chats.iter().all(|chat| idle(chat))
                && let Ok(archived) = self.organize_with_chats(&thread, chats, OrganizeAction::Archive)
            {
                at = at.and(archived);
            }
        }
        at
    }

    /// Archiving a thread takes its side chats with it, and an unarchive brings back those its archive took, not one
    /// archived before it.
    pub(crate) fn organize(&self, id: ThreadId, change: OrganizeAction) -> Result<At, String> {
        let thread = self.thread(id).ok_or_else(|| no_such_thread(id))?;
        let _using = if change == OrganizeAction::Unarchive { self.using_worktree(&thread.folder())? } else { None };
        self.organize_with_chats(&thread, self.side_chats_of(id), change)
    }

    fn organize_with_chats(
        &self,
        thread: &Thread,
        chats: Vec<Arc<Thread>>,
        change: OrganizeAction,
    ) -> Result<At, String> {
        let archived = thread.glance(|thread| thread.place.archived).flatten();
        let mut at = self.organize_one(thread, change.clone())?;
        for chat in chats {
            let took = chat.glance(|chat| chat.place.archived).flatten();
            let follows = match &change {
                OrganizeAction::Archive => took.is_none(),
                OrganizeAction::Unarchive => took.zip(archived).is_some_and(|(took, archived)| took >= archived),
                _ => false,
            };
            // One deleted meanwhile, or one whose turn runs, stays as it is.
            if follows && let Ok(organized) = self.organize_one(&chat, change.clone()) {
                at = at.and(organized);
            }
        }
        Ok(at)
    }

    /// Archiving a thread ends each of its terminals, and every history the thread kept goes.
    fn organize_one(&self, thread: &Thread, change: OrganizeAction) -> Result<At, String> {
        let archiving = change == OrganizeAction::Archive;
        let at = thread.organize(change)?;
        let id = thread.id();
        if archiving && self.lock().contains_key(&id) {
            self.terminals.forget_thread(id);
        }
        Ok(at)
    }

    /// Of the threads someone follows, now that a proxy has listed its accounts.
    pub(crate) fn read_pooled_accounts(&self) {
        self.lock().values().for_each(|served| served.pooled_account.read());
    }

    pub(crate) fn read_heads(&self) {
        crate::head::refresh_all(&self.threads, self.git.clone());
    }

    pub(crate) fn using_worktree(&self, folder: &str) -> Result<Option<tokio::sync::OwnedRwLockReadGuard<()>>, String> {
        let owner = self.lock().values().find_map(|served| {
            let worktree = served.origin.worktree.as_ref()?;
            Path::new(folder).starts_with(&worktree.path).then(|| served.worktree_use.clone())
        });
        owner
            .map(|lock| {
                lock.try_read_owned().map_err(|_| "The worktree is being archived. Try again shortly.".to_owned())
            })
            .transpose()
    }

    /// Unlike deletion, archiving leaves children and forks in place. Even a side chat can stay open if it is busy.
    pub(crate) async fn archive_worktree(&self, id: ThreadId) -> Option<ArchiveWorktree> {
        let served = self.served(id)?;
        let worktree = served.origin.worktree?;
        if std::fs::symlink_metadata(&worktree.path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
            return None;
        }
        let Ok(_exclusive) = served.worktree_use.try_write() else { return Some(ArchiveWorktree::InUse) };
        let users: Vec<_> = self
            .lock()
            .values()
            .filter(|other| Path::new(&other.thread.folder()).starts_with(&worktree.path))
            .map(|other| other.thread.clone())
            .collect();
        if users.iter().any(|thread| !thread.idle_in_archive()) {
            return Some(ArchiveWorktree::InUse);
        }
        for thread in users {
            if !self.terminals.end_all_of(thread.id()).await {
                return Some(ArchiveWorktree::InUse);
            }
        }
        Some(self.git.remove_on_archive(&worktree, served.thread.activity().made).await)
    }

    pub(crate) fn removable(&self, id: ThreadId) -> impl Future<Output = Option<RemovableWorktree>> + Send + 'static {
        let (worktree, git) = (self.unshared_worktree(id), self.git.clone());
        async move {
            let folder = worktree?.path;
            let uncommitted = git.uncommitted(Path::new(&folder)).await;
            Some(RemovableWorktree { folder, uncommitted })
        }
    }

    fn unshared_worktree(&self, id: ThreadId) -> Option<Worktree> {
        let threads = self.lock();
        let owner = threads.get(&id)?;
        let worktree = owner.origin.worktree.clone()?;
        let made = owner.thread.activity().made;
        // Those within it work in it too, and are deleted with it.
        let deleted: HashSet<ThreadId> = within(&threads, id).into_iter().chain([id]).collect();
        // Every folder is named with its links resolved, as the daemon made the worktree's.
        let works_in = |served: &ServedThread| Path::new(&served.thread.folder()).starts_with(&worktree.path);
        let shared = threads.iter().any(|(other, served)| !deleted.contains(other) && works_in(served));
        drop(threads);
        (!shared && worktree.original_checkout(made)).then_some(worktree)
    }

    fn side_chats_of(&self, id: ThreadId) -> Vec<Arc<Thread>> {
        let threads = self.lock();
        let beside =
            |served: &&ServedThread| served.thread.glance(|thread| thread.side_chat_of() == Some(id)) == Some(true);
        threads.values().filter(beside).map(|served| served.thread.clone()).collect()
    }

    /// Returns once the thread is gone from disk or, with `remove_worktree`, once its worktree is removed, which Git
    /// does only once nothing of the thread runs. `Some` says why the worktree was not removed. Those within it go with
    /// it: a child deleted after its parent ends a task of a thread already gone, and wakes nothing. Also returns where
    /// those deleted left the list.
    pub(crate) async fn delete(&self, id: ThreadId, remove_worktree: bool) -> Result<(Option<String>, At), String> {
        let mut archives = Archives::default();
        let deleted = self.delete_tree(id, remove_worktree, &mut archives).await?;
        archives.send(&self.machines).await;
        Ok(deleted)
    }

    async fn delete_tree(
        &self,
        id: ThreadId,
        remove_worktree: bool,
        archives: &mut Archives,
    ) -> Result<(Option<String>, At), String> {
        let (worktree, inside) = {
            let threads = self.lock();
            let served = threads.get(&id).ok_or_else(|| no_such_thread(id))?;
            let worktree = served.origin.worktree.clone().filter(|_| remove_worktree);
            (worktree.map(|worktree| (worktree, served.thread.activity().made)), within(&threads, id))
        };
        let (ended, mut at) = self.delete_one(id, archives).await?;
        let mut ending = vec![ended];
        for inside in inside {
            match self.delete_one(inside, archives).await {
                Ok((ended, unlisted)) => {
                    ending.push(ended);
                    at = at.and(unlisted);
                }
                Err(why) => eprintln!("lithiumd: thread {} of deleted thread {} not deleted: {why}", inside.0, id.0),
            }
        }
        let Some((worktree, made)) = worktree else { return Ok((None, at)) };
        // Those within it may work in its folder: nothing any of them started still writes there.
        for ended in ending {
            let _ = ended.await;
        }
        Ok((self.git.remove_worktree(&worktree, made).await.err(), at))
    }

    /// Returns once the thread is gone from disk, with where it left the list. What it returns ends once nothing the
    /// thread started still runs.
    async fn delete_one(&self, id: ThreadId, archives: &mut Archives) -> Result<(JoinHandle<()>, At), String> {
        let thread = self.thread(id).ok_or_else(|| no_such_thread(id))?;
        let at = thread.delete(self.store.clone()).await.map_err(|error| error.to_string())?;
        archives.include(&thread);
        let served = self.lock().remove(&id);
        let at = match self.schedules.forget_thread(id) {
            Some(count) => at.and(At::of(Source::Schedules, count)),
            None => at,
        };
        let forgetting = served.as_ref().map(|served| {
            let repository = served.origin.worktree.as_ref().map(|worktree| worktree.repository.clone());
            (served.checkpoints.clone(), [Some(thread.folder()), repository])
        });
        drop(served);
        // Its terminals, if any run, begin to end, and write no more history.
        self.terminals.forget_thread(id);
        let (terminals, git) = (self.terminals.end_all_of(id), self.git.clone());
        let ending = tokio::spawn(async move {
            tokio::join!(thread.stop(), terminals, git.end_all_of(id));
            if let Some((checkpoints, places)) = forgetting {
                let places: Vec<&Path> = places.iter().flatten().map(Path::new).collect();
                checkpoints.forget_all(&places).await;
            }
        });
        Ok((ending, at))
    }

    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    /// The accounts' limits are asked for only while a client follows the list.
    pub(crate) fn followed(&self) -> bool {
        self.list.followed()
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn follow_work(&self) -> watch::Receiver<usize> {
        self.list.work_count().subscribe()
    }

    pub(crate) fn agents(&self) -> &Agents {
        &self.agents
    }

    pub(crate) fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    /// What a thread of the project that the daemon starts runs on: `agent`, or where none is named the project's
    /// default, the agent last used, or the first offered, each with the model and options last chosen for it.
    pub(crate) fn starts_on(&self, project: Project, agent: Option<String>) -> Result<(String, Selection), String> {
        let agents = self.agents.offered();
        let own = project.defaults.model.filter(|own| agents.contains(&own.agent));
        let implicit = agent.is_none() && own.is_none();
        let agent = match agent {
            Some(agent) if !agents.contains(&agent) => return Err(self.agents.none_named(&agent)),
            Some(agent) => agent,
            None => (own.as_ref().map(|own| own.agent.clone()))
                .or_else(|| self.remembered.last_agent().filter(|last| agents.contains(last)))
                .or_else(|| agents.first().cloned())
                .ok_or("Open Providers in the machine’s settings and enable a provider.")?,
        };
        let started = match own.filter(|own| own.agent == agent) {
            Some(DefaultModel { model, options, .. }) => {
                Selection { model: Some(model), options, ..Selection::default() }
            }
            None => self.remembered.choices().get(&agent).map(RememberedChoice::selection).unwrap_or_default(),
        };
        Ok((if implicit { self.preferred_agent(agent) } else { agent }, started))
    }

    /// The same choice the apps make when a start or new schedule names no agent.
    pub(crate) fn preferred_agent(&self, agent: String) -> String {
        let connections = self.proxies.listed_to(false);
        if connections.is_empty() {
            return agent;
        }
        lithium_protocol::ProxyConnection::preferred_agent(&connections, &self.accounts.listed(&self.agents), agent)
    }

    pub(crate) fn proxies(&self) -> &Arc<Proxies> {
        &self.proxies
    }

    pub(crate) fn remembered(&self) -> &Remembered {
        &self.remembered
    }

    /// A summary may come again unchanged, but never after a later one of its thread's, so a list that takes each as it
    /// comes ends as every thread stands.
    pub(crate) fn list(&self) -> (Vec<ThreadSummary>, ListChanges, Vec<Project>) {
        let threads = self.lock();
        // The summaries and projects are held as the list is followed, so each change is either in what is read or
        // among the changes that follow, never both. A thread being deleted is left out.
        let held: Vec<HeldSummary> = threads.values().filter_map(|served| served.thread.hold_summary()).collect();
        let (projects, changes) = self.projects.listed(|| self.list.subscribe());
        let mut summaries: Vec<ThreadSummary> = held.iter().map(|held| held.summary().clone()).collect();
        drop(held);
        summaries.sort_unstable_by_key(|summary| summary.id.0);
        (summaries, changes, projects)
    }

    pub(crate) fn not_loaded(&self) -> Vec<ThreadNotLoaded> {
        self.not_loaded.clone()
    }

    /// `starts` as [`lithium_protocol::request::Usage`] gives them, or each hour for the catalogue.
    pub(crate) async fn usage(self: &Arc<Self>, starts: Option<Vec<u64>>) -> Result<UsageReport, String> {
        let daemon = self.clone();
        let adding = tokio::task::spawn_blocking(move || {
            loop {
                // Count a thread on exactly one side of a deletion, without holding a thread lock across a disk read.
                let before = daemon.store.removals();
                let mut reporting = starts.clone().map_or_else(Reporting::hourly, Reporting::new);
                daemon.threads().iter().for_each(|thread| thread.add_usage(&mut reporting));
                daemon.store.add_deleted_usage(&mut reporting)?;
                if before == daemon.store.removals() {
                    break Ok::<_, std::io::Error>(reporting.report());
                }
            }
        });
        let added = adding.await.unwrap_or_else(|error| Err(error.into()));
        added.map_err(|error| format!("cannot read what deleted threads used: {error}"))
    }

    /// Not those being deleted.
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

    /// Each thread not archived, newest first, as an agent's `thread_list` tells of it: those of `project`, or of every
    /// project where it names none. `None` where the daemon has no such project.
    pub(crate) fn listed(&self, project: Option<ProjectId>) -> Option<Vec<ListedThread>> {
        if let Some(id) = project {
            self.project(id)?;
        }
        let mut threads = self.threads();
        threads.retain(|thread| project.is_none_or(|project| thread.project() == project));
        Some(threads.iter().rev().filter_map(|thread| thread.listed()).collect())
    }

    pub(crate) fn project(&self, id: ProjectId) -> Option<Project> {
        self.projects.get(id)
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ThreadId, ServedThread>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.threads.lock().expect("the thread table is consistent")
    }

    fn starting(&self) -> MutexGuard<'_, HashMap<SendId, Arc<PendingStart>>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.starting.lock().expect("the starts under way are consistent")
    }
}

async fn relist_as_hosting_changes(projects: Arc<Projects>, mut standing: watch::Receiver<Standing>) {
    let mut hosts = standing.borrow_and_update().access.runs_threads();
    while standing.changed().await.is_ok() {
        let now = standing.borrow_and_update().access.runs_threads();
        if std::mem::replace(&mut hosts, now) != now {
            projects.relist();
        }
    }
}

/// The project a thread's file records, or, for one kept before projects were, its parent's, or its folder's as
/// [`home_of`] finds it, made if none has it.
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
                projects.of_folders([home.as_str()])?.0[0].id
            }
        };
        placed.insert(thread.thread.id, project);
        thread.origin.project = Some(project);
        thread.thread.project = project;
    }
    Ok(())
}

async fn own_folder(scratch: String, first: &str, start: SendId) -> Result<String, String> {
    let (first, now) = (first.to_owned(), i64::try_from(crate::projects::now() / 1000).unwrap_or(i64::MAX));
    let claimed = tokio::task::spawn_blocking(move || scratch::claim(Path::new(&scratch), now, &first, start)).await;
    let cannot = |error: io::Error| format!("the daemon cannot make the thread a folder of its own: {error}");
    let folder = claimed.map_err(io::Error::other).flatten().map_err(cannot)?;
    folder.into_os_string().into_string().map_err(|_| cannot(io::Error::other("its name is not UTF-8")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{Provider, ProviderParts};
    use crate::agent::Agent;
    use crate::agent::Commander;
    use crate::git::tests::git;
    use crate::store::tests::TestDirectory;
    use crate::test_agent::TestAgent;
    use crate::thread::SentMessage;
    use lithium_protocol::{AccountChange, CommandList};
    use lithium_protocol::{Attachment, ChecksStanding, ItemId, ItemKind, ThreadEvent, Verdict, checks_standing};
    use std::collections::BTreeMap;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    fn isolated() -> Git {
        Git::with_settings("/dev/null")
    }

    fn no_terminals() -> Terminals {
        Terminals::with_shell(["/bin/false"])
    }

    fn until(what: &str, holds: &dyn Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !holds() {
            assert!(Instant::now() < deadline, "{what} never came");
            std::thread::yield_now();
        }
    }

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
            agent: None,
            item: ItemId(0),
            text: "First".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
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

    fn testing(
        directory: &TestDirectory,
        made: impl Fn() -> Box<dyn Agent> + Send + Sync + 'static,
    ) -> (Arc<Daemon>, Store, String) {
        let store = Store::open(&directory.0).unwrap();
        let agents = Agents::new().register("test", move |_, _| made());
        let daemon = Arc::new(Daemon::open(store.clone(), agents, isolated(), no_terminals()).unwrap());
        (daemon, store, directory.0.to_str().unwrap().to_owned())
    }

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

    #[test]
    fn threads_kept_before_projects_each_belong_to_the_project_of_their_folder_or_their_parents() {
        let directory = TestDirectory::new();
        let folder = |name: &str| {
            let folder = directory.beside(name);
            std::fs::create_dir_all(&folder).unwrap();
            lithium_protocol::canonical(folder).unwrap().into_os_string().into_string().unwrap()
        };
        let (plain, home, worktree) = (folder("plain"), folder("repository/sub"), folder("worktrees/repository/b"));
        let (library, outer, library_worktree) = (folder("library"), folder("outer"), folder("worktrees/library/c"));
        git(Path::new(&library), &["init", "--quiet"]);
        let identity = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
        git(Path::new(&library), &[&identity[..], &["commit", "--quiet", "--allow-empty", "-m", "First"]].concat());
        git(Path::new(&outer), &["init", "--quiet"]);
        let adding = ["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", &library, "libs/library"];
        git(Path::new(&outer), &adding);
        let repository = Path::new(&home).parent().unwrap().to_str().unwrap();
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
            agent: None,
            attachments: Vec::new(),
            item: ItemId(0),
            text: "Check".to_owned(),
            send_id: None,
            selection: None,
            held: false,
            unattended: false,
            scheduled_task: None,
        };
        let new = NewThread {
            agent: "test".to_owned(),
            folder: format!("{worktree}/sub"),
            origin: Origin::default(),
            send_id: send_id(),
            selection: None,
        };
        store.create_thread(new, Kin::Child(child, from, &first, None)).unwrap();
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

        let home = Some(home);
        let submodule = Some(folder("outer/libs/library"));
        assert_eq!(first, [(1, Some(plain)), (2, home.clone()), (3, home), (4, submodule)]);
        assert_eq!(again, first, "the daemon started again placed the threads otherwise");
    }

    #[test]
    fn a_thread_turned_into_a_project_takes_those_in_its_folder_and_no_other_and_keeps_them_over_a_restart() {
        let directory = TestDirectory::new();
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
            let scratch = runtime.block_on(daemon.scratch().project(daemon.git(), daemon.projects())).unwrap().0.folder;
            let alone = |text: &str| {
                let start = SendId::new().unwrap();
                let thread = runtime.block_on(daemon.start(start, None, &scratch, None, Some(text))).unwrap();
                thread.send(SentMessage::typed(text.to_owned())).unwrap();
                thread
            };
            let (turned, other) = (alone("Sort the photos"), alone("Count the words"));
            let asked = crate::delegation::DelegationRequest {
                task: "Check the dates".to_owned(),
                title: None,
                worktree: false,
                role: None,
                agent: crate::delegation::TaskAgent::Parents,
                model: Default::default(),
                mode: None,
                plan: None,
                request: None,
                values: None,
            };
            let Ok(task) = runtime.block_on(crate::delegation::delegate(&daemon, turned.id(), asked)) else {
                panic!("the task was not delegated")
            };
            let child = daemon.thread(task.child).unwrap();
            let told = || turned.tasks().get(task.id).is_some_and(|task| task.delivered.is_some());
            until("the end of every turn", &|| {
                told() && ![&turned, &child, &other].iter().any(|thread| thread.working())
            });

            runtime.block_on(daemon.project_from_thread(turned.id())).unwrap();

            let project = daemon.project(turned.project()).unwrap();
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

    fn with_providers(directory: &TestDirectory, act: impl FnOnce(&tokio::runtime::Runtime, &Daemon)) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let provider = |name: &str| Provider {
            name: name.to_owned(),
            programs: &[],
            hears_limits: true,
            takes_arguments: true,
            standard_speed: None,
            agent: Arc::new(|_| {
                let commander: Commander = Arc::new(|_| {
                    Box::pin(std::future::ready(CommandList::Listed { commands: Vec::new(), skills: Vec::new() }))
                });
                ProviderParts {
                    constructor: Arc::new(|_, _| Box::new(TestAgent::default())),
                    lister: TestAgent::lister(),
                    commander,
                    asker: None,
                    sign_in: None,
                    changed: None,
                    live: false,
                    writer: None,
                }
            }),
        };
        let agents = Agents::new().provide("claude", provider("Claude")).provide("codex", provider("Codex"));
        let daemon = Daemon::open(Store::open(&directory.0).unwrap(), agents, isolated(), no_terminals()).unwrap();
        act(&runtime, &daemon);
    }

    #[test]
    fn an_upgrade_enables_only_used_providers_and_leaves_credentials_out_of_active_settings() {
        let directory = TestDirectory::new();
        let folder = directory.0.to_str().unwrap();
        let path = directory.state().join("accounts.json");
        with_providers(&directory, |runtime, daemon| {
            let change = |change| daemon.accounts().change(daemon, change).unwrap();
            change(AccountChange::SetProviderEnabled { provider: "claude".into(), enabled: true });
            let (id, _) = change(AccountChange::Add { provider: "claude".into(), name: "Work".into() });
            runtime.block_on(daemon.start(SendId::new().unwrap(), Some(&id), folder, None, None)).unwrap();
        });
        let legacy = br#"{"version":1,"accounts":[
            {"id":"claude","provider":"claude","name":"Claude"},
            {"id":"claude_work","provider":"claude","name":"Work","arguments":"--verbose",
             "variables":[{"name":"ANTHROPIC_API_KEY","value":"old-variable"}]},
            {"id":"codex","provider":"codex","name":"Codex","key":"old-key"}
        ]}"#;
        std::fs::write(&path, legacy).unwrap();
        with_providers(&directory, |_, daemon| {
            let agents = daemon.agents();
            assert_eq!(agents.offered(), ["claude", "claude_work"]);
            assert_eq!(agents.launching("claude_work").unwrap().kept().unwrap().arguments, ["--verbose"]);
            let settings = std::fs::read_to_string(&path).unwrap();
            assert!(!settings.contains("old-variable") && !settings.contains("old-key"));
            #[cfg(unix)]
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::read(path.with_extension("v1.json")).unwrap(), legacy);
        });
    }

    #[test]
    fn disabling_a_provider_survives_restart_and_keeps_its_other_accounts_threads_readable() {
        let directory = TestDirectory::new();
        let folder = directory.0.to_str().unwrap();
        let set = |daemon: &Daemon, enabled| {
            let change = AccountChange::SetProviderEnabled { provider: "claude".into(), enabled };
            daemon.accounts().change(daemon, change).unwrap();
        };
        with_providers(&directory, |runtime, daemon| {
            set(daemon, true);
            let add = AccountChange::Add { provider: "claude".into(), name: "Work".into() };
            let (id, _) = daemon.accounts().change(daemon, add).unwrap();
            let thread = runtime.block_on(daemon.start(SendId::new().unwrap(), Some(&id), folder, None, None)).unwrap();
            set(daemon, false);
            assert!(thread.send(SentMessage::typed("blocked".to_owned())).is_err());
        });
        with_providers(&directory, |_, daemon| {
            let thread = daemon.thread(ThreadId(1)).unwrap();
            assert_eq!(thread.runs_on().0, "claude_work");
            assert!(thread.send(SentMessage::typed("still blocked".to_owned())).is_err());
            set(daemon, true);
            assert!(thread.send(SentMessage::typed("ready".to_owned())).is_ok());
        });
    }

    #[test]
    fn a_located_project_and_its_threads_work_in_its_new_folder_and_stay_there_over_a_restart() {
        let directory = TestDirectory::new();
        let (was, is, other) = (directory.beside("carbon"), directory.beside("graphite"), directory.beside("other"));
        let [was, is, other] = [was, is, other].map(|folder| folder.to_str().unwrap().to_owned());
        std::fs::create_dir_all(&was).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let made_in = Arc::new(Mutex::new(Vec::new()));
        let open = || {
            let made_in = made_in.clone();
            let agents = Agents::new().register("test", move |folder, _| {
                made_in.lock().unwrap().push(folder.to_str().unwrap().to_owned());
                Box::new(TestAgent::new(Duration::ZERO))
            });
            Daemon::open(Store::open(&directory.0).unwrap(), agents, isolated(), no_terminals()).unwrap()
        };
        let placed = |daemon: &Daemon| {
            let (mut threads, _, projects) = daemon.list();
            threads.sort_unstable_by_key(|thread| thread.id.0);
            let threads: Vec<String> = threads.into_iter().map(|thread| thread.folder).collect();
            let mut projects: Vec<_> = projects.into_iter().map(|project| (project.title, project.folder)).collect();
            projects.sort_unstable();
            (threads, projects)
        };
        let first = {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let _entered = runtime.enter();
            let daemon = open();
            let start = |folder: &str| {
                let thread = runtime.block_on(daemon.start(SendId::new().unwrap(), None, folder, None, None)).unwrap();
                thread.send(SentMessage::typed("hello".to_owned())).unwrap();
                thread
            };
            let (moved, also, apart) = (start(&was), start(&was), start(&other));
            until("the end of every turn", &|| ![&moved, &also, &apart].iter().any(|thread| thread.working()));
            std::fs::rename(&was, &is).unwrap();

            runtime.block_on(daemon.locate_project(moved.project(), is.clone())).unwrap();

            moved.send(SentMessage::typed("again".to_owned())).unwrap();
            until("the turn's end", &|| !moved.working());
            let kinds = moved.read(|thread| thread.items.iter().map(|item| item.kind).collect::<Vec<_>>()).unwrap();
            assert_eq!(kinds.last(), Some(&ItemKind::AssistantText), "it was not answered where it works now");
            assert_eq!(made_in.lock().unwrap().last(), Some(&is), "its agent was not made again where it works now");
            placed(&daemon)
        };
        let projects = vec![("graphite".to_owned(), is.clone()), ("other".to_owned(), other.clone())];
        assert_eq!(first, (vec![is.clone(), is, other], projects));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        assert_eq!(placed(&open()), first, "the daemon started again placed them otherwise");
    }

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

    #[test]
    fn a_pull_request_read_shows_only_the_verdicts_that_stand_on_its_head_and_any_failed_check_as_failing() {
        use serde_json::json;
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let (folder, bin) = (directory.beside("folder"), directory.beside("bin"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        git(&folder, &["init", "--quiet"]);
        let review = |login: &str, state: &str, at: &str, commit: &str| {
            json!({"id": at, "body": "", "state": state, "submittedAt": at, "isMinimized": false,
                "author": {"login": login, "__typename": "User"}, "commit": {"oid": commit}})
        };
        let check = |name: &str, end: &str| json!({"__typename": "CheckRun", "name": name, "conclusion": end});
        let pull = json!({
            "url": "https://github.com/owner/repo/pull/7", "state": "OPEN", "title": "Add the greeting",
            "isDraft": false, "headRefName": "work", "baseRefName": "main", "headRefOid": "new", "mergeable": "MERGEABLE",
            "author": {"login": "me"}, "body": "",
            "reviewRequests": {"nodes": [{"requestedReviewer": {"login": "asked"}}]},
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {"nodes": [
                check("build", "SUCCESS"), check("test", "FAILURE"), check("lint", "SKIPPED"),
            ]}}}}]},
            "reviews": {"nodes": [
                review("before", "APPROVED", "2026-01-01T00:00:00Z", "old"),
                review("dismissed", "APPROVED", "2026-01-01T00:00:00Z", "new"),
                review("dismissed", "DISMISSED", "2026-01-02T00:00:00Z", "new"),
                review("Now", "CHANGES_REQUESTED", "2026-01-01T00:00:00Z", "old"),
                review("now", "APPROVED", "2026-01-03T00:00:00Z", "new"),
                review("asked", "COMMENTED", "2026-01-03T00:00:00Z", "new"),
            ]},
            "comments": {"nodes": []}, "reviewThreads": {"nodes": []},
        });
        let answer = json!({"data": {"repository": {"pullRequest": pull}}});
        std::fs::write(bin.join("pull.json"), answer.to_string()).unwrap();
        let gh = "#!/bin/sh\ncase \"$1 $2\" in\n  'api graphql') cat \"$(dirname \"$0\")/pull.json\";;\n  *) exit 1;;\nesac\n";
        lithium_testing::program(&bin, "gh", gh);
        let path = lithium_testing::path_with(&bin);
        let runs = isolated().with_variables(&[("PATH", std::ffi::OsStr::new(&path))]);
        let agents = Agents::new().register("test", |_, _| -> Box<dyn Agent> { Box::new(TestAgent::default()) });
        let daemon = Arc::new(Daemon::open(Store::open(&directory.0).unwrap(), agents, runs, no_terminals()).unwrap());
        let started = daemon.start(SendId::new().unwrap(), None, folder.to_str().unwrap(), None, None);
        let thread = runtime.block_on(started).unwrap().id();

        let folder = daemon.thread(thread).unwrap().folder();
        let read =
            crate::pull_requests::detail(daemon.clone(), folder, "github.com".to_owned(), "owner/repo".to_owned(), 7);
        let (read, _) = runtime.block_on(read).unwrap();

        let stands: BTreeMap<&str, (Option<Verdict>, bool)> = read
            .reviewers
            .iter()
            .map(|reviewer| (reviewer.name.as_str(), (reviewer.verdict, reviewer.stale)))
            .collect();
        let reviewers = [
            ("asked", (None, false)),
            ("before", (Some(Verdict::Approved), true)),
            ("Now", (Some(Verdict::Approved), false)),
        ];
        assert_eq!(stands, BTreeMap::from(reviewers));
        assert_eq!(checks_standing(&read.checks), Some(ChecksStanding::Failing(1)));
    }

    /// A thread missing from the results, or found by words it no longer holds, looks like an answer.
    #[test]
    fn a_search_finds_what_a_thread_says_after_a_rewind_and_after_it_is_unarchived() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let (daemon, _store, folder) = testing(&directory, || Box::new(TestAgent::new(Duration::ZERO)));
        let thread = runtime.block_on(daemon.start(SendId::new().unwrap(), None, &folder, None, None)).unwrap();
        let say = |text: &str| {
            let sent = thread.send(SentMessage::typed(text)).unwrap().unwrap();
            until("the end of the turn", &|| !thread.working());
            sent.message
        };
        let finds = |query: &str| {
            let (_asker, overtaken) = tokio::sync::oneshot::channel();
            let found = crate::search::search(daemon.threads(), Vec::new(), query.to_owned(), overtaken);
            !runtime.block_on(found).unwrap().messages.is_empty()
        };

        say("Opening line\nabout walnuts");
        let second = say("Then about chestnuts");
        assert!(finds("walnuts") && finds("chestnuts"));
        runtime.block_on(daemon.rewind(thread.id(), second, false)).unwrap();
        assert!(finds("walnuts") && !finds("chestnuts"));
        daemon.organize(thread.id(), OrganizeAction::Archive).unwrap();
        assert!(!finds("walnuts"));
        daemon.organize(thread.id(), OrganizeAction::Unarchive).unwrap();
        assert!(finds("walnuts"));
    }
}
