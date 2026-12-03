//! What the daemon keeps on disk, in Lithium's home, laid out as T3 Code lays out its own:
//!
//! ```text
//! userdata/              the daemon's state, private to the user, and the interface's own files
//! worktrees/<repository>/<branch>
//!                        each Git worktree the daemon made for a thread, by its repository's name and its branch's
//!                        as it was made, each made a folder's own name
//! scratch/               the folders of the threads without a project, made with the first of them
//! ```
//!
//! The state, in `userdata`:
//!
//! ```text
//! lock                   held by the one daemon using the directory
//! threads/<id>.jsonl     each thread: a header line, then the changes that made it, one per line, only appended
//! content/<sha256>       an image or a long output, kept once however many conversations refer to it
//! last-thread            the highest id a thread has been given, once a thread has been deleted
//! machines/              this machine's key and its pairings with others, which the daemon's pairing keeps
//! projects.json          the projects, the folders the user added, which the daemon's projects keep
//! accounts.json          the user's accounts with the providers, with the values of their variables and their API
//!                        keys, which the daemon's accounts keep
//! accounts/<id>/         an account's own folder, for a provider's program that keeps a sign-in of its own there
//! remembered             what the user last sent on each agent, and the agent last sent on, which new threads start
//!                        on, as JSON, replaced whole
//! defaults.json          the permission mode new threads start in, replaced whole
//! schedules.json         the scheduled tasks, which the daemon's schedules keep, replaced whole at each change
//! writer.json            who writes the text Lithium has written for the user, as the user chose, replaced whole
//! ```
//!
//! A thread's file is its only copy. Loading a thread replays its changes, and every later change is appended,
//! so nothing on disk is ever rewritten. Each change that starts or ends a turn or an item holds when it happened,
//! by the daemon's clock as it was recorded, so that a thread loaded holds the times it was made with; one recorded
//! before the daemon kept times holds none. Deleting a thread removes its file, and each content file no other thread
//! refers to, and leaves no other trace of it. `last-thread` holds a number alone, so that the id of a thread deleted
//! is never given again in this directory, though it was the highest.

mod content;
mod journal;

pub(crate) use journal::{Journal, Unrecorded};

use content::{Content, sync_directory};
use journal::{OnDisk, ThreadFile};
use lithium_protocol::{
    Attachment, ContentHash, DelegatedFrom, Home, ItemId, ProjectId, SendId, Thread, ThreadEvent, ThreadId, Upload,
    decode, encode,
};
use serde::{Deserialize, Serialize};
use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};

/// What a thread file's header names as its format. A file that names another is not a Lithium thread.
const FORMAT: &str = "lithium-thread";

/// The version of the thread file's shape. Any change this daemon's readers would misread raises it, including a
/// change to how the protocol writes a `ThreadEvent`, which is how the file writes each change clients see. A member
/// that a reader of the same version can do without raises nothing, as a worktree's or a start's in the header, or a
/// message's identifier in the change that it waits: such a reader passes over what it does not know of a line.
pub const VERSION: u32 = 4;

/// The largest id a thread or an item may have, and so the largest a file may name. It is the largest integer a
/// JavaScript number holds exactly, so a web client reads every id right, and counting on from it cannot reach the
/// end of a `u64`, so choosing the next id never overflows.
const MAX_ID: u64 = (1 << 53) - 1;

/// The daemon's state, in Lithium's home, open for use. Clones share it.
#[derive(Clone)]
pub struct Store(Arc<Inner>);

struct Inner {
    home: Home,
    threads: PathBuf,
    machines: PathBuf,
    projects: PathBuf,
    accounts: PathBuf,
    profiles: PathBuf,
    remembered: PathBuf,
    linear: PathBuf,
    defaults: PathBuf,
    writer: PathBuf,
    schedules: PathBuf,
    content: Content,
    next_thread: AtomicU64,
    /// Where the highest id given is written, and the highest written there, held while it is written.
    last_thread: (PathBuf, Mutex<u64>),
    journals: Mutex<Vec<journal::Shared>>,
    /// Whether the store is open. Read while the store writes, so that closing waits for those writes and nothing
    /// is written after it.
    open: RwLock<bool>,
    /// What keeps other daemons out until the store is gone. A closed store keeps it, so that the directory is not
    /// given up while what the daemon started is still ending.
    _lock: Lock,
}

/// The lock on a state directory's `lock` file, held from when it is taken until this is dropped, whether the store
/// it was taken for opened or was refused.
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        // Dropping the file is not enough. The lock belongs to the open file description, which a child this
        // process is starting shares through its copy of the descriptor until its exec closes that copy, and until
        // then another daemon is refused the directory. Unlocking frees it at once, and fails only for a descriptor
        // that is not open, when no lock is held.
        let _ = self.0.unlock();
    }
}

/// A thread as its file holds it: resumed, to record what happens next to its file, or dropped.
pub(crate) struct LoadedThread {
    pub thread: Thread,
    /// The id the thread's next item takes, above every item the thread has had.
    pub next_item: u64,
    /// What the thread's agent last kept, if it has kept anything.
    pub kept: Option<String>,
    /// How the thread began, as its file records it.
    pub origin: Origin,
    /// The waiting message last handed to the thread's agent, if it still waits: the daemon stopped after handing it
    /// over and before the agent took it up.
    pub handed: Option<ItemId>,
    pub activity: Activity,
    file: ThreadFile,
}

/// A thread as its file holds it, with the journal that records what happens next to that file.
pub(crate) struct StoredThread {
    pub thread: Thread,
    /// The id the thread's next item takes, above every item the thread has had.
    pub next_item: u64,
    /// What the thread's agent last kept, if it has kept anything.
    pub kept: Option<String>,
    /// How the thread began, as its file records it.
    pub origin: Origin,
    /// The waiting message last handed to the thread's agent, if it still waits: the daemon stopped after handing it
    /// over and before the agent took it up.
    pub handed: Option<ItemId>,
    pub activity: Activity,
    pub journal: Journal,
}

/// What a thread's file records, besides its agent and its folder, of how the thread began.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Origin {
    /// The worktree the daemon made for the thread, if it made one.
    pub worktree: Option<Worktree>,
    /// The commit the thread's folder was at when the thread started, if Git could say, which what has changed in
    /// the folder is told from.
    pub started_at: Option<String>,
    /// The project the thread started in, which a thread kept before projects were does not record.
    pub project: Option<ProjectId>,
}

/// A worktree the daemon made for a thread when it started, as the thread's file records it, so that the daemon knows
/// what it made and may undo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Worktree {
    /// The worktree's top folder.
    pub path: String,
    /// The branch the daemon made for it.
    pub branch: String,
    /// The Git directory of the repository it is a worktree of, which all its worktrees share.
    pub repository: String,
}

/// A thread file this daemon cannot read, and why. The file is left as it is.
#[derive(Debug)]
pub(crate) struct LoadError {
    path: PathBuf,
    reason: String,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "not loading {}, which is left as it is: {}", self.path.display(), self.reason)
    }
}

impl std::error::Error for LoadError {}

/// A thread file's first line.
#[derive(Serialize, Deserialize)]
struct Header {
    format: String,
    version: u32,
    id: ThreadId,
    agent: String,
    folder: String,
    /// Whether the file records what the user has seen of the thread. The thread of a file kept before it did, until
    /// one is recorded, counts as seen through its last turn to end, so that its history is not shown as unseen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    visits: bool,
    /// The worktree `folder` is in, if the daemon made it for the thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<Worktree>,
    /// As [`Origin::started_at`] gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started_at: Option<String>,
    /// What the start that made the thread was named by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    send_id: Option<SendId>,
    /// The task the thread was started for, if it is a child thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delegated_from: Option<DelegatedFrom>,
    /// As [`Origin::project`] gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<ProjectId>,
    /// As [`Activity::made`] gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    made: Option<u64>,
}

/// The part of a header every version shares, read first so that a file of another version is named as one.
#[derive(Deserialize)]
struct Identity {
    format: String,
    version: u32,
}

/// One line of a thread file after the header.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Change {
    /// A change clients see too.
    Thread(ThreadEvent),
    Kept(Kept),
    HandedOver(HandedOver),
    Activity(Activity),
}

/// What the thread's agent asked to keep, such as a provider's session, which replaces what it kept before. Only
/// the daemon reads it, and it hands it to the agent that answers the thread when the thread is next loaded.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename = "agent_kept")]
pub(crate) struct Kept {
    pub kept: String,
}

/// That the daemon is handing the waiting message `message` to the thread's agent, recorded before the agent is given
/// it, so that a daemon that stops before the agent takes it up never gives it again. The message's turn opens in the
/// conversation, with a change clients see, once the agent takes it up. Only the daemon reads it.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename = "handed_over")]
pub(crate) struct HandedOver {
    pub message: ItemId,
}

/// When a thread was made and last sent a message, which a thread's file keeps for telling a pull request of its
/// branch from one of an earlier use of the branch's name, and for how often to look the branch up, as T3 Code keeps
/// them of a thread. As a line of the file it holds when the thread was last sent a message, written at each, so that
/// the last one stands, and a file kept before these were holds none. Only the daemon reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Activity {
    /// Checked as a line is read, as a tag on the struct would not be, so that a line of no kind the daemon knows does
    /// not read as this one.
    #[serde(rename = "type")]
    kind: ActivityLine,
    /// When the thread was made, in milliseconds since the Unix epoch, by the daemon's clock, as the next is, which
    /// the file's header holds.
    #[serde(skip)]
    pub made: Option<u64>,
    /// When someone last sent the thread a message: the user, an agent, or a scheduled task, and not the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed: Option<u64>,
}

/// The kind of an [`Activity`] line, as the files that hold one name it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum ActivityLine {
    #[default]
    #[serde(rename = "settling")]
    Settling,
}

impl Activity {
    /// When the thread was last made or sent a message. None of a thread whose file keeps neither.
    pub(crate) fn latest(self) -> Option<u64> {
        self.made.max(self.resumed)
    }

    /// This, with the thread last sent a message at `at`.
    pub(crate) fn resumed_at(self, at: u64) -> Self {
        Self { resumed: Some(at), ..self }
    }
}

impl Store {
    /// Opens the state in Lithium's home `home`, making the home if it is missing, and in it the state directory,
    /// private to this user whether it is new or not, and the folder for worktrees. The home and that folder are left
    /// as the user's settings make them, as T3 Code leaves its own. While the store is open no other may open the
    /// same home; trying is a `WouldBlock` error.
    pub fn open(home: &Path) -> io::Result<Self> {
        let home = Home::at(home);
        let directory = &home.userdata();
        std::fs::create_dir_all(home.worktrees())?;
        DirBuilder::new().recursive(true).mode(0o700).create(directory)?;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(directory.join("lock"))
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
        let projects = directory.join("projects.json");
        let (accounts, profiles) = (directory.join("accounts.json"), directory.join("accounts"));
        let (last_thread, remembered) = (directory.join("last-thread"), directory.join("remembered"));
        let linear = directory.join("linear.json");
        let defaults = directory.join("defaults.json");
        let writer = directory.join("writer.json");
        let schedules = directory.join("schedules.json");
        // What a daemon that died as it wrote any of them left.
        let _ = std::fs::remove_file(incoming(&projects));
        let _ = std::fs::remove_file(incoming(&accounts));
        let _ = std::fs::remove_file(incoming(&schedules));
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
            projects,
            accounts,
            profiles,
            remembered,
            linear,
            defaults,
            writer,
            schedules,
            content,
            next_thread: AtomicU64::new(next_thread),
            last_thread: (last_thread, Mutex::new(written)),
            journals: Mutex::new(Vec::new()),
            open: RwLock::new(true),
            _lock: lock,
        })))
    }

    /// Writes what every thread the store has opened holds back, whether or not the thread is still held, and waits
    /// until the disk has every thread's file, syncing each this daemon has changed since it was last synced. Each
    /// thread records nothing once its file is saved. Another daemon may open the directory once every clone of the
    /// store is gone. Returns whether the disk has every change the store recorded; each it lacks is said on stderr.
    pub fn close(&self) -> bool {
        let mut open = self.0.open.write().expect("the store's state is consistent");
        let journals = std::mem::take(&mut *self.0.journals.lock().expect("the list of journals is consistent"));
        let saved = journals.iter().fold(true, |saved, journal| journal.save() & saved);
        *open = false;
        saved
    }

    /// The store, kept open until the guard is dropped, or the error that it has closed.
    fn writing(&self) -> io::Result<RwLockReadGuard<'_, bool>> {
        let open = self.0.open.read().expect("the store's state is consistent");
        if *open { Ok(open) } else { Err(io::Error::other("the state has closed")) }
    }

    /// Reads every thread file, each once, and hands `each` the thread it holds, read back as [`Self::load`] says,
    /// or why it cannot be, in increasing order of id. Once every file has been read, the stored content none refers
    /// to is removed, as a daemon that stopped part way through deleting a thread leaves; a file that holds no thread
    /// this daemon can load, as one of a later version, still keeps what it refers to. Must be called before any
    /// thread is deleted. The error is the failure to list the thread files. Blocks on the disk.
    pub(crate) fn load_threads(&self, mut each: impl FnMut(Result<LoadedThread, LoadError>)) -> io::Result<()> {
        for id in thread_ids(&self.0.threads)? {
            let path = self.thread_path(id);
            let read = self.read(&path);
            let referred = read.as_ref().map(|bytes| content::mentions(bytes)).unwrap_or_default();
            self.0.content.note(id, referred);
            each(match read {
                Ok(bytes) => Self::loaded(id, path, bytes),
                Err(error) => Err(LoadError { path, reason: error.to_string() }),
            });
        }
        if let Err(error) = self.sweep() {
            eprintln!("lithiumd: cannot remove the stored content no thread refers to: {error}");
        }
        Ok(())
    }

    /// Where the daemon keeps this machine's key and its pairings.
    pub(crate) fn machines(&self) -> &Path {
        &self.0.machines
    }

    /// Where the daemon keeps its projects.
    pub(crate) fn projects(&self) -> &Path {
        &self.0.projects
    }

    /// Where the daemon keeps the user's accounts with the providers.
    pub(crate) fn accounts(&self) -> &Path {
        &self.0.accounts
    }

    /// Where the daemon keeps each account's own folder, by the account's id.
    pub(crate) fn profiles(&self) -> &Path {
        &self.0.profiles
    }

    /// Where the daemon keeps what it remembers of the user's choices for new threads.
    pub(crate) fn remembered(&self) -> &Path {
        &self.0.remembered
    }

    /// Where the daemon keeps the user's key for Linear, and the teams each project's issues come from.
    pub(crate) fn linear(&self) -> &Path {
        &self.0.linear
    }

    /// Where the daemon keeps the permission mode new threads start in.
    pub(crate) fn defaults(&self) -> &Path {
        &self.0.defaults
    }

    /// Where the daemon keeps who writes the text Lithium has written for the user.
    pub(crate) fn writer(&self) -> &Path {
        &self.0.writer
    }

    /// Where the daemon keeps its scheduled tasks.
    pub(crate) fn schedules(&self) -> &Path {
        &self.0.schedules
    }

    /// Lithium's home, which holds this state, the worktrees the daemon makes, and the threads without a project.
    pub(crate) fn home(&self) -> &Home {
        &self.0.home
    }

    /// Starts a new, empty thread answered by the agent registered as `agent`, working in `folder`, which began as
    /// `origin` says, with an id no thread has had, for the start its client named `send_id`. The error says why none
    /// was started, and then no file of it is read as a thread.
    pub(crate) fn create(
        &self,
        agent: &str,
        folder: &str,
        origin: &Origin,
        send_id: SendId,
    ) -> io::Result<StoredThread> {
        let open = self.writing()?;
        loop {
            match self.make(&open, self.next_id()?, agent, folder, origin, send_id, None) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                made => return made,
            }
        }
    }

    /// An id no thread has had, which no other thread is given, for a thread made later with [`Self::create_child`].
    pub(crate) fn reserve(&self) -> io::Result<ThreadId> {
        self.next_id()
    }

    /// Starts the thread `id`, which [`Self::reserve`] gave, as [`Self::create`] does, as the child thread of the task
    /// `from` names, its first message, `first`, waiting in it as its file is first kept.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_child(
        &self,
        id: ThreadId,
        agent: &str,
        folder: &str,
        origin: &Origin,
        send_id: SendId,
        from: DelegatedFrom,
        first: &ThreadEvent,
    ) -> io::Result<StoredThread> {
        let open = self.writing()?;
        self.make(&open, id, agent, folder, origin, send_id, Some((from, first)))
    }

    /// The next id to give a thread.
    fn next_id(&self) -> io::Result<ThreadId> {
        let given = self
            .0
            .next_thread
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| (next <= MAX_ID).then_some(next + 1));
        Ok(ThreadId(given.map_err(|_| io::Error::other(format!("every thread id up to {MAX_ID} is taken")))?))
    }

    /// Makes the file of the thread `id`, as [`Self::create`] and [`Self::create_child`] say, failing with
    /// `AlreadyExists` where a file has that id, while the store is held `open`.
    #[allow(clippy::too_many_arguments)]
    fn make(
        &self,
        open: &RwLockReadGuard<'_, bool>,
        id: ThreadId,
        agent: &str,
        folder: &str,
        origin: &Origin,
        send_id: SendId,
        child: Option<(DelegatedFrom, &ThreadEvent)>,
    ) -> io::Result<StoredThread> {
        let path = self.thread_path(id);
        let file = OpenOptions::new().append(true).create_new(true).mode(0o600).open(&path)?;
        let (delegated_from, first) = child.unzip();
        let header = Header {
            format: FORMAT.to_owned(),
            version: VERSION,
            id,
            agent: agent.to_owned(),
            folder: folder.to_owned(),
            visits: true,
            worktree: origin.worktree.clone(),
            started_at: origin.started_at.clone(),
            send_id: Some(send_id),
            delegated_from: delegated_from.clone(),
            project: origin.project,
            made: Some(crate::projects::now()),
        };
        let activity = Activity { made: header.made, ..Activity::default() };
        let mut lines = encode(&header);
        if let Some(first) = first {
            lines.extend(encode(&Change::Thread(first.clone())));
        }
        if let Err(error) = (&file).write_all(&lines) {
            // Without its header whole the file is no thread, which the daemon, starting, says of it and leaves
            // it, whether or not it goes.
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        // The thread is used only once its file is on disk, so that it is never recorded into a file that is lost.
        if let Err(error) = file.sync_all().and_then(|()| sync_directory(&self.0.threads)) {
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        let whole = lines.len() as u64;
        let file = ThreadFile { path, target: Arc::new(OnDisk), length: whole, whole };
        self.0.content.begin(id);
        let mut thread = Thread {
            started_by: Some(send_id),
            worktree: origin.worktree.is_some(),
            delegated_from,
            project: origin.project.unwrap_or_default(),
            ..Thread::new(id, agent, folder)
        };
        first.into_iter().for_each(|first| thread.apply(first));
        Ok(StoredThread {
            thread,
            next_item: u64::from(first.is_some()),
            kept: None,
            origin: origin.clone(),
            handed: None,
            activity,
            journal: self.journal(open, file),
        })
    }

    /// Reads the thread `id` back from its file, as [`Self::load_threads`] does each, noting nothing of what it refers
    /// to.
    #[cfg(test)]
    pub(crate) fn load(&self, id: ThreadId) -> Result<LoadedThread, LoadError> {
        let path = self.thread_path(id);
        match self.read(&path) {
            Ok(bytes) => Self::loaded(id, path, bytes),
            Err(error) => Err(LoadError { path, reason: error.to_string() }),
        }
    }

    /// All that the file at `path` among the thread files holds.
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let _open = self.writing()?;
        std::fs::read(path)
    }

    /// The thread `id` as `contents`, all that its file at `path` held, say, as [`replay`] reads them. A last line
    /// cut short, by a crash in the middle of writing it, is passed over, and cut away once the thread is resumed and
    /// records a change.
    fn loaded(id: ThreadId, path: PathBuf, contents: Vec<u8>) -> Result<LoadedThread, LoadError> {
        let refuse = |reason: String| LoadError { path: path.clone(), reason };
        if id.0 > MAX_ID {
            return Err(refuse(format!("its id is above the largest a thread may have, {MAX_ID}")));
        }
        let Replayed { thread, next_item, kept, origin, handed, activity, whole } =
            replay(id, &contents).map_err(refuse)?;
        let (length, whole) = (contents.len() as u64, whole as u64);
        let file = ThreadFile { path, target: Arc::new(OnDisk), length, whole };
        Ok(LoadedThread { thread, next_item, kept, origin, handed, activity, file })
    }

    /// Goes on recording the thread `loaded` in its file. Once the store has closed, the thread records nothing, as any
    /// thread then does.
    pub(crate) fn resume(&self, loaded: LoadedThread) -> StoredThread {
        let LoadedThread { thread, next_item, kept, origin, handed, activity, file } = loaded;
        let open = self.0.open.read().expect("the store's state is consistent");
        if file.length > file.whole && *open {
            eprintln!("lithiumd: {} ends in a line cut short, which is dropped", file.path.display());
        }
        StoredThread { thread, next_item, kept, origin, handed, activity, journal: self.journal(&open, file) }
    }

    /// Keeps `bytes`, whose media type is `media_type`, for an item to refer to. Text of up to
    /// [`content::INLINE_LIMIT`] bytes stays in the conversation whole. Anything else is kept in a file named by its
    /// SHA-256, written under another name and renamed into place once it is on disk, so a file under a real name is
    /// always whole; content already kept is not written again. Longer text keeps its opening as a preview. Only a
    /// thread the store has made or loaded, and not deleted, keeps content, which it is then noted to refer to.
    /// Blocks on the disk.
    pub(crate) fn keep(&self, thread: ThreadId, media_type: &str, bytes: Vec<u8>) -> io::Result<Attachment> {
        let _open = self.writing()?;
        self.0.content.keep(thread, media_type, bytes)
    }

    /// Keeps the file `upload` the user attached to a message for `thread`, which an agent is then pointed to, in a
    /// file named by its SHA-256 and the extension of its name, as [`Self::keep`] keeps content, and however small.
    /// Blocks on the disk.
    pub(crate) fn keep_upload(&self, thread: ThreadId, upload: Upload) -> io::Result<Attachment> {
        let _open = self.writing()?;
        self.0.content.keep_upload(thread, upload)
    }

    /// Where the file the user attached that `attachment` refers to is kept, if it is one.
    pub(crate) fn path_of(&self, attachment: &Attachment) -> Option<PathBuf> {
        self.0.content.path(attachment)
    }

    /// The content kept as `hash`, whole. Blocks on the disk.
    pub(crate) fn kept(&self, hash: &ContentHash) -> io::Result<Vec<u8>> {
        let _open = self.writing()?;
        self.0.content.read(hash)
    }

    /// Removes every stored content file no thread file refers to. Blocks on the disk.
    fn sweep(&self) -> io::Result<()> {
        let _open = self.writing()?;
        self.0.content.sweep()
    }

    /// Deletes the thread `id`, whose journal is `journal`, from disk: once its id is written as given, so that no
    /// thread is given it again, its file is removed, as the journal's [`Journal::remove`] says, and its removal
    /// synced to disk, and then each content file no other thread refers to is removed. A crash before the file's removal is on disk leaves the thread whole, its file being written only by
    /// appending; one after leaves at most content no thread refers to, which the next daemon's [`Self::sweep`]
    /// removes. Where the removal cannot be synced, or a content file cannot be removed, the thread is deleted all the
    /// same. The error says why nothing was deleted. Blocks on the disk.
    pub(crate) fn delete(&self, id: ThreadId, journal: &Journal) -> io::Result<()> {
        let _open = self.writing()?;
        self.write_last_thread()?;
        journal.remove()?;
        self.0.journals.lock().expect("the list of journals is consistent").retain(|shared| !shared.is(journal));
        if let Err(error) = sync_directory(&self.0.threads) {
            eprintln!("lithiumd: cannot sync a thread's removal to disk: {error}");
        }
        self.0.content.forget(id);
        Ok(())
    }

    /// Writes the highest id given to a thread so far in `last-thread`, unless it holds that already, in a file
    /// renamed into its place once on disk, so that it is never found cut short.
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

    /// A journal over `file`, which this store closes, or which records nothing if the store, held as `open` while
    /// the journal is made, has closed already.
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

/// Where a file at `path` is written before it is renamed into place.
fn incoming(path: &Path) -> PathBuf {
    path.with_extension("incoming")
}

/// Puts `bytes` at `path` in place of whatever is there, so that `path` never names less than all of them, even across
/// a power cut: they are written to a file beside it, made private to the user, synced, and renamed over `path`, and
/// then the directory is synced. What a failure leaves of that file is removed.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let incoming = incoming(path);
    let write = || {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&incoming)?;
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

/// The id `last-thread`, at `path`, says was the highest given, or 0 if it is not there. Any other it cannot read an
/// id from is refused, since a guess could give a deleted thread's id to another; it is only ever renamed into
/// place whole, so only something other than the daemon leaves it so.
fn read_last_thread(path: &Path) -> io::Result<u64> {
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

/// The directory `name` of the state `directory`, made private to the user if it is missing.
fn private_directory(directory: &Path, name: &str) -> io::Result<PathBuf> {
    let path = directory.join(name);
    match DirBuilder::new().mode(0o700).create(&path) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(path),
    }
}

/// The thread a file in the directory of threads is named for, if it is: only a name of an id as the id is written,
/// as `12.jsonl` and never `012.jsonl`, so that no two files claim one thread.
fn thread_id(name: &std::ffi::OsStr) -> Option<ThreadId> {
    let stem = name.to_str()?.strip_suffix(".jsonl")?;
    stem.parse::<u64>().ok().filter(|id| id.to_string() == stem).map(ThreadId)
}

/// The thread `id` as its file's `contents` hold them, read as the daemon reads the file back, or why they hold no
/// thread, for a tool that follows a thread the daemon is writing. A last line the daemon has yet to finish is passed
/// over.
pub fn read_thread(id: ThreadId, contents: &[u8]) -> Result<Thread, String> {
    replay(id, contents).map(|replayed| replayed.thread)
}

/// What a thread file holds.
struct Replayed {
    thread: Thread,
    /// One more than the largest id any item the file holds a change of was given, rewound since or not, so that no
    /// id is given again.
    next_item: u64,
    kept: Option<String>,
    origin: Origin,
    handed: Option<ItemId>,
    activity: Activity,
    /// The length of the file's whole lines, all that was read.
    whole: usize,
}

/// Reads the thread `id` back from its file's `contents` by replaying its changes, passing over a last line cut
/// short, or says why they hold no thread.
fn replay(id: ThreadId, contents: &[u8]) -> Result<Replayed, String> {
    let whole = contents.iter().rposition(|byte| *byte == b'\n').map_or(0, |end| end + 1);
    let text = std::str::from_utf8(&contents[..whole]).map_err(|_| "it is not UTF-8 text".to_owned())?;
    let mut lines = text.lines();

    let first = lines.next().ok_or_else(|| "it has no header".to_owned())?;
    let identity: Identity = decode(first).map_err(|error| format!("its header, line 1, is {error}"))?;
    if identity.format != FORMAT {
        return Err("its header, line 1, names a format other than a Lithium thread's".to_owned());
    }
    if identity.version != VERSION {
        return Err(format!(
            "it is written in thread format version {}, and this lithiumd reads only version {VERSION}",
            identity.version
        ));
    }
    let header: Header = decode(first).map_err(|error| format!("its header, line 1, is {error}"))?;
    if header.id != id {
        return Err(format!("its header names thread {}", header.id.0));
    }

    let origin = Origin { worktree: header.worktree, started_at: header.started_at, project: header.project };
    let worktree = origin.worktree.is_some();
    let (started_by, delegated_from) = (header.send_id, header.delegated_from);
    let project = origin.project.unwrap_or_default();
    let mut thread =
        Thread { started_by, worktree, delegated_from, project, ..Thread::new(id, header.agent, header.folder) };
    let (mut kept, mut handed, mut visited, mut next_item) = (None, None, header.visits, 0);
    let mut activity = Activity { made: header.made, ..Activity::default() };
    for (number, line) in (2..).zip(lines) {
        let change: Change = decode(line).map_err(|error| format!("line {number} is {error}"))?;
        match change {
            Change::Thread(
                ThreadEvent::ItemStarted { item, .. }
                | ThreadEvent::Asked { item, .. }
                | ThreadEvent::Questioned { item, .. }
                | ThreadEvent::Woke { item, .. }
                | ThreadEvent::MessageWaiting { item, .. }
                | ThreadEvent::WakeWaiting { item, .. },
            ) if item.0 > MAX_ID => {
                return Err(format!(
                    "line {number} starts item {}, above the largest id an item may have, {MAX_ID}",
                    item.0
                ));
            }
            Change::Thread(
                ref event @ (ThreadEvent::ItemStarted { item, .. }
                | ThreadEvent::Asked { item, .. }
                | ThreadEvent::Questioned { item, .. }
                | ThreadEvent::Woke { item, .. }
                | ThreadEvent::MessageWaiting { item, .. }
                | ThreadEvent::WakeWaiting { item, .. }),
            ) => {
                next_item = next_item.max(item.0 + 1);
                thread.apply(event);
            }
            Change::Thread(event) => {
                visited |= matches!(event, ThreadEvent::Seen { .. });
                thread.apply(&event);
            }
            Change::Kept(Kept { kept: value }) => kept = Some(value),
            Change::HandedOver(HandedOver { message }) => handed = Some(message),
            Change::Activity(held) => activity = Activity { made: activity.made, ..held },
        }
    }
    if !visited {
        thread.seen = thread.ended;
    }
    let handed = handed.filter(|handed| thread.waiting.iter().any(|message| message.id == *handed));
    Ok(Replayed { thread, next_item, kept, origin, handed, activity, whole })
}

/// The ids of the thread files in `threads`, in increasing order, each named as [`thread_id`] says.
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
    use lithium_protocol::{Item, ItemId, ItemKind, ItemState, TurnEnd};

    use lithium_testing::TestFolder;

    /// The most a path inside a [`TestDirectory`] may add to its own, so that a socket may be bound at it.
    const LONGEST_INSIDE: usize = 32;

    /// A test's home for Lithium, `0`, which is left for the store to make, inside a [`TestFolder`] of the test's
    /// own, so that whatever the test keeps [beside](Self::beside) the home goes with it, and a socket may be bound
    /// at any path of up to [`LONGEST_INSIDE`] bytes in it.
    pub(crate) struct TestDirectory(pub PathBuf, TestFolder);

    impl TestDirectory {
        pub(crate) fn new() -> Self {
            let own = TestFolder::new("lithiumd-store-test", LONGEST_INSIDE);
            Self(own.path().join("lithium"), own)
        }

        /// The state directory, in the home.
        pub(crate) fn state(&self) -> PathBuf {
            Home::at(&self.0).userdata()
        }

        /// A path named `name` outside the home, which goes with the test directory.
        pub(crate) fn beside(&self, name: &str) -> PathBuf {
            self.1.path().join(name)
        }

        /// The path `inside` the test directory at which a socket is bound or reached, as [`TestFolder::socket`]
        /// hands it out.
        #[track_caller]
        pub(crate) fn socket(&self, inside: &str) -> PathBuf {
            self.1.socket(inside)
        }

        pub(crate) fn thread_file(&self, id: u64) -> PathBuf {
            self.state().join(format!("threads/{id}.jsonl"))
        }

        /// The lines of thread `id`'s file after its header.
        pub(crate) fn changes(&self, id: u64) -> Vec<String> {
            let text = std::fs::read_to_string(self.thread_file(id)).unwrap();
            text.lines().skip(1).map(str::to_owned).collect()
        }
    }

    /// The store in `directory`, opened and started as a daemon starts it, every thread file read and none kept.
    pub(crate) fn started(directory: &TestDirectory) -> Store {
        let store = Store::open(&directory.0).unwrap();
        store.load_threads(drop).unwrap();
        store
    }

    /// A thread file's header line for thread `id`, on the `test` agent in `/`, in format `version`, as the daemon
    /// writes one now.
    pub(super) fn header(id: u64, version: u32) -> String {
        format!(
            "{{\"format\":\"lithium-thread\",\"version\":{version},\"id\":{id},\"agent\":\"test\",\"folder\":\"/\",\"visits\":true}}\n"
        )
    }

    /// The lines of a thread with one complete exchange, and that thread.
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
            id: ThreadId(1),
            started_by: None,
            agent: "test".to_owned(),
            project: ProjectId::default(),
            folder: "/".to_owned(),
            selection: None,
            tasks: Vec::new(),
            delegated_from: None,
            turns: vec![ItemId(0)],
            turn_ends: vec![TurnEnd { turn: ItemId(0), at: 1764547204100 }],
            issues: Vec::new(),
            context: None,
            starting: None,
            commands: Vec::new(),
            renamed: None,
            titled: None,
            titling: false,
            place: Default::default(),
            pull_requests: Vec::new(),
            branch_pull_request: None,
            watch_wakes: Vec::new(),
            items: vec![
                Item {
                    id: ItemId(0),
                    kind: ItemKind::UserMessage,
                    text: "Hi".to_owned(),
                    attachments: Vec::new(),
                    input: None,
                    state: ItemState::Complete,
                    request: None,
                    questions: None,
                    send_id: None,
                    started: Some(1764547200000),
                    ended: Some(1764547200000),
                },
                Item {
                    id: ItemId(1),
                    kind: ItemKind::AssistantText,
                    text: "Hello there.".to_owned(),
                    attachments: Vec::new(),
                    input: None,
                    state: ItemState::Complete,
                    request: None,
                    questions: None,
                    send_id: None,
                    started: Some(1764547201500),
                    ended: Some(1764547204000),
                },
            ],
            waiting: Vec::new(),
            running_turn: None,
            head: None,
            worktree: false,
            terminal: false,
            settings: Default::default(),
            limits: lithium_protocol::Limits::NotYetKnown,
            ended: Some(ItemId(0)),
            seen: None,
        };
        (lines.map(|line| format!("{line}\n")).concat(), thread)
    }

    /// A thread kept before visits were recorded has its history read, where one kept since shows its last turn's end
    /// unseen until the user sees it.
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

    /// A waiting message's id is taken when it is sent, before the items of the turn running then, so the next id
    /// must lie above it too, or a later item would share it.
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

        assert_eq!((stored.thread, stored.kept.as_deref()), (thread, Some("second")));
        let kept = directory.changes(1).into_iter().filter(|line| line.contains("agent_kept")).collect::<Vec<_>>();
        assert_eq!(kept, [r#"{"type":"agent_kept","kept":"first"}"#, r#"{"type":"agent_kept","kept":"second"}"#]);
    }

    /// A new thread's file is its header, which names the start that made it, so that a daemon that comes back
    /// knows that start sent again for the one it made.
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

    /// The commit a thread's folder was at when it started is kept in its header, and reads back with it; a thread
    /// that has none, as one started where Git could say nothing, reads back with none.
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

    /// A thread's file as daemons before worktrees wrote it, whose header has no worktree, still loads: as the thread
    /// it was, in no worktree the daemon made. A daemon of that time reads a file with a worktree as one in none,
    /// since it reads past what it does not know of a header, and it neither writes a header nor removes a worktree.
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

    /// Only the last line can be torn by a crash; any other line that cannot be read means the file is not what
    /// this daemon wrote, and replaying around it would misread the thread.
    /// The refusal goes to the daemon's log, which holds no conversation content, so it says what kind of line
    /// could not be read and where, never what the line held.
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

    /// An id read from disk is never trusted to have room after it: one bad file must not stop the daemon, and
    /// every healthy thread with it.
    #[tokio::test]
    async fn a_file_whose_ids_leave_no_room_after_them_is_refused_and_the_rest_load() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(directory.state().join("threads")).unwrap();
        let (changes, thread) = one_exchange();
        let top_item = r#"{"type":"item_started","item":18446744073709551615,"kind":"user_message","text":"Hi"}"#;
        let top_wake = r#"{"type":"woke","item":18446744073709551615,"text":"A task finished."}"#;
        let files = [
            (1, header(1, VERSION) + &changes),
            (2, header(2, VERSION) + top_item + "\n"),
            (3, header(3, VERSION) + top_wake + "\n"),
            (u64::MAX, header(u64::MAX, VERSION)),
        ];
        for (id, contents) in &files {
            std::fs::write(directory.thread_file(*id), contents).unwrap();
        }

        let store = Store::open(&directory.0).unwrap();

        assert_eq!(store.load(ThreadId(1)).unwrap().thread, thread);
        for (id, contents) in &files[1..] {
            let error = store.load(ThreadId(*id)).err().expect("the file was refused").to_string();
            assert!(error.contains("largest"), "the refusal does not say why: {error}");
            assert_eq!(&std::fs::read_to_string(directory.thread_file(*id)).unwrap(), contents);
        }
        assert_eq!(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().thread.id,
            ThreadId(4)
        );
    }

    /// A thread's file is found by its id's own name, so another spelling of the same number would be a second file
    /// claiming the thread.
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

    /// A program this process is starting, held between its fork and its exec, when it holds a copy of every
    /// descriptor the process had as it forked, until it is let go.
    struct Starting {
        forked: [libc::c_int; 2],
        go: [libc::c_int; 2],
        status: std::thread::JoinHandle<io::Result<std::process::ExitStatus>>,
    }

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

    /// Opens the store in `directory`, ends it with `end` while a program this process is starting holds a copy
    /// of every descriptor the process has, and opens the directory again before the program runs.
    fn reopen_while_a_program_starts(directory: &Path, end: impl FnOnce(Store) -> Option<Store>) -> io::Result<Store> {
        let first = Store::open(directory).unwrap();
        let starting = Starting::new();
        let kept = end(first);
        let reopened = Store::open(directory);
        starting.let_go();
        drop(kept);
        reopened
    }

    /// Starting a program copies every descriptor the process has into the child, and the copies last until the
    /// program runs. A store that is gone must give its directory up all the same, so that a daemon restarted at
    /// once never finds it in use. One that has only closed keeps it, since what its daemon started may still be
    /// ending.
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

    /// A thread kept by `store` that refers to `image`, which it keeps, and the image's file.
    fn showing(directory: &TestDirectory, store: &Store, image: &[u8]) -> (ThreadId, Journal, PathBuf) {
        let StoredThread { thread, journal, .. } =
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let attachment = store.keep(thread.id, "image/png", image.to_vec()).unwrap();
        let Attachment::Stored { sha256, .. } = &attachment else { panic!("the image was not stored: {attachment:?}") };
        let file = directory.state().join("content").join(sha256.to_string());
        journal.record(&ThreadEvent::AttachmentAdded { item: ItemId(0), attachment });
        (thread.id, journal, file)
    }

    /// The case the outline names: two conversations show the same image, which is one file. Deleting one leaves
    /// the image for the other, and deleting the other takes it, whether the threads were made by this store or
    /// read back by one opened since.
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

            store.delete(first, &first_journal).unwrap();
            let after_first = image.exists();
            store.delete(second, &second_journal).unwrap();

            assert!(after_first, "reopened: {reopened}: the image went with the first thread");
            assert!(!image.exists(), "reopened: {reopened}: the image stayed once neither thread was left");
        }
    }

    /// A client that still holds a deleted thread's id must never be shown another conversation under it, nor a
    /// provider's session be resumed under it, so no id is given twice, though the thread deleted had the highest.
    #[tokio::test]
    async fn a_deleted_threads_id_is_never_given_again_though_it_was_the_highest() {
        let directory = TestDirectory::new();
        let mut given = Vec::new();
        for _ in 0..2 {
            let store = Store::open(&directory.0).unwrap();
            let StoredThread { thread, journal, .. } =
                store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
            given.push(thread.id.0);
            store.delete(thread.id, &journal).unwrap();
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

    /// A daemon that stopped after a thread's file was removed, and before its content was, leaves content no thread
    /// refers to, which the next daemon removes. Content a thread file it cannot load refers to stays, as one a later
    /// daemon wrote, so that a daemon run after a newer one leaves the newer one's threads whole.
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
        // Of a later version, which this daemon refuses, yet refers to the second image as that version writes it.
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

    /// Once every id has been given, a start is refused and takes none, so `last-thread`, written as a thread is
    /// deleted, holds an id its reader takes, and the daemon starts again on the state.
    #[tokio::test]
    async fn a_start_refused_for_want_of_an_id_takes_none_and_the_state_opens_again() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(directory.state()).unwrap();
        std::fs::write(directory.state().join("last-thread"), format!("{}\n", MAX_ID - 1)).unwrap();
        let store = Store::open(&directory.0).unwrap();
        let StoredThread { thread, journal, .. } =
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let refused = [(); 2].map(|()| store.create("test", "/", &Origin::default(), SendId::new().unwrap()).is_err());

        store.delete(thread.id, &journal).unwrap();
        store.close();
        drop((store, journal));

        assert_eq!((thread.id.0, refused), (MAX_ID, [true, true]));
        assert_eq!(std::fs::read_to_string(directory.state().join("last-thread")).unwrap(), format!("{MAX_ID}\n"));
        assert!(Store::open(&directory.0).is_ok(), "the state no longer opens");
    }

    /// A `last-thread` the daemon cannot read an id from is refused, since a guess could give a deleted thread's id
    /// to another, and the refusal says what the user can do. What a daemon that died as it wrote the file left
    /// beside it is removed, and the file read as it was.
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
