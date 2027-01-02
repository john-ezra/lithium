//! A thread's file is its only copy, and it is only ever appended to, never rewritten. Deleting a thread removes its
//! file and each content file no other thread refers to, and leaves no other trace than what it used, in totals that
//! do not name it. `last-thread` exists so that a
//! deleted thread's id, even the highest, is never given again.

mod content;
mod journal;

pub(crate) use journal::{Journal, RecordFailure, WholeLines};

use crate::search::{self, KeptMessages};
use crate::usage::{self, Reporting, Usage, Used};
use crate::workflows::{Given, HandedIn, RecordedRun, RunEnd, RunLine};
use content::{Content, sync_directory};
use journal::{OnDisk, ThreadFile};
use lithium_protocol::runs::ListedItems;
use lithium_protocol::{
    Attachment, Bytes, ContentHash, DelegatedFrom, ForkedFrom, Home, Item, ItemId, ItemKind, NotLoadedReason,
    ProjectId, Selection, SendId, Thread, ThreadEvent, ThreadId, ThreadNotLoaded, Upload, decode, encode, make_private,
    private_file, private_folder, unfollowed,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{File, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};

const FORMAT: &str = "lithium-thread";

pub(crate) const ACCOUNTS: &str = "accounts.json";
pub(crate) const PROJECTS: &str = "projects.json";
pub(crate) const SCHEDULES: &str = "schedules.json";
const WORKFLOWS: &str = "workflows.json";
pub(crate) const LAST_THREAD: &str = "last-thread";
const LOCK: &str = "lock";

/// Each loader works in memory of its own, not all of which [`return_freed_memory`] can give back, so each one past
/// these costs more memory than the time it saves is worth.
const MAX_LOADERS: usize = 8;

/// Raise it for any change this daemon's readers would misread, including to how the protocol writes a `ThreadEvent`. A
/// member a reader of the same version can do without raises nothing, since readers pass over what they do not know of
/// a line.
pub const VERSION: u32 = 4;

/// The largest integer a JavaScript number holds exactly, so a web client reads every id right, and counting on from it
/// cannot overflow a `u64`.
const MAX_ID: u64 = (1 << 53) - 1;

#[derive(Clone)]
pub struct Store(Arc<Inner>);

struct Inner {
    home: Home,
    threads: PathBuf,
    machines: PathBuf,
    secrets: PathBuf,
    projects: PathBuf,
    accounts: PathBuf,
    proxies: PathBuf,
    remembered: PathBuf,
    linear: PathBuf,
    defaults: PathBuf,
    writer: PathBuf,
    schedules: PathBuf,
    workflows: PathBuf,
    /// File of deleted threads' totals and count of removals during this run.
    used: Mutex<(PathBuf, u64)>,
    content: Content,
    next_thread: AtomicU64,
    last_thread: (PathBuf, Mutex<u64>),
    journals: Mutex<Vec<journal::Shared>>,
    /// Read-locked while the store writes, so that closing waits for those writes and nothing is written after it.
    open: RwLock<bool>,
    /// A closed store keeps it, so that the directory is not given up while what the daemon started is still ending.
    _lock: Lock,
}

struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        // Dropping the file is not enough: the lock belongs to the open file description, which a child being started
        // shares until its exec closes its copy, and until then another daemon is refused the directory.
        let _ = self.0.unlock();
    }
}

pub(crate) struct LoadedThread {
    pub thread: Thread,
    pub next_item: u64,
    /// As [`StoredThread::kept`] says.
    pub kept: HashMap<String, String>,
    pub origin: Origin,
    /// Set when the daemon stopped after handing the message over and before the agent took it up.
    pub handed: Option<ItemId>,
    pub activity: Activity,
    pub usage: Usage,
    /// As [`StoredThread::cut`] says.
    pub cut: Option<RecordedRun>,
    /// As [`StoredThread::stopped`] says.
    pub stopped: HashSet<ItemId>,
    /// As [`StoredThread::given`] says.
    pub given: Option<Given>,
    /// As [`StoredThread::ended_run`] says.
    pub ended_run: Option<(ItemId, RunEnd)>,
    /// As [`StoredThread::rested`] says.
    pub rested: Option<Rested>,
    file: ThreadFile,
}

impl LoadedThread {
    /// For a thread the daemon reads and does not load.
    pub(crate) fn not_loaded(&self, why: NotLoadedReason) -> ThreadNotLoaded {
        ThreadNotLoaded { file: self.file.path.display().to_string(), why }
    }
}

pub(crate) struct StoredThread {
    pub thread: Thread,
    pub next_item: u64,
    /// What each agent the thread has run on last kept, by the agent's name.
    pub kept: HashMap<String, String>,
    pub origin: Origin,
    pub handed: Option<ItemId>,
    pub activity: Activity,
    pub usage: Usage,
    /// The run of a workflow that the daemon stopped in the middle of, which goes on.
    pub cut: Option<RecordedRun>,
    /// The turns that ended only because the daemon stopped, each by the item that opened it.
    pub stopped: HashSet<ItemId>,
    /// The values another workflow gave last with a message. The last are all it takes to keep: that workflow waits for
    /// the run the message begins before it gives more.
    pub given: Option<Given>,
    /// How a workflow's run last ended in the thread, and the item that opened its turn.
    pub ended_run: Option<(ItemId, RunEnd)>,
    /// Its conversation was set aside, as [`Thread::rest`] does, and [`Store::conversation`] reads it back.
    pub rested: Option<Rested>,
    pub journal: Journal,
}

/// What stays in memory of a conversation set aside, so that listing and searching the thread read nothing back.
pub(crate) struct Rested {
    pub listed: ListedItems,
    /// `None` for a thread no search looks at, as its conversation was set aside or since.
    pub messages: Option<KeptMessages>,
}

impl Rested {
    pub(crate) fn of(whole: &Thread) -> Self {
        let messages = search::searches(whole).then(|| KeptMessages::of(whole));
        Self { listed: whole.listed_items(), messages }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Origin {
    pub worktree: Option<Worktree>,
    /// What has changed in the folder is measured from it.
    pub started_at: Option<String>,
    /// None in a thread kept before projects existed.
    pub project: Option<ProjectId>,
    /// A workflow that runs on another machine started it, as its agent. One that a workflow here started is known
    /// by the thread it was delegated from.
    pub for_workflow: bool,
}

pub(crate) struct NewThread {
    pub agent: String,
    pub folder: String,
    pub origin: Origin,
    pub send_id: SendId,
    pub selection: Option<Selection>,
}

/// How a new thread's file begins.
pub(crate) enum Kin<'a> {
    Alone,
    /// The id reserved for it, the thread it was delegated from, and its first event, with the values that go with it
    /// where a workflow gives another any.
    Child(ThreadId, DelegatedFrom, &'a ThreadEvent, Option<Given>),
    /// The thread it was forked from, and the number of its first own item.
    Fork(ForkedFrom, u64),
}

/// Recorded so that the daemon knows what it made and may undo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Worktree {
    pub path: String,
    pub branch: String,
    /// The repository's common Git directory, shared by all its worktrees.
    pub repository: String,
}

#[derive(Debug)]
pub(crate) struct LoadError {
    path: PathBuf,
    refusal: Refusal,
}

impl LoadError {
    pub(crate) fn not_loaded(&self) -> ThreadNotLoaded {
        let why = match self.refusal {
            Refusal::Version(version) if version > VERSION => NotLoadedReason::Newer,
            Refusal::Version(_) => NotLoadedReason::Older,
            Refusal::Other(_) => NotLoadedReason::Unreadable,
        };
        ThreadNotLoaded { file: self.path.display().to_string(), why }
    }
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "not loading {}, which is left as it is: {}", self.path.display(), self.refusal)
    }
}

/// Why a thread file cannot be read. Holds nothing of the conversation.
#[derive(Debug)]
enum Refusal {
    /// The format version its header names.
    Version(u32),
    Other(String),
}

impl From<String> for Refusal {
    fn from(reason: String) -> Self {
        Self::Other(reason)
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Version(version) => write!(
                formatter,
                "it is written in thread format version {version}, and this lithiumd reads only version {VERSION}"
            ),
            Self::Other(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for LoadError {}

#[derive(Serialize, Deserialize)]
struct Header {
    format: String,
    version: u32,
    id: ThreadId,
    agent: String,
    folder: String,
    /// A file kept before this was recorded counts as seen through its last turn to end, so that its history is not
    /// shown as unseen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    visits: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<Worktree>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    send_id: Option<SendId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delegated_from: Option<DelegatedFrom>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    forked_from: Option<ForkedFrom>,
    /// A fork's own items are numbered from it, after those it shows of the thread it was forked from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_item: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    for_workflow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    made: Option<u64>,
}

/// Read first, so that a file of another version is reported as one.
#[derive(Deserialize)]
struct Identity {
    format: String,
    version: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Change {
    Thread(ThreadEvent),
    Kept(AgentSessionState),
    HandedOver(HandedOver),
    Activity(Activity),
    Used(Used),
    Run(RunLine),
}

/// Kept by the agent the thread is on at that line. Only the daemon reads it. Each replaces the one that agent kept
/// before.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename = "agent_kept")]
pub(crate) struct AgentSessionState {
    pub kept: String,
}

/// Recorded before the agent is given the message, so that a daemon that stops before the agent takes it up never gives
/// it again. Only the daemon reads it.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename = "handed_over")]
pub(crate) struct HandedOver {
    pub message: ItemId,
    /// Written again of a turn that ended only because the daemon stopped, by the item that opened it. It is a field of
    /// this line, since a daemon before it was kept cannot read a file with a line it does not know.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
}

/// A line of the thread's file, written at each message sent, so that the last one stands. Only the daemon reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Activity {
    /// Checked as the line is read, which a tag on the struct would not be, so that a line of an unknown kind does not
    /// read as this one.
    #[serde(rename = "type")]
    kind: ActivityLine,
    /// Milliseconds since the Unix epoch by the daemon's clock, as is `resumed`. The file's header holds it, not this
    /// line.
    #[serde(skip)]
    pub made: Option<u64>,
    /// Set by the user, an agent, or a scheduled task, never by the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed: Option<u64>,
    /// When the user last sent it a message. A line written as someone else sends one holds what
    /// [`Self::sent_or_made`] gave before it, so that the thread counts from then still. Absent from a line written
    /// before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum ActivityLine {
    #[default]
    #[serde(rename = "settling")]
    Settling,
}

impl Activity {
    /// `None` for a thread whose file keeps neither.
    pub(crate) fn latest(self) -> Option<u64> {
        self.made.max(self.resumed)
    }

    /// When the thread started or the user last sent it a message, whichever is later. A thread whose file does not
    /// keep when the user last sent counts from whoever last did.
    pub(crate) fn sent_or_made(self) -> Option<u64> {
        self.made.max(self.sent.or(self.resumed))
    }

    /// `unattended` as [`lithium_protocol::WaitingMessage::unattended`] says.
    pub(crate) fn resumed_at(self, at: u64, unattended: bool) -> Self {
        Self { resumed: Some(at), sent: if unattended { self.sent_or_made() } else { Some(at) }, ..self }
    }
}

impl Store {
    /// The state directory is made private to this user whether it is new or not. While the store is open no other may
    /// open the same home; trying is a `WouldBlock` error.
    pub fn open(home: &Path) -> io::Result<Self> {
        let home = Home::at(home);
        let directory = &home.userdata();
        std::fs::create_dir_all(home.worktrees())?;
        private_folder().recursive(true).create(directory)?;
        make_private(directory)?;
        let lock = private_file()
            .create(true)
            .truncate(false)
            .write(true)
            .open(directory.join(LOCK))
            .map_err(|error| io::Error::new(error.kind(), format!("lock in it cannot be opened: {error}")))?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("another lithiumd is using the state in {}", directory.display()),
            ),
            TryLockError::Error(error) => error,
        })?;
        let lock = Lock(lock);
        let threads = private_directory(directory, "threads")?;
        let content = private_directory(directory, "content")?;
        let machines = private_directory(directory, "machines")?;
        let secrets = directory.join("secrets");
        let projects = directory.join(PROJECTS);
        let accounts = directory.join(ACCOUNTS);
        let proxies = directory.join("proxies.json");
        let (last_thread, remembered) = (directory.join(LAST_THREAD), directory.join("remembered"));
        let linear = directory.join("linear.json");
        let defaults = directory.join("defaults.json");
        let writer = directory.join("writer.json");
        let schedules = directory.join(SCHEDULES);
        let workflows = directory.join(WORKFLOWS);
        let used = directory.join("usage.json");
        // Left by a daemon that died as it wrote one of them.
        let _ = std::fs::remove_file(incoming(&projects));
        let _ = std::fs::remove_file(incoming(&accounts));
        let _ = std::fs::remove_file(incoming(&proxies));
        let _ = std::fs::remove_file(incoming(&schedules));
        let _ = std::fs::remove_file(incoming(&workflows));
        let _ = std::fs::remove_file(incoming(&used));
        let _ = std::fs::remove_file(incoming(&last_thread));
        let _ = std::fs::remove_file(incoming(&remembered));
        let _ = std::fs::remove_file(incoming(&linear));
        let _ = std::fs::remove_file(incoming(&defaults));
        let _ = std::fs::remove_file(incoming(&writer));
        let written = read_last_thread(&last_thread)?;
        let highest = thread_ids(&threads)?.into_iter().rev().find(|id| id.0 <= MAX_ID).map_or(0, |id| id.0);
        let next_thread = highest.max(written) + 1;
        let content = Content::open(content)?;
        Ok(Self(Arc::new(Inner {
            home,
            threads,
            machines,
            secrets,
            projects,
            accounts,
            proxies,
            remembered,
            linear,
            defaults,
            writer,
            schedules,
            workflows,
            used: Mutex::new((used, 0)),
            content,
            next_thread: AtomicU64::new(next_thread),
            last_thread: (last_thread, Mutex::new(written)),
            journals: Mutex::new(Vec::new()),
            open: RwLock::new(true),
            _lock: lock,
        })))
    }

    /// Another daemon may open the directory only once every clone of the store is gone. Returns whether the disk has
    /// every change the store recorded.
    pub fn close(&self) -> bool {
        let mut open = self.0.open.write().expect("the store's state is consistent");
        let journals = std::mem::take(&mut *self.0.journals.lock().expect("the list of journals is consistent"));
        let saved = journals.iter().fold(true, |saved, journal| journal.save() & saved);
        *open = false;
        saved
    }

    fn writing(&self) -> io::Result<RwLockReadGuard<'_, bool>> {
        let open = self.0.open.read().expect("the store's state is consistent");
        if *open { Ok(open) } else { Err(io::Error::other("the state has closed")) }
    }

    /// Must be called before any thread is deleted, since it ends by removing content no thread file refers to. A file
    /// this daemon cannot load, as one of a later version, still keeps what it refers to, and one it cannot read keeps
    /// all content. Each thread comes in the order of its id, with its conversation set aside where nothing works in
    /// it, so that each worker holds no more than one whole at a time. Blocks on the disk.
    pub(crate) fn load_threads(&self, mut each: impl FnMut(Result<LoadedThread, LoadError>)) -> io::Result<()> {
        let ids = thread_ids(&self.0.threads)?;
        let load = |id| {
            let path = self.thread_path(id);
            let read = self.read(&path);
            // A crash during creation can leave the empty reservation and its unfinished replacement.
            if read.as_ref().is_ok_and(Vec::is_empty) && incoming(&path).is_file() {
                let _ = std::fs::remove_file(incoming(&path));
                let _ = std::fs::remove_file(&path);
                return None;
            }
            let mentions = read.as_deref().ok().map(content::mentions);
            let loaded = match read {
                Ok(bytes) => Self::loaded(id, path, bytes),
                Err(error) => Err(LoadError { path, refusal: error.to_string().into() }),
            };
            let loaded = loaded.map(|mut loaded| {
                loaded.rested = loaded.thread.rest(Rested::of);
                loaded
            });
            Some((id, mentions, loaded))
        };
        let next = AtomicUsize::new(0);
        let work = || {
            let taken = std::iter::from_fn(|| ids.get(next.fetch_add(1, Ordering::Relaxed)));
            taken.filter_map(|id| load(*id)).collect::<Vec<_>>()
        };
        let workers = std::thread::available_parallelism().map_or(1, usize::from).min(MAX_LOADERS);
        let mut threads = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
            workers.into_iter().flat_map(|worker| worker.join().expect("a loader panicked")).collect::<Vec<_>>()
        });
        threads.sort_unstable_by_key(|(id, ..)| id.0);
        for (id, mentions, loaded) in threads {
            self.0.content.note(id, mentions);
            each(loaded);
        }
        if let Err(error) = self.sweep() {
            eprintln!("lithiumd: cannot remove the stored content no thread refers to: {error}");
        }
        return_freed_memory();
        Ok(())
    }

    pub(crate) fn machines(&self) -> &Path {
        &self.0.machines
    }

    pub(crate) fn secrets(&self) -> &Path {
        &self.0.secrets
    }

    pub(crate) fn projects(&self) -> &Path {
        &self.0.projects
    }

    pub(crate) fn accounts(&self) -> &Path {
        &self.0.accounts
    }

    pub(crate) fn proxies(&self) -> &Path {
        &self.0.proxies
    }

    pub(crate) fn remembered(&self) -> &Path {
        &self.0.remembered
    }

    pub(crate) fn linear(&self) -> &Path {
        &self.0.linear
    }

    pub(crate) fn defaults(&self) -> &Path {
        &self.0.defaults
    }

    pub(crate) fn writer(&self) -> &Path {
        &self.0.writer
    }

    pub(crate) fn schedules(&self) -> &Path {
        &self.0.schedules
    }

    pub(crate) fn workflows(&self) -> &Path {
        &self.0.workflows
    }

    pub(crate) fn home(&self) -> &Home {
        &self.0.home
    }

    #[cfg(test)]
    pub(crate) fn create(
        &self,
        agent: &str,
        folder: &str,
        origin: &Origin,
        send_id: SendId,
    ) -> io::Result<StoredThread> {
        let new = NewThread {
            agent: agent.to_owned(),
            folder: folder.to_owned(),
            origin: origin.clone(),
            send_id,
            selection: None,
        };
        self.create_thread(new, Kin::Alone)
    }

    pub(crate) fn reserve(&self) -> io::Result<ThreadId> {
        self.next_id()
    }

    pub(crate) fn create_thread(&self, new: NewThread, kin: Kin<'_>) -> io::Result<StoredThread> {
        let open = self.writing()?;
        if let Kin::Child(id, ..) = &kin {
            return self.make(&open, *id, &new, &kin);
        }
        loop {
            match self.make(&open, self.next_id()?, &new, &kin) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                made => return made,
            }
        }
    }

    fn next_id(&self) -> io::Result<ThreadId> {
        let given = self
            .0
            .next_thread
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| (next <= MAX_ID).then_some(next + 1));
        Ok(ThreadId(given.map_err(|_| io::Error::other(format!("every thread id up to {MAX_ID} is taken")))?))
    }

    fn make(
        &self,
        open: &RwLockReadGuard<'_, bool>,
        id: ThreadId,
        new: &NewThread,
        kin: &Kin<'_>,
    ) -> io::Result<StoredThread> {
        let NewThread { agent, folder, origin, send_id, selection } = new;
        let (delegated_from, first, given, forked_from, first_item) = match kin {
            Kin::Alone => (None, None, None, None, None),
            Kin::Child(_, from, first, given) => (Some(from.clone()), Some(*first), given.clone(), None, None),
            Kin::Fork(from, first_item) => (None, None, None, Some(from.clone()), Some(*first_item)),
        };
        let header = Header {
            format: FORMAT.to_owned(),
            version: VERSION,
            id,
            agent: agent.to_owned(),
            folder: folder.to_owned(),
            visits: true,
            worktree: origin.worktree.clone(),
            started_at: origin.started_at.clone(),
            send_id: Some(*send_id),
            delegated_from: delegated_from.clone(),
            forked_from: forked_from.clone(),
            first_item,
            project: origin.project,
            for_workflow: origin.for_workflow,
            made: Some(crate::projects::now()),
        };
        let activity = Activity { made: header.made, ..Activity::default() };
        let selected = selection.clone().map(|selection| ThreadEvent::Selected { selection });
        let initial = selected.iter().chain(first);
        let mut lines = encode(&header);
        for event in initial.clone() {
            lines.extend(encode(&Change::Thread(event.clone())));
        }
        if let Some(given) = &given {
            lines.extend(encode(&Change::Run(RunLine::Given(given.clone()))));
        }
        // Reserve the id exclusively. Publish the header and its initial events together, since replay after
        // a crash would accept a complete header with a torn selection as a thread on Full access.
        let path = self.thread_path(id);
        private_file().write(true).create_new(true).open(&path)?;
        if let Err(error) = replace(&path, &lines) {
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        let whole = lines.len() as u64;
        let file = ThreadFile { path, target: Arc::new(OnDisk), length: whole, whole };
        self.0.content.begin(id);
        let mut thread = Thread {
            started_by: Some(*send_id),
            worktree: origin.worktree.is_some(),
            delegated_from,
            forked_from,
            project: origin.project.unwrap_or_default(),
            ..Thread::new(id, agent, folder)
        };
        for event in initial {
            thread.apply(event);
        }
        Ok(StoredThread {
            thread,
            next_item: first_item.unwrap_or(u64::from(first.is_some())),
            kept: HashMap::new(),
            origin: origin.clone(),
            handed: None,
            activity,
            usage: Usage::default(),
            cut: None,
            stopped: HashSet::new(),
            given,
            ended_run: None,
            rested: None,
            journal: self.journal(open, file),
        })
    }

    #[cfg(test)]
    pub(crate) fn load(&self, id: ThreadId) -> Result<LoadedThread, LoadError> {
        let path = self.thread_path(id);
        match self.read(&path) {
            Ok(bytes) => Self::loaded(id, path, bytes),
            Err(error) => Err(LoadError { path, refusal: error.to_string().into() }),
        }
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let _open = self.writing()?;
        std::fs::read(path)
    }

    /// A last line cut short by a crash is passed over, and cut away once the thread records a change.
    fn loaded(id: ThreadId, path: PathBuf, contents: Vec<u8>) -> Result<LoadedThread, LoadError> {
        let refuse = |refusal: Refusal| LoadError { path: path.clone(), refusal };
        if id.0 > MAX_ID {
            return Err(refuse(format!("its id is above the largest a thread may have, {MAX_ID}").into()));
        }
        let ReplayedThread {
            thread,
            next_item,
            kept,
            origin,
            handed,
            activity,
            usage,
            cut,
            stopped,
            given,
            ended_run,
            whole,
            ..
        } = replay(id, &contents).map_err(refuse)?;
        let (length, whole) = (contents.len() as u64, whole as u64);
        let file = ThreadFile { path, target: Arc::new(OnDisk), length, whole };
        Ok(LoadedThread {
            thread,
            next_item,
            kept,
            origin,
            handed,
            activity,
            usage,
            cut,
            stopped,
            given,
            ended_run,
            rested: None,
            file,
        })
    }

    /// The items of a thread whose conversation was set aside, read back from its file. The error, which holds
    /// nothing of the conversation, says why they could not be. Blocks on the disk.
    pub(crate) fn conversation(id: ThreadId, lines: &WholeLines) -> Result<Vec<Item>, String> {
        let lines = lines.read().map_err(|error| error.to_string())?;
        replay(id, &lines).map(|replayed| replayed.thread.items).map_err(|refusal| refusal.to_string())
    }

    /// The run of the last turn to end, where it failed. Blocks on the disk.
    pub(crate) fn failed_run(id: ThreadId, lines: &WholeLines) -> Result<Option<RecordedRun>, String> {
        let lines = lines.read().map_err(|error| error.to_string())?;
        replay(id, &lines).map(|replayed| replayed.failed).map_err(|refusal| refusal.to_string())
    }

    pub(crate) fn resume(&self, loaded: LoadedThread) -> StoredThread {
        let LoadedThread {
            thread,
            next_item,
            kept,
            origin,
            handed,
            activity,
            usage,
            cut,
            stopped,
            given,
            ended_run,
            rested,
            file,
        } = loaded;
        let open = self.0.open.read().expect("the store's state is consistent");
        if file.length > file.whole && *open {
            eprintln!("lithiumd: {} ends in a line cut short, which is dropped", file.path.display());
        }
        let journal = self.journal(&open, file);
        StoredThread {
            thread,
            next_item,
            kept,
            origin,
            handed,
            activity,
            usage,
            cut,
            stopped,
            given,
            ended_run,
            rested,
            journal,
        }
    }

    /// Only a thread the store has made or loaded, and not deleted, keeps content. Blocks on the disk.
    pub(crate) fn keep(&self, thread: ThreadId, media_type: &str, bytes: Vec<u8>) -> io::Result<Attachment> {
        let _open = self.writing()?;
        self.0.content.keep(thread, media_type, bytes)
    }

    /// Kept in a file however small, since the agent is pointed to it. Blocks on the disk.
    pub(crate) fn keep_upload(&self, thread: ThreadId, upload: Upload) -> io::Result<Attachment> {
        let _open = self.writing()?;
        self.0.content.keep_upload(thread, upload)
    }

    /// Whether the file, which a message of the thread gives `name` and which is to follow it as
    /// [`lithium_protocol::Following`] says, is kept already. Blocks on the disk.
    pub(crate) fn refer(&self, thread: ThreadId, sha256: ContentHash, name: &str) -> io::Result<bool> {
        let _open = self.writing()?;
        self.0.content.refer(thread, sha256, name)
    }

    /// A file that followed its message, whole, under each of the `names` the thread's messages gave it. Blocks on the
    /// disk.
    pub(crate) fn keep_followed(
        &self,
        thread: ThreadId,
        sha256: ContentHash,
        names: &[String],
        bytes: &[u8],
    ) -> io::Result<()> {
        let _open = self.writing()?;
        self.0.content.keep_followed(thread, sha256, names, bytes)
    }

    /// Ends once every file among `attachments` is kept, as one that follows its message is once all of it has come,
    /// which is never where nobody sends it.
    pub(crate) fn arrived(&self, attachments: &[Attachment]) -> impl Future<Output = ()> + Send + 'static {
        let paths: Vec<PathBuf> = attachments.iter().filter_map(|attachment| self.path_of(attachment)).collect();
        // Not the store itself, which another daemon may open only once every clone of it is gone.
        let mut followed = self.0.content.followed();
        async move {
            loop {
                // Seen before the files are looked for, so that one kept meanwhile is looked for again.
                followed.borrow_and_update();
                if paths.iter().all(|path| path.exists()) || followed.changed().await.is_err() {
                    return;
                }
            }
        }
    }

    /// Where the file is kept, or will be once it has followed its message.
    pub(crate) fn path_of(&self, attachment: &Attachment) -> Option<PathBuf> {
        self.0.content.path(attachment)
    }

    /// What it keeps of `hash`, once it has come where a message names it and it is yet to follow. The error is for
    /// the user.
    pub(crate) fn content_of(&self, hash: ContentHash) -> impl Future<Output = Result<Bytes, String>> + Send + 'static {
        // Not the store itself while it waits, since another daemon may open the directory only once every clone of
        // the store is gone.
        let (store, mut followed) = (Arc::downgrade(&self.0), self.0.content.followed());
        async move {
            let unkept = || "it is no longer kept".to_owned();
            loop {
                let store = store.upgrade().map(Store).ok_or_else(unkept)?;
                // Both before the read, so that a file kept during it is read again.
                followed.borrow_and_update();
                let awaited = store.0.content.awaits(&hash);
                match tokio::task::spawn_blocking(move || store.kept(&hash)).await {
                    Ok(Ok(bytes)) => return Ok(Bytes(bytes)),
                    Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
                        if !awaited || followed.changed().await.is_err() {
                            return Err(unkept());
                        }
                    }
                    Ok(Err(error)) => return Err(format!("the daemon could not read it: {error}")),
                    Err(_) => return Err("the daemon failed in reading it".to_owned()),
                }
            }
        }
    }

    /// Blocks on the disk.
    pub(crate) fn kept(&self, hash: &ContentHash) -> io::Result<Vec<u8>> {
        let _open = self.writing()?;
        self.0.content.read(hash)
    }

    /// Blocks on the disk.
    fn sweep(&self) -> io::Result<()> {
        let _open = self.writing()?;
        self.0.content.sweep()
    }

    /// The id is written as given first, so that no thread is given it again. A crash before the file's removal is on
    /// disk leaves the thread whole; one after leaves at most content no thread refers to, which the next daemon's
    /// [`Self::sweep`] removes. What the thread used joins the totals once it is gone, when a full disk has room again.
    /// Blocks on the disk.
    pub(crate) fn delete(&self, id: ThreadId, journal: &Journal, usage: &mut Usage) -> io::Result<()> {
        let _open = self.writing()?;
        self.write_last_thread()?;
        journal.remove()?;
        self.0.journals.lock().expect("the list of journals is consistent").retain(|shared| !shared.is(journal));
        if let Err(error) = sync_directory(&self.0.threads) {
            eprintln!("lithiumd: cannot sync a thread's removal to disk: {error}");
        }
        self.0.content.forget(id);
        let mut used = self.0.used.lock().expect("the totals are consistent");
        used.1 += 1;
        if let Err(error) = usage::keep(&used.0, std::mem::take(usage)) {
            eprintln!("lithiumd: cannot keep what a deleted thread used in {}: {error}", used.0.display());
        }
        Ok(())
    }

    /// Blocks on the disk.
    pub(crate) fn add_deleted_usage(&self, reporting: &mut Reporting) -> io::Result<()> {
        reporting.add_deleted(&self.0.used.lock().expect("the totals are consistent").0)
    }

    pub(crate) fn removals(&self) -> u64 {
        self.0.used.lock().expect("the totals are consistent").1
    }

    fn write_last_thread(&self) -> io::Result<()> {
        let (path, written) = &self.0.last_thread;
        let mut written = written.lock().expect("the last thread's id is consistent");
        let last = self.0.next_thread.load(Ordering::Relaxed) - 1;
        if last <= *written {
            return Ok(());
        }
        replace(path, format!("{last}\n").as_bytes())?;
        *written = last;
        Ok(())
    }

    fn thread_path(&self, id: ThreadId) -> PathBuf {
        self.0.threads.join(format!("{}.jsonl", id.0))
    }

    fn journal(&self, open: &RwLockReadGuard<'_, bool>, file: ThreadFile) -> Journal {
        let (journal, shared) = Journal::new(file);
        if **open {
            self.0.journals.lock().expect("the list of journals is consistent").push(shared);
        } else {
            shared.end();
        }
        journal
    }
}

pub(crate) fn incoming(path: &Path) -> PathBuf {
    path.with_extension("incoming")
}

/// `path` never names less than all of `bytes`, even across a power cut.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let incoming = incoming(path);
    let write = || {
        let mut file = unfollowed(&mut private_file()).write(true).create(true).truncate(true).open(&incoming)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&incoming, path)?;
        sync_directory(path.parent().expect("a file replaced is in a directory"))
    };
    let written = write();
    if written.is_err() {
        let _ = std::fs::remove_file(&incoming);
    }
    written
}

/// A lock file remains after shutdown. Only the exclusive lock held by an open store counts.
pub(crate) fn in_use(home: &Home) -> io::Result<bool> {
    let file = match File::open(home.userdata().join(LOCK)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    match file.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// Anything else unreadable is refused, since a guess could give a deleted thread's id to another.
pub(crate) fn read_last_thread(path: &Path) -> io::Result<u64> {
    let why = match std::fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Ok(bytes) => match std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| text.strip_suffix('\n'))
            .and_then(|id| id.parse::<u64>().ok())
            .filter(|id| *id <= MAX_ID)
        {
            Some(id) => return Ok(id),
            None => "it holds no thread id".to_owned(),
        },
        Err(error) => error.to_string(),
    };
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "{} holds the highest id a thread has been given, which no thread may be given again, and cannot be \
             read ({why}): put back the highest id a thread in this state has had, or any higher, alone on its line",
            path.display()
        ),
    ))
}

fn private_directory(directory: &Path, name: &str) -> io::Result<PathBuf> {
    let path = directory.join(name);
    match private_folder().create(&path) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(path),
    }
}

/// Only the id as it is written, as `12.jsonl` and never `012.jsonl`, so that no two files claim one thread.
fn thread_id(name: &std::ffi::OsStr) -> Option<ThreadId> {
    let stem = name.to_str()?.strip_suffix(".jsonl")?;
    stem.parse::<u64>().ok().filter(|id| id.to_string() == stem).map(ThreadId)
}

/// For a tool that follows a thread the daemon is writing; a last line the daemon has yet to finish is passed over.
pub fn read_thread(id: ThreadId, contents: &[u8]) -> Result<Thread, String> {
    replay(id, contents).map(|replayed| replayed.thread).map_err(|refusal| refusal.to_string())
}

struct ReplayedThread {
    thread: Thread,
    /// Counts items rewound since, so that no id is given again.
    next_item: u64,
    kept: HashMap<String, String>,
    origin: Origin,
    handed: Option<ItemId>,
    activity: Activity,
    usage: Usage,
    cut: Option<RecordedRun>,
    /// The run of the last turn to end, where it failed.
    failed: Option<RecordedRun>,
    stopped: HashSet<ItemId>,
    given: Option<Given>,
    ended_run: Option<(ItemId, RunEnd)>,
    whole: usize,
}

fn replay(id: ThreadId, contents: &[u8]) -> Result<ReplayedThread, Refusal> {
    let whole = contents.iter().rposition(|byte| *byte == b'\n').map_or(0, |end| end + 1);
    let text = std::str::from_utf8(&contents[..whole]).map_err(|_| "it is not UTF-8 text".to_owned())?;
    let mut lines = text.lines();

    let first = lines.next().ok_or_else(|| "it has no header".to_owned())?;
    let identity: Identity = decode(first).map_err(|error| format!("its header, line 1, is {error}"))?;
    if identity.format != FORMAT {
        return Err("its header, line 1, names a format other than a Lithium thread's".to_owned().into());
    }
    if identity.version != VERSION {
        return Err(Refusal::Version(identity.version));
    }
    let header: Header = decode(first).map_err(|error| format!("its header, line 1, is {error}"))?;
    if header.id != id {
        return Err(format!("its header names thread {}", header.id.0).into());
    }

    let origin = Origin {
        worktree: header.worktree,
        started_at: header.started_at,
        project: header.project,
        for_workflow: header.for_workflow,
    };
    let worktree = origin.worktree.is_some();
    let (started_by, delegated_from, forked_from) = (header.send_id, header.delegated_from, header.forked_from);
    let project = origin.project.unwrap_or_default();
    let mut thread = Thread {
        started_by,
        worktree,
        delegated_from,
        forked_from,
        project,
        ..Thread::new(id, header.agent, header.folder)
    };
    let (mut kept, mut handed, mut visited) = (HashMap::new(), None, header.visits);
    let mut next_item = header.first_item.unwrap_or(0);
    let mut activity = Activity { made: header.made, ..Activity::default() };
    let mut usage = Usage::default();
    // Of the turn that runs, or whose message is about to open it.
    let mut run: Option<RecordedRun> = None;
    let mut failed: Option<RecordedRun> = None;
    let mut stopped = HashSet::new();
    let (mut given, mut ended_run) = (None, None);
    for (number, line) in (2..).zip(lines) {
        let change: Change = decode(line).map_err(|error| format!("line {number} is {error}"))?;
        match change {
            Change::Thread(
                ThreadEvent::ItemStarted { item, .. }
                | ThreadEvent::Asked { item, .. }
                | ThreadEvent::Questioned { item, .. }
                | ThreadEvent::Woke { item, .. }
                | ThreadEvent::MessageWaiting { item, .. }
                | ThreadEvent::WakeWaiting { item, .. }
                | ThreadEvent::Cleared { item, .. }
                | ThreadEvent::Switched { item, .. },
            ) if item.0 > MAX_ID => {
                return Err(format!(
                    "line {number} starts item {}, above the largest id an item may have, {MAX_ID}",
                    item.0
                )
                .into());
            }
            Change::Thread(
                ref event @ (ThreadEvent::ItemStarted { item, .. }
                | ThreadEvent::Asked { item, .. }
                | ThreadEvent::Questioned { item, .. }
                | ThreadEvent::Woke { item, .. }
                | ThreadEvent::MessageWaiting { item, .. }
                | ThreadEvent::WakeWaiting { item, .. }
                | ThreadEvent::Cleared { item, .. }
                | ThreadEvent::Switched { item, .. }),
            ) => {
                next_item = next_item.max(item.0 + 1);
                // What the agent kept before is of the conversation a clear ended.
                if let ThreadEvent::Cleared { .. } = event {
                    kept.clear();
                }
                thread.apply(event);
            }
            Change::Thread(event) => {
                visited |= matches!(event, ThreadEvent::Seen { .. });
                if let ThreadEvent::TurnCompleted { .. } = event {
                    let fails = thread.items.last().is_some_and(|last| last.kind == ItemKind::Failure);
                    failed = run.take().filter(|_| fails);
                }
                thread.apply(&event);
            }
            Change::Kept(AgentSessionState { kept: value }) => drop(kept.insert(thread.agent.clone(), value)),
            Change::HandedOver(HandedOver { message, stopped: false }) => handed = Some(message),
            Change::HandedOver(HandedOver { message, stopped: true }) => drop(stopped.insert(message)),
            Change::Activity(held) => activity = Activity { made: activity.made, ..held },
            Change::Used(used) => usage.add(used),
            Change::Run(RunLine::Given(last)) => given = Some(last),
            Change::Run(RunLine::Begun(begun)) => run = Some(RecordedRun::new(begun)),
            Change::Run(RunLine::Resumed(resumed)) => {
                run.clone_from(&failed);
                if let (Some(run), Some(turn)) = (&mut run, thread.ended) {
                    run.resume(resumed, turn);
                }
            }
            Change::Run(RunLine::Answered(answered)) => {
                if let Some(run) = &mut run {
                    run.answers.push(answered);
                }
            }
            Change::Run(RunLine::HandedIn(HandedIn { at, attempt, answer })) => {
                if let Some(run) = &mut run {
                    run.handed_in.insert((at, attempt), answer);
                }
            }
            Change::Run(RunLine::Ended(ended)) => ended_run = thread.running_turn.map(|turn| (turn, ended)),
        }
    }
    if !visited {
        thread.seen = thread.ended;
    }
    thread.usage = usage.by_model();
    // A run about to begin has done nothing yet, so its message is given again as one never handed over.
    let handed = handed.filter(|handed| run.is_none() && thread.waiting.iter().any(|message| message.id == *handed));
    let cut = run.filter(|_| thread.running_turn.is_some());
    Ok(ReplayedThread {
        thread,
        next_item,
        kept,
        origin,
        handed,
        activity,
        usage,
        cut,
        failed,
        stopped,
        given,
        ended_run,
        whole,
    })
}

/// Gives back to the system what the loaders freed. glibc keeps what a thread frees in that thread's own arena, and the
/// loaders have ended, so most of it would otherwise stay with the daemon, unused, for as long as it runs.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn return_freed_memory() {
    // SAFETY: malloc_trim only gives free memory back to the system, and may be called at any time.
    unsafe { libc::malloc_trim(0) };
}

/// No other C library Lithium is built with has the call.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn return_freed_memory() {}

fn thread_ids(threads: &Path) -> io::Result<Vec<ThreadId>> {
    let mut ids = Vec::new();
    for entry in std::fs::read_dir(threads)? {
        ids.extend(thread_id(&entry?.file_name()));
    }
    ids.sort_unstable_by_key(|id| id.0);
    Ok(ids)
}

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) use super::journal::tests::{Fault, Faults, failing_thread};
    use super::*;
    use lithium_protocol::{ItemData, ItemState, TurnEnd};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use lithium_testing::TestFolder;

    /// Kept short so that a socket may be bound at any path inside.
    const LONGEST_INSIDE: usize = 32;

    pub(crate) struct TestDirectory(pub PathBuf, TestFolder);

    impl TestDirectory {
        pub(crate) fn new() -> Self {
            let own = TestFolder::new("lithiumd-store-test", LONGEST_INSIDE);
            Self(own.path().join("lithium"), own)
        }

        pub(crate) fn state(&self) -> PathBuf {
            Home::at(&self.0).userdata()
        }

        pub(crate) fn beside(&self, name: &str) -> PathBuf {
            self.1.path().join(name)
        }

        pub(crate) fn thread_file(&self, id: u64) -> PathBuf {
            self.state().join(format!("threads/{id}.jsonl"))
        }

        pub(crate) fn changes(&self, id: u64) -> Vec<String> {
            let text = std::fs::read_to_string(self.thread_file(id)).unwrap();
            text.lines().skip(1).map(str::to_owned).collect()
        }
    }

    pub(crate) fn started(directory: &TestDirectory) -> Store {
        let store = Store::open(&directory.0).unwrap();
        store.load_threads(drop).unwrap();
        store
    }

    pub(super) fn header(id: u64, version: u32) -> String {
        format!(
            "{{\"format\":\"lithium-thread\",\"version\":{version},\"id\":{id},\"agent\":\"test\",\"folder\":\"/\",\"visits\":true}}\n"
        )
    }

    fn one_exchange() -> (String, Thread) {
        let lines = [
            r#"{"type":"message_waiting","item":0,"text":"Hi"}"#,
            r#"{"type":"turn_started","message":0,"at":1764547200000}"#,
            r#"{"type":"item_started","item":1,"kind":"assistant_text","text":"","at":1764547201500}"#,
            r#"{"type":"text_appended","item":1,"text":"Hello "}"#,
            r#"{"type":"text_appended","item":1,"text":"there."}"#,
            r#"{"type":"item_completed","item":1,"at":1764547204000}"#,
            r#"{"type":"turn_completed","at":1764547204100}"#,
        ];
        let thread = Thread {
            switching: None,
            id: ThreadId(1),
            started_by: None,
            agent: "test".to_owned(),
            project: ProjectId::default(),
            folder: "/".to_owned(),
            selection: None,
            tasks: Vec::new(),
            delegated_from: None,
            forked_from: None,
            inherited_turns: Vec::new(),
            turns: vec![ItemId(0)],
            turn_ends: vec![TurnEnd { turn: ItemId(0), at: 1764547204100 }],
            issues: Vec::new(),
            context: None,
            usage: Vec::new(),
            goal: None,
            starting: None,
            setup_printed: Vec::new(),
            commands: Vec::new(),
            renamed: None,
            titled: None,
            titling: false,
            place: Default::default(),
            pull_requests: Vec::new(),
            branch_pull_request: None,
            watch_wakes: Vec::new(),
            question_wakes: Vec::new(),
            items: vec![
                ItemData {
                    switch: None,
                    id: ItemId(0),
                    kind: ItemKind::UserMessage,
                    text: "Hi".to_owned(),
                    attachments: Vec::new(),
                    input: None,
                    state: ItemState::Complete,
                    request: None,
                    questions: None,
                    todos: Vec::new(),
                    send_id: None,
                    scheduled_task: None,
                    started: Some(1764547200000),
                    ended: Some(1764547200000),
                }
                .into(),
                ItemData {
                    switch: None,
                    id: ItemId(1),
                    kind: ItemKind::AssistantText,
                    text: "Hello there.".to_owned(),
                    attachments: Vec::new(),
                    input: None,
                    state: ItemState::Complete,
                    request: None,
                    questions: None,
                    todos: Vec::new(),
                    send_id: None,
                    scheduled_task: None,
                    started: Some(1764547201500),
                    ended: Some(1764547204000),
                }
                .into(),
            ],
            waiting: Vec::new(),
            running_turn: None,
            private_request: None,
            head: None,
            worktree: false,
            terminals: Vec::new(),
            terminal_activity: Default::default(),
            settings: Default::default(),
            limits: lithium_protocol::Limits::NotYetKnown,
            ended: Some(ItemId(0)),
            seen: None,
            rewinds: false,
        };
        (lines.map(|line| format!("{line}\n")).concat(), thread)
    }

    #[test]
    fn a_thread_kept_before_visits_were_recorded_reads_back_as_seen_and_one_kept_since_as_it_was_seen() {
        let (changes, _) = one_exchange();
        let older = header(1, VERSION).replace(",\"visits\":true", "");
        let unseen = |contents: String| read_thread(ThreadId(1), contents.as_bytes()).unwrap().unseen();
        let (seen, marked_unread) = ("{\"type\":\"seen\",\"turn\":0}\n", "{\"type\":\"seen\"}\n");

        assert!(!unseen(older.clone() + &changes));
        assert!(unseen(older + &changes + seen + marked_unread));
        assert!(unseen(header(1, VERSION) + &changes));
        assert!(!unseen(header(1, VERSION) + &changes + seen));
    }

    #[test]
    fn a_thread_file_reads_back_as_the_thread_its_changes_made() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (changes, thread) = one_exchange();
        std::fs::write(directory.thread_file(1), header(1, VERSION) + &changes).unwrap();

        let stored = store.load(ThreadId(1)).unwrap();

        assert_eq!(stored.thread, thread);
        assert_eq!(stored.next_item, 2);
    }

    #[test]
    fn the_next_item_takes_an_id_above_every_item_and_every_message_still_waiting() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (changes, _) = one_exchange();
        let waiting = "{\"type\":\"message_waiting\",\"item\":5,\"text\":\"Later\"}\n";
        std::fs::write(directory.thread_file(1), header(1, VERSION) + &changes + waiting).unwrap();

        assert_eq!(store.load(ThreadId(1)).unwrap().next_item, 6);
    }

    #[tokio::test]
    async fn what_the_agent_kept_last_reads_back_apart_from_the_thread() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (changes, thread) = one_exchange();
        let send_id = SendId::new().unwrap();
        let journal = store.create("test", "/", &Origin::default(), send_id).unwrap().journal;
        let thread = Thread { started_by: Some(send_id), ..thread };
        for line in changes.lines() {
            journal.record(&serde_json::from_str(line).unwrap());
            if line.contains("turn_started") {
                journal.keep("first");
                journal.keep("second");
            }
        }
        store.close();
        drop(store);

        let stored = Store::open(&directory.0).unwrap().load(ThreadId(1)).unwrap();

        assert_eq!((stored.thread, stored.kept), (thread, HashMap::from([("test".to_owned(), "second".to_owned())])));
        let kept = directory.changes(1).into_iter().filter(|line| line.contains("agent_kept")).collect::<Vec<_>>();
        assert_eq!(kept, [r#"{"type":"agent_kept","kept":"first"}"#, r#"{"type":"agent_kept","kept":"second"}"#]);
    }

    #[tokio::test]
    async fn a_new_thread_is_its_header_alone_naming_its_start_and_reads_back_empty() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let send_id = SendId::new().unwrap();

        let created = store.create("test", "/", &Origin::default(), send_id).unwrap();
        store.close();
        drop(store);

        assert_eq!(created.thread, Thread { started_by: Some(send_id), ..Thread::new(ThreadId(1), "test", "/") });
        let made = created.activity.made.unwrap();
        let header = format!(
            "{{\"format\":\"lithium-thread\",\"version\":{VERSION},\"id\":1,\"agent\":\"test\",\"folder\":\"/\",\"visits\":true,\"send_id\":\"{send_id}\",\"made\":{made}}}\n"
        );
        assert_eq!(std::fs::read_to_string(directory.thread_file(1)).unwrap(), header);
        let loaded = Store::open(&directory.0).unwrap().load(ThreadId(1)).unwrap();
        assert_eq!(loaded.thread.started_by, Some(send_id));
        assert_eq!((loaded.thread, loaded.next_item), (created.thread, 0));
    }

    #[tokio::test]
    async fn a_torn_last_line_is_passed_over_and_cut_away_by_the_next_change() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (changes, thread) = one_exchange();
        let whole = header(1, VERSION) + &changes;
        std::fs::write(directory.thread_file(1), whole.clone() + r#"{"type":"turn_comp"#).unwrap();

        let loaded = store.load(ThreadId(1)).unwrap();
        assert_eq!(loaded.thread, thread);
        let stored = store.resume(loaded);
        assert!(std::fs::read_to_string(directory.thread_file(1)).unwrap().ends_with("turn_comp"), "loading wrote");

        stored.journal.record(&ThreadEvent::TurnCompleted { at: None });
        store.close();
        let text = std::fs::read_to_string(directory.thread_file(1)).unwrap();
        assert_eq!(text, whole + "{\"type\":\"turn_completed\"}\n");
    }

    #[tokio::test]
    async fn the_commit_a_thread_started_at_is_kept_in_its_header_and_reads_back() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let commit = "8f2c3e1a4b5d6c7e8f9a0b1c2d3e4f5a6b7c8d9e".to_owned();
        let started = Origin { started_at: Some(commit.clone()), ..Origin::default() };

        let send_id = SendId::new().unwrap();
        let created = store.create("test", "/", &started, SendId::new().unwrap()).unwrap();
        let without = store.create("test", "/", &Origin::default(), send_id).unwrap();
        store.close();
        drop(store);

        assert_eq!((created.origin.started_at.as_deref(), without.origin.started_at), (Some(commit.as_str()), None));
        let first = std::fs::read_to_string(directory.thread_file(1)).unwrap();
        assert!(first.lines().next().unwrap().contains(&format!("\"started_at\":\"{commit}\"")), "{first}");
        let made = without.activity.made.unwrap();
        let named = header(2, VERSION).replace("}\n", &format!(",\"send_id\":\"{send_id}\",\"made\":{made}}}\n"));
        assert_eq!(std::fs::read_to_string(directory.thread_file(2)).unwrap(), named);
        let store = Store::open(&directory.0).unwrap();
        assert_eq!(store.load(ThreadId(1)).unwrap().origin.started_at, Some(commit));
        assert_eq!(store.load(ThreadId(2)).unwrap().origin.started_at, None);
    }

    #[tokio::test]
    async fn a_file_written_before_worktrees_loads_as_a_thread_in_no_worktree() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (changes, thread) = one_exchange();
        let before = "{\"format\":\"lithium-thread\",\"version\":4,\"id\":1,\"agent\":\"test\",\"folder\":\"/\"}\n";
        std::fs::write(directory.thread_file(1), before.to_owned() + &changes).unwrap();

        let loaded = store.load(ThreadId(1)).unwrap();

        assert_eq!(loaded.thread, Thread { seen: thread.ended, ..thread });
        assert!(!loaded.thread.worktree);
    }

    #[test]
    fn a_file_of_an_unknown_version_is_refused_and_left_as_it_is() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let contents = header(1, VERSION + 1) + r#"{"type":"a_change_of_a_later_version"}"# + "\n";
        std::fs::write(directory.thread_file(1), &contents).unwrap();

        let error = store.load(ThreadId(1)).err().expect("the file was refused").to_string();

        assert!(error.contains(&format!("version {}", VERSION + 1)), "the refusal does not name the version: {error}");
        assert_eq!(std::fs::read_to_string(directory.thread_file(1)).unwrap(), contents);
    }

    #[test]
    fn a_refused_file_is_reported_by_where_and_how_it_is_unreadable_never_by_what_it_holds() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (changes, _) = one_exchange();
        let damaged = [
            (
                &format!(
                    r#"{{"format":"lithium-thread","version":{VERSION},"id":"MARKER-7Q","agent":"test","folder":"/"}}"#
                ),
                1,
            ),
            (&format!(r#"{{"format":"MARKER-7Q","version":{VERSION},"id":1,"agent":"test","folder":"/"}}"#), 1),
            (&format!("{}{{\"type\":\"item_started\",\"item\":\"MARKER-7Q\"}}", header(1, VERSION)), 2),
            (&format!("{}{{\"type\":\"MARKER-7Q\"}}", header(1, VERSION)), 2),
            (&format!("{}{{\"type\":\"turn_started\" MARKER-7Q}}", header(1, VERSION)), 2),
        ];
        let mut wrong = Vec::new();
        for (lines, number) in damaged {
            std::fs::write(directory.thread_file(1), format!("{lines}\n{changes}")).unwrap();

            let error = store.load(ThreadId(1)).err().expect("the file was refused");

            for logged in [error.to_string(), format!("{error:?}")] {
                let named = logged.contains("1.jsonl") && logged.contains(&format!("line {number}"));
                if logged.contains("MARKER") || !named {
                    wrong.push(logged);
                }
            }
        }
        assert!(wrong.is_empty(), "these quote the file or do not say where:\n{}", wrong.join("\n"));
    }

    #[test]
    fn a_file_with_an_unreadable_line_before_its_last_is_refused_and_left_as_it_is() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (changes, _) = one_exchange();
        let contents = header(1, VERSION) + "{\"type\":\"turn_sta\n" + &changes;
        std::fs::write(directory.thread_file(1), &contents).unwrap();

        let error = store.load(ThreadId(1)).err().expect("the file was refused").to_string();

        assert!(error.contains("line 2"), "the refusal does not name the line: {error}");
        assert_eq!(std::fs::read_to_string(directory.thread_file(1)).unwrap(), contents);
    }

    #[test]
    fn a_file_whose_header_names_another_thread_is_refused() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        std::fs::write(directory.thread_file(2), header(1, VERSION)).unwrap();

        assert!(store.load(ThreadId(2)).is_err());
    }

    #[tokio::test]
    async fn a_new_thread_takes_an_id_above_every_thread_file_even_one_that_cannot_be_read() {
        let directory = TestDirectory::new();
        {
            let store = Store::open(&directory.0).unwrap();
            assert_eq!(
                store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().thread.id,
                ThreadId(1)
            );
            store.close();
        }
        std::fs::write(directory.thread_file(7), "not a thread").unwrap();

        let store = Store::open(&directory.0).unwrap();

        assert_eq!(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().thread.id,
            ThreadId(8)
        );
        assert_eq!(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().thread.id,
            ThreadId(9)
        );
    }

    #[test]
    fn only_a_file_named_for_an_id_as_the_id_is_written_is_a_thread() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        for name in ["1.jsonl", "01.jsonl", "+2.jsonl", "3.jsonl.bak", "notes.jsonl", "4.json"] {
            std::fs::write(directory.state().join("threads").join(name), header(1, VERSION)).unwrap();
        }

        let mut loaded = Vec::new();
        store.load_threads(|thread| loaded.push(thread.map(|thread| thread.thread.id).ok())).unwrap();

        assert_eq!(loaded, [Some(ThreadId(1))]);
    }

    /// A child held between its fork and its exec, holding a copy of every descriptor the process had as it forked.
    #[cfg(unix)]
    struct Starting {
        forked: [libc::c_int; 2],
        go: [libc::c_int; 2],
        status: std::thread::JoinHandle<io::Result<std::process::ExitStatus>>,
    }

    #[cfg(unix)]
    impl Starting {
        fn new() -> Self {
            use std::os::unix::process::CommandExt;
            let (mut forked, mut go) = ([0; 2], [0; 2]);
            // SAFETY: each is given an array of the two descriptors it writes.
            unsafe { assert!(libc::pipe(forked.as_mut_ptr()) == 0 && libc::pipe(go.as_mut_ptr()) == 0) };
            let mut command = std::process::Command::new("true");
            // SAFETY: between fork and exec the child only writes and reads a byte, which is safe there.
            unsafe {
                command.pre_exec(move || {
                    let mut byte = 0u8;
                    libc::write(forked[1], (&raw const byte).cast(), 1);
                    libc::read(go[0], (&raw mut byte).cast(), 1);
                    Ok(())
                });
            }
            let status = std::thread::spawn(move || command.status());
            let mut byte = 0u8;
            // SAFETY: a byte is read into a byte.
            assert_eq!(unsafe { libc::read(forked[0], (&raw mut byte).cast(), 1) }, 1, "the child did not fork");
            Self { forked, go, status }
        }

        fn let_go(self) {
            let byte = 0u8;
            // SAFETY: a byte is written from a byte.
            unsafe { libc::write(self.go[1], (&raw const byte).cast(), 1) };
            self.status.join().unwrap().unwrap();
            for descriptor in [self.forked, self.go].concat() {
                // SAFETY: the descriptor is this test's, and nothing uses it again.
                unsafe { libc::close(descriptor) };
            }
        }
    }

    #[cfg(unix)]
    fn reopen_while_a_program_starts(directory: &Path, end: impl FnOnce(Store) -> Option<Store>) -> io::Result<Store> {
        let first = Store::open(directory).unwrap();
        let starting = Starting::new();
        let kept = end(first);
        let reopened = Store::open(directory);
        starting.let_go();
        drop(kept);
        reopened
    }

    #[cfg(unix)]
    #[test]
    fn a_store_frees_its_directory_once_gone_even_while_a_program_is_starting_and_not_once_only_closed() {
        let directory = TestDirectory::new();

        let closed = reopen_while_a_program_starts(&directory.0, |store| {
            store.close();
            Some(store)
        });
        assert_eq!(closed.err().map(|error| error.kind()), Some(io::ErrorKind::WouldBlock), "a closed store gave up");
        let gone = reopen_while_a_program_starts(&directory.0, |store| {
            store.close();
            drop(store);
            None
        });
        assert!(gone.is_ok(), "a store that is gone still held the directory: {:?}", gone.err());
    }

    #[cfg(unix)]
    #[test]
    fn the_state_directory_is_made_private_to_this_user_whether_new_or_not() {
        let directory = TestDirectory::new();
        let new = Home::at(directory.beside("new")).userdata();
        std::fs::create_dir_all(directory.state()).unwrap();
        std::fs::set_permissions(directory.state(), std::fs::Permissions::from_mode(0o755)).unwrap();

        drop(Store::open(&directory.0).unwrap());
        drop(Store::open(&directory.beside("new")).unwrap());

        for path in [&directory.state(), &new] {
            let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{} is {mode:o}", path.display());
        }
    }

    fn showing(directory: &TestDirectory, store: &Store, image: &[u8]) -> (ThreadId, Journal, PathBuf) {
        let StoredThread { thread, journal, .. } =
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let attachment = store.keep(thread.id, "image/png", image.to_vec()).unwrap();
        let Attachment::Stored { sha256, .. } = &attachment else { panic!("the image was not stored: {attachment:?}") };
        let file = directory.state().join("content").join(sha256.to_string());
        journal.record(&ThreadEvent::AttachmentAdded { item: ItemId(0), attachment });
        (thread.id, journal, file)
    }

    #[tokio::test]
    async fn an_image_two_threads_show_stays_until_both_are_deleted_whether_or_not_the_store_was_opened_since() {
        for reopened in [false, true] {
            let directory = TestDirectory::new();
            let mut store = started(&directory);
            let (first, mut first_journal, image) = showing(&directory, &store, &[7; 1000]);
            let (second, mut second_journal, same) = showing(&directory, &store, &[7; 1000]);
            assert_eq!(image, same, "the same image is two files");
            if reopened {
                store.close();
                drop((store, first_journal, second_journal));
                store = Store::open(&directory.0).unwrap();
                let mut loaded = Vec::new();
                store.load_threads(|thread| loaded.push(thread.unwrap())).unwrap();
                let [first_loaded, second_loaded] = <[LoadedThread; 2]>::try_from(loaded).ok().unwrap();
                [first_journal, second_journal] =
                    [first_loaded, second_loaded].map(|loaded| store.resume(loaded).journal);
            }

            store.delete(first, &first_journal, &mut Usage::default()).unwrap();
            let after_first = image.exists();
            store.delete(second, &second_journal, &mut Usage::default()).unwrap();

            assert!(after_first, "reopened: {reopened}: the image went with the first thread");
            assert!(!image.exists(), "reopened: {reopened}: the image stayed once neither thread was left");
        }
    }

    #[tokio::test]
    async fn a_deleted_threads_id_is_never_given_again_though_it_was_the_highest() {
        let directory = TestDirectory::new();
        let mut given = Vec::new();
        for _ in 0..2 {
            let store = Store::open(&directory.0).unwrap();
            let StoredThread { thread, journal, .. } =
                store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
            given.push(thread.id.0);
            store.delete(thread.id, &journal, &mut Usage::default()).unwrap();
            store.close();
        }
        given.push(
            Store::open(&directory.0)
                .unwrap()
                .create("test", "/", &Origin::default(), SendId::new().unwrap())
                .unwrap()
                .thread
                .id
                .0,
        );

        assert_eq!(given, [1, 2, 3]);
        assert_eq!(
            std::fs::read_to_string(directory.state().join("last-thread")).unwrap(),
            "2\n",
            "more than a number kept"
        );
    }

    #[tokio::test]
    async fn content_no_thread_file_refers_to_is_swept_and_content_one_it_cannot_load_refers_to_stays() {
        let directory = TestDirectory::new();
        let (orphan, kept) = {
            let store = Store::open(&directory.0).unwrap();
            let (orphaned, _journal, orphan) = showing(&directory, &store, &[1; 1000]);
            let (_, _journal, kept) = showing(&directory, &store, &[2; 1000]);
            store.close();
            std::fs::remove_file(directory.thread_file(orphaned.0)).unwrap();
            (orphan, kept)
        };
        // Of a later version, which this daemon refuses, yet refers to the second image.
        let later =
            format!("{}{{\"refers_to\":\"{}\"}}\n", header(2, VERSION + 1), kept.file_name().unwrap().display());
        std::fs::write(directory.thread_file(2), later).unwrap();

        let store = Store::open(&directory.0).unwrap();
        let mut loaded = Vec::new();
        store.load_threads(|thread| loaded.push(thread.is_ok())).unwrap();

        assert_eq!(loaded, [false], "a thread file was loaded");
        assert!(!orphan.exists(), "content no thread refers to was kept");
        assert!(kept.exists(), "content a thread file of a later version refers to was removed");
    }

    #[tokio::test]
    async fn an_unreadable_thread_keeps_its_image_through_startup_and_deletion_of_another_thread() {
        let directory = TestDirectory::new();
        let (thread, kept) = {
            let store = Store::open(&directory.0).unwrap();
            let (thread, _journal, kept) = showing(&directory, &store, &[1; 1000]);
            store.close();
            (thread, kept)
        };
        // Reading a folder fails whoever reads it, root included.
        let file = directory.thread_file(thread.0);
        let saved = directory.beside("saved");
        std::fs::rename(&file, &saved).unwrap();
        std::fs::create_dir(&file).unwrap();

        let store = Store::open(&directory.0).unwrap();
        let mut loaded = Vec::new();
        store.load_threads(|thread| loaded.push(thread.is_ok())).unwrap();

        assert_eq!(loaded, [false], "a thread file was loaded");
        assert!(kept.exists(), "startup removed the image");

        let (other, journal, _) = showing(&directory, &store, &[1; 1000]);
        store.delete(other, &journal, &mut Usage::default()).unwrap();
        assert!(kept.exists(), "deleting another thread removed the shared image");
        store.close();
        drop(store);

        std::fs::remove_dir(&file).unwrap();
        std::fs::rename(saved, file).unwrap();
        let store = Store::open(&directory.0).unwrap();
        let mut restored = None;
        store.load_threads(|loaded| restored = Some(store.resume(loaded.unwrap()))).unwrap();
        store.delete(thread, &restored.unwrap().journal, &mut Usage::default()).unwrap();
        assert!(!kept.exists(), "cleanup did not resume after the file became readable");
    }

    #[tokio::test]
    async fn a_damaged_last_thread_is_refused_saying_what_to_do_and_one_left_half_written_is_passed_over() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(directory.state()).unwrap();
        std::fs::write(directory.state().join("last-thread"), b"twelve\n").unwrap();

        let refused = Store::open(&directory.0).err().map(|error| error.to_string()).unwrap_or_default();

        assert!(refused.contains("last-thread"), "the refusal does not name the file: {refused}");
        assert!(refused.contains("put back the highest id"), "the refusal does not say what to do: {refused}");
        std::fs::write(directory.state().join("last-thread"), b"12\n").unwrap();
        std::fs::write(directory.state().join("last-thread.incoming"), b"1").unwrap();
        let store = Store::open(&directory.0).unwrap();
        assert!(!directory.state().join("last-thread.incoming").exists(), "what was left half written is still there");
        assert_eq!(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().thread.id,
            ThreadId(13)
        );
    }
}
