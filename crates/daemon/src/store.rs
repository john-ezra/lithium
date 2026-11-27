//! The daemon's state on disk, in a directory private to the user:
//!
//! ```text
//! lock                   held by the one daemon using the directory
//! threads/<id>.jsonl     each thread: a header line, then the changes that made it, one per line, only appended
//! content/<sha256>       an image or a long output, kept once however many conversations refer to it
//! worktrees/<repository>/<branch>
//!                        each Git worktree the daemon made for a thread, by its repository's name and its branch's,
//!                        each made a folder's own name
//! ```
//!
//! A thread's file is its only copy. Loading a thread replays its changes, and every later change is appended,
//! so nothing on disk is ever rewritten.

mod content;
mod journal;
mod open_files;

pub(crate) use journal::Journal;

use content::Content;
use journal::{FileId, ThreadFile};
use nullcode_protocol::{Attachment, ItemId, Thread, ThreadEvent, ThreadId, decode, encode};
use open_files::OpenFiles;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};

/// What a thread file's header names as its format. A file that names another is not a Null Code thread.
const FORMAT: &str = "nullcode-thread";

/// The version of the thread file's shape. Any change this daemon's readers would misread raises it, including a
/// change to how the protocol writes a `ThreadEvent`, which is how the file writes each change clients see. A member
/// of the header that a reader of the same version can do without, as a worktree's, raises nothing: such a reader
/// passes over what it does not know of a header.
pub const VERSION: u32 = 4;

/// The largest id a thread or an item may have, and so the largest a file may name. It is the largest integer a
/// JavaScript number holds exactly, so a web client reads every id right, and counting on from it cannot reach the
/// end of a `u64`, so choosing the next id never overflows.
const MAX_ID: u64 = (1 << 53) - 1;

/// Where this user's daemon keeps its state: `$NULLCODE_STATE_DIR` when it is set, else `nullcode` in
/// `$XDG_STATE_HOME`, else `.local/state/nullcode` in the home directory, on macOS as on Linux.
pub fn state_directory() -> io::Result<PathBuf> {
    let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    resolve_state_directory(variable("NULLCODE_STATE_DIR"), variable("XDG_STATE_HOME"), variable("HOME")).ok_or_else(
        || io::Error::new(io::ErrorKind::NotFound, "neither NULLCODE_STATE_DIR, XDG_STATE_HOME, nor HOME is set"),
    )
}

fn resolve_state_directory(
    chosen: Option<OsString>,
    state_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(chosen) = chosen {
        return Some(chosen.into());
    }
    // The XDG base directory specification has a relative XDG_STATE_HOME ignored.
    match state_home.map(PathBuf::from).filter(|path| path.is_absolute()) {
        Some(state_home) => Some(state_home.join("nullcode")),
        None => home.map(|home| PathBuf::from(home).join(".local/state/nullcode")),
    }
}

/// The daemon's state directory, open for use. Clones share it.
#[derive(Clone)]
pub struct Store(Arc<Inner>);

struct Inner {
    threads: PathBuf,
    worktrees: PathBuf,
    content: Content,
    next_thread: AtomicU64,
    journals: Mutex<Vec<journal::Shared>>,
    files: Arc<OpenFiles>,
    /// Whether the store is open. Read while the store writes, so that closing waits for those writes and nothing
    /// is written after it.
    open: RwLock<bool>,
    /// The file whose lock keeps other daemons out until the store is gone. A closed store keeps it, so that the
    /// directory is not given up while what the daemon started is still ending.
    lock: File,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Dropping the file is not enough. The lock belongs to the open file description, which a child this
        // process is starting shares through its copy of the descriptor until its exec closes that copy, and until
        // then another daemon is refused the directory. Unlocking frees it at once, and fails only for a descriptor
        // that is not open, when no lock is held.
        let _ = self.lock.unlock();
    }
}

/// A thread as its file holds it, with the file it was read from still open: resumed, to record what happens next
/// to that same file, or dropped, which closes it.
pub(crate) struct LoadedThread {
    pub thread: Thread,
    /// The id the thread's next item takes, above every item the thread has had.
    pub next_item: u64,
    /// What the thread's agent last kept, if it has kept anything.
    pub kept: Option<String>,
    /// As [`Origin::started_at`] gives it.
    pub started_at: Option<String>,
    /// The waiting message last handed to the thread's agent, if it still waits: the daemon stopped after handing it
    /// over and before the agent took it up.
    pub handed: Option<ItemId>,
    file: ThreadFile,
}

/// A thread as its file holds it, with the journal that records what happens next to that file.
pub(crate) struct StoredThread {
    pub thread: Thread,
    /// The id the thread's next item takes, above every item the thread has had.
    pub next_item: u64,
    /// What the thread's agent last kept, if it has kept anything.
    pub kept: Option<String>,
    /// As [`Origin::started_at`] gives it.
    pub started_at: Option<String>,
    /// The waiting message last handed to the thread's agent, if it still waits: the daemon stopped after handing it
    /// over and before the agent took it up.
    pub handed: Option<ItemId>,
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
    /// The worktree `folder` is in, if the daemon made it for the thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<Worktree>,
    /// As [`Origin::started_at`] gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started_at: Option<String>,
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

impl Store {
    /// Opens the state in `directory`, creating it if it is missing and making it private to this user either way.
    /// While the store is open no other may open the same directory; trying is a `WouldBlock` error. However many
    /// threads it holds, it keeps no more of their files open at once than [`open_files::most_open`] says.
    pub fn open(directory: &Path) -> io::Result<Self> {
        Self::open_with(directory, OpenFiles::new(open_files::most_open()?))
    }

    /// Opens the state in `directory` as [`Self::open`] does, holding at most `most` thread files open at once.
    #[cfg(test)]
    fn open_holding(directory: &Path, most: usize) -> io::Result<Self> {
        Self::open_with(directory, OpenFiles::new(most))
    }

    /// Opens the state in `directory` as [`Self::open`] does, holding thread files open in `files`.
    fn open_with(directory: &Path, files: OpenFiles) -> io::Result<Self> {
        DirBuilder::new().recursive(true).mode(0o700).create(directory)?;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
        let lock =
            OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(directory.join("lock"))?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("another nullcoded is using the state in {}", directory.display()),
            ),
            TryLockError::Error(error) => error,
        })?;
        let threads = directory.join("threads");
        DirBuilder::new().recursive(true).mode(0o700).create(&threads)?;
        let highest = thread_ids(&threads)?.into_iter().rev().find(|id| id.0 <= MAX_ID);
        let next_thread = highest.map_or(1, |id| id.0 + 1);
        let content = Content::open(directory.join("content"))?;
        Ok(Self(Arc::new(Inner {
            threads,
            worktrees: directory.join("worktrees"),
            content,
            next_thread: AtomicU64::new(next_thread),
            journals: Mutex::new(Vec::new()),
            files: Arc::new(files),
            open: RwLock::new(true),
            lock,
        })))
    }

    /// Writes what every thread the store has opened holds back, whether or not the thread is still held, and waits
    /// until the disk has every thread's file, syncing each this daemon has changed since it was last synced, and
    /// closes them. A change recorded before the close began is written whole before its file is synced; one
    /// recorded after is refused, and nothing more is written afterwards. Another daemon may open the directory once every clone of the
    /// store is gone. Returns whether the disk has every change the store recorded; each it lacks is said on stderr.
    pub fn close(&self) -> bool {
        let mut open = self.0.open.write().expect("the store's state is consistent");
        let journals = std::mem::take(&mut *self.0.journals.lock().expect("the list of journals is consistent"));
        // Every journal stops before any is saved, so that from here on nothing but the saving opens, writes, or
        // closes a thread's file, and which files are open stays as it is read next.
        for journal in &journals {
            journal.stop();
        }
        // Those whose files are open close first, so that each frees a descriptor for one of the rest to sync with,
        // and the store needs none to spare however many it holds open.
        let (open_first, closed): (Vec<_>, Vec<_>) = journals.into_iter().partition(journal::Shared::is_open);
        let saved = open_first.iter().chain(&closed).fold(true, |saved, journal| journal.save() & saved);
        *open = false;
        saved
    }

    /// The store, kept open until the guard is dropped, or the error that it has closed.
    fn writing(&self) -> io::Result<RwLockReadGuard<'_, bool>> {
        let open = self.0.open.read().expect("the store's state is consistent");
        if *open { Ok(open) } else { Err(io::Error::other("the state has closed")) }
    }

    /// The ids of the threads with a file, readable or not, in increasing order.
    pub(crate) fn thread_ids(&self) -> io::Result<Vec<ThreadId>> {
        thread_ids(&self.0.threads)
    }

    /// Where the daemon makes the worktrees it makes for threads, which may not exist yet.
    pub(crate) fn worktrees(&self) -> &Path {
        &self.0.worktrees
    }

    /// Starts a new, empty thread answered by the agent registered as `agent`, working in `folder`, which began as
    /// `origin` says, with an id no thread has had.
    pub(crate) fn create(&self, agent: &str, folder: &str, origin: &Origin) -> io::Result<StoredThread> {
        let open = self.writing()?;
        loop {
            let id = ThreadId(self.0.next_thread.fetch_add(1, Ordering::Relaxed));
            if id.0 > MAX_ID {
                return Err(io::Error::other(format!("every thread id up to {MAX_ID} is taken")));
            }
            let path = self.thread_path(id);
            let file = match OpenOptions::new().append(true).create_new(true).mode(0o600).open(&path) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                file => file?,
            };
            let header = Header {
                format: FORMAT.to_owned(),
                version: VERSION,
                id,
                agent: agent.to_owned(),
                folder: folder.to_owned(),
                worktree: origin.worktree.clone(),
                started_at: origin.started_at.clone(),
            };
            // The thread is used only once its file is on disk, so it is never recorded into a file that is lost.
            let written = (&file).write_all(&encode(&header)).and_then(|()| file.sync_all());
            let made = written.and_then(|()| File::open(&self.0.threads)?.sync_all()).and_then(|()| file.metadata());
            let metadata = match made {
                Ok(metadata) => metadata,
                Err(error) => {
                    // The file holds nothing yet but a header that may be cut short.
                    let _ = std::fs::remove_file(&path);
                    return Err(error);
                }
            };
            let (file_id, whole) = (FileId::of(&metadata), encode(&header).len() as u64);
            let file = ThreadFile { path, file: Arc::new(file), file_id, length: whole, whole };
            return Ok(StoredThread {
                thread: Thread { worktree: origin.worktree.is_some(), ..Thread::new(id, agent, folder) },
                next_item: 0,
                kept: None,
                started_at: origin.started_at.clone(),
                handed: None,
                journal: self.journal(&open, file),
            });
        }
    }

    /// Reads the thread `id` back from its file by replaying its changes. A last line cut short, by a crash in the
    /// middle of writing it, is passed over, and cut away once the thread is resumed and records a change.
    pub(crate) fn load(&self, id: ThreadId) -> Result<LoadedThread, LoadError> {
        let path = self.thread_path(id);
        let refuse = |reason: String| LoadError { path: path.clone(), reason };
        let _open = self.writing().map_err(|error| refuse(error.to_string()))?;
        if id.0 > MAX_ID {
            return Err(refuse(format!("its id is above the largest a thread may have, {MAX_ID}")));
        }
        let mut file =
            OpenOptions::new().read(true).append(true).open(&path).map_err(|error| refuse(error.to_string()))?;
        let mut contents = Vec::new();
        file.read_to_end(&mut contents).map_err(|error| refuse(error.to_string()))?;
        let file_id = FileId::of(&file.metadata().map_err(|error| refuse(error.to_string()))?);
        let Replayed { thread, kept, started_at, handed, whole } = replay(id, &contents).map_err(refuse)?;
        let ids = thread.items.iter().map(|item| item.id).chain(thread.waiting.iter().map(|message| message.id));
        let next_item = ids.map(|id| id.0 + 1).max().unwrap_or(0);
        let (length, whole) = (contents.len() as u64, whole as u64);
        let file = ThreadFile { path, file: Arc::new(file), file_id, length, whole };
        Ok(LoadedThread { thread, next_item, kept, started_at, handed, file })
    }

    /// Goes on recording the thread `loaded` in the file it was read from. Only a thread that will be served is
    /// resumed, so that the store holds no file open that nothing can write to. Once the store has closed, the
    /// thread records nothing, as any thread then does.
    pub(crate) fn resume(&self, loaded: LoadedThread) -> StoredThread {
        let LoadedThread { thread, next_item, kept, started_at, handed, file } = loaded;
        let open = self.0.open.read().expect("the store's state is consistent");
        if file.length > file.whole && *open {
            eprintln!("nullcoded: {} ends in a line cut short, which is dropped", file.path.display());
        }
        StoredThread { thread, next_item, kept, started_at, handed, journal: self.journal(&open, file) }
    }

    /// Keeps `bytes`, whose media type is `media_type`, for an item to refer to. Text of up to
    /// [`content::INLINE_LIMIT`] bytes stays in the conversation whole. Anything else is kept in a file named by its
    /// SHA-256, written under another name and renamed into place once it is on disk, so a file under a real name is
    /// always whole; content already kept is not written again. Longer text keeps its opening as a preview. Blocks
    /// on the disk.
    pub(crate) fn keep(&self, media_type: &str, bytes: Vec<u8>) -> io::Result<Attachment> {
        let _open = self.writing()?;
        self.0.content.keep(media_type, bytes)
    }

    /// The file of each thread the store records to, in the order it opened them.
    #[cfg(test)]
    pub(crate) fn recording(&self) -> Vec<PathBuf> {
        self.0.journals.lock().unwrap().iter().map(journal::Shared::path).collect()
    }

    fn thread_path(&self, id: ThreadId) -> PathBuf {
        self.0.threads.join(format!("{}.jsonl", id.0))
    }

    /// A journal over `file`, which this store closes, or which records nothing if the store, held as `open` while
    /// the journal is made, has closed already.
    fn journal(&self, open: &RwLockReadGuard<'_, bool>, file: ThreadFile) -> Journal {
        let (journal, shared) = Journal::new(file, self.0.files.clone());
        if **open {
            self.0.journals.lock().expect("the list of journals is consistent").push(shared);
        } else {
            shared.end();
        }
        journal
    }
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
    kept: Option<String>,
    started_at: Option<String>,
    handed: Option<ItemId>,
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
        return Err("its header, line 1, names a format other than a Null Code thread's".to_owned());
    }
    if identity.version != VERSION {
        return Err(format!(
            "it is written in thread format version {}, and this nullcoded reads only version {VERSION}",
            identity.version
        ));
    }
    let header: Header = decode(first).map_err(|error| format!("its header, line 1, is {error}"))?;
    if header.id != id {
        return Err(format!("its header names thread {}", header.id.0));
    }

    let (worktree, started_at) = (header.worktree.is_some(), header.started_at);
    let mut thread = Thread { worktree, ..Thread::new(id, header.agent, header.folder) };
    let (mut kept, mut handed) = (None, None);
    for (number, line) in (2..).zip(lines) {
        let change: Change = decode(line).map_err(|error| format!("line {number} is {error}"))?;
        match change {
            Change::Thread(
                ThreadEvent::ItemStarted { item, .. }
                | ThreadEvent::Asked { item, .. }
                | ThreadEvent::Questioned { item, .. }
                | ThreadEvent::Woke { item, .. }
                | ThreadEvent::MessageWaiting { item, .. },
            ) if item.0 > MAX_ID => {
                return Err(format!(
                    "line {number} starts item {}, above the largest id an item may have, {MAX_ID}",
                    item.0
                ));
            }
            Change::Thread(event) => thread.apply(&event),
            Change::Kept(Kept { kept: value }) => kept = Some(value),
            Change::HandedOver(HandedOver { message }) => handed = Some(message),
        }
    }
    let handed = handed.filter(|handed| thread.waiting.iter().any(|message| message.id == *handed));
    Ok(Replayed { thread, kept, started_at, handed, whole })
}

/// The ids of the thread files in `threads`, in increasing order. Only a file named for an id as the id is written,
/// as `12.jsonl` and never `012.jsonl`, is a thread, so no two files claim one thread.
fn thread_ids(threads: &Path) -> io::Result<Vec<ThreadId>> {
    let mut ids = Vec::new();
    for entry in std::fs::read_dir(threads)? {
        let name = entry?.file_name();
        let stem = name.to_str().and_then(|name| name.strip_suffix(".jsonl"));
        let id = stem.and_then(|stem| stem.parse::<u64>().ok().filter(|id| id.to_string() == stem));
        ids.extend(id.map(ThreadId));
    }
    ids.sort_unstable_by_key(|id| id.0);
    Ok(ids)
}

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) use super::journal::tests::{Fault, Faults, failing_thread};
    use super::*;
    use nullcode_protocol::{Item, ItemId, ItemKind, ItemState};
    use std::sync::atomic::AtomicU32;

    /// A directory of its own for one test, removed when dropped.
    pub(crate) struct TestDirectory(pub PathBuf);

    impl TestDirectory {
        pub(crate) fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!("nullcoded-store-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            Self(std::env::temp_dir().join(name))
        }

        pub(crate) fn thread_file(&self, id: u64) -> PathBuf {
            self.0.join("threads").join(format!("{id}.jsonl"))
        }

        /// The lines of thread `id`'s file after its header.
        pub(crate) fn changes(&self, id: u64) -> Vec<String> {
            let text = std::fs::read_to_string(self.thread_file(id)).unwrap();
            text.lines().skip(1).map(str::to_owned).collect()
        }
    }

    /// How many thread files in `directory` this process holds open, where the system says: Linux names the file of
    /// each descriptor, and macOS names none without a call for each.
    pub(crate) fn held_open(directory: &TestDirectory) -> Option<usize> {
        let threads = directory.0.join("threads");
        let descriptors = std::fs::read_dir("/proc/self/fd").ok()?.flatten();
        let held = descriptors.filter_map(|descriptor| std::fs::read_link(descriptor.path()).ok());
        Some(held.filter(|file| file.starts_with(&threads)).count())
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A thread file's header line for thread `id`, on the `test` agent in `/`, in format `version`.
    pub(super) fn header(id: u64, version: u32) -> String {
        format!(
            "{{\"format\":\"nullcode-thread\",\"version\":{version},\"id\":{id},\"agent\":\"test\",\"folder\":\"/\"}}\n"
        )
    }

    /// The lines of a thread with one complete exchange, and that thread.
    fn one_exchange() -> (String, Thread) {
        let lines = [
            r#"{"type":"message_waiting","item":0,"text":"Hi"}"#,
            r#"{"type":"turn_started","message":0}"#,
            r#"{"type":"item_started","item":1,"kind":"assistant_text","text":""}"#,
            r#"{"type":"text_appended","item":1,"text":"Hello "}"#,
            r#"{"type":"text_appended","item":1,"text":"there."}"#,
            r#"{"type":"item_completed","item":1}"#,
            r#"{"type":"turn_completed"}"#,
        ];
        let thread = Thread {
            id: ThreadId(1),
            agent: "test".to_owned(),
            folder: "/".to_owned(),
            items: vec![
                Item {
                    id: ItemId(0),
                    kind: ItemKind::UserMessage,
                    text: "Hi".to_owned(),
                    attachments: Vec::new(),
                    state: ItemState::Complete,
                    request: None,
                    questions: None,
                },
                Item {
                    id: ItemId(1),
                    kind: ItemKind::AssistantText,
                    text: "Hello there.".to_owned(),
                    attachments: Vec::new(),
                    state: ItemState::Complete,
                    request: None,
                    questions: None,
                },
            ],
            waiting: Vec::new(),
            running_turn: None,
            head: None,
            worktree: false,
        };
        (lines.map(|line| format!("{line}\n")).concat(), thread)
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
        let journal = store.create("test", "/", &Origin::default()).unwrap().journal;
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

    #[tokio::test]
    async fn a_new_thread_is_its_header_alone_and_reads_back_empty() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();

        let created = store.create("test", "/", &Origin::default()).unwrap();
        store.close();
        drop(store);

        assert_eq!(created.thread, Thread::new(ThreadId(1), "test", "/"));
        assert_eq!(std::fs::read_to_string(directory.thread_file(1)).unwrap(), header(1, VERSION));
        let loaded = Store::open(&directory.0).unwrap().load(ThreadId(1)).unwrap();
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

        stored.journal.record(&ThreadEvent::TurnCompleted);
        store.close();
        let text = std::fs::read_to_string(directory.thread_file(1)).unwrap();
        assert_eq!(text, whole + "{\"type\":\"turn_completed\"}\n");
    }

    /// A thread resumed once the store has closed, as the daemon stops, records nothing, as no thread then does.
    #[tokio::test]
    async fn a_thread_resumed_once_the_store_has_closed_records_nothing() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let contents = header(1, VERSION) + &one_exchange().0;
        std::fs::write(directory.thread_file(1), &contents).unwrap();
        let loaded = store.load(ThreadId(1)).unwrap();

        store.close();
        let recorded = store.resume(loaded).journal.record(&ThreadEvent::TurnCompleted);

        assert!(!recorded, "a change was recorded once the store had closed");
        assert_eq!(std::fs::read_to_string(directory.thread_file(1)).unwrap(), contents);
    }

    /// A loaded thread records to the very file it was read from, so a file put at its path since, by something
    /// other than the daemon, is neither cut back nor extended to where the file read ended.
    #[tokio::test]
    async fn a_resumed_thread_records_to_the_file_it_was_read_from_never_to_one_put_at_its_path_since() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (changes, _) = one_exchange();
        std::fs::write(directory.thread_file(1), header(1, VERSION) + &changes + r#"{"type":"turn_comp"#).unwrap();
        let loaded = store.load(ThreadId(1)).unwrap();
        let replacement = header(1, VERSION) + "{\"type\":\"agent_kept\",\"kept\":\"session\"}\n";
        let staged = directory.0.join("replacement");
        std::fs::write(&staged, &replacement).unwrap();
        std::fs::rename(&staged, directory.thread_file(1)).unwrap();

        let stored = store.resume(loaded);
        stored.journal.record(&ThreadEvent::TurnCompleted);
        store.close();

        assert_eq!(std::fs::read_to_string(directory.thread_file(1)).unwrap(), replacement);
    }

    /// The commit a thread's folder was at when it started is kept in its header, and reads back with it; a thread
    /// that has none, as one started where Git could say nothing, reads back with none.
    #[tokio::test]
    async fn the_commit_a_thread_started_at_is_kept_in_its_header_and_reads_back() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let commit = "8f2c3e1a4b5d6c7e8f9a0b1c2d3e4f5a6b7c8d9e".to_owned();
        let started = Origin { worktree: None, started_at: Some(commit.clone()) };

        let created = store.create("test", "/", &started).unwrap();
        let without = store.create("test", "/", &Origin::default()).unwrap();
        store.close();
        drop(store);

        assert_eq!((created.started_at.as_deref(), without.started_at), (Some(commit.as_str()), None));
        let first = std::fs::read_to_string(directory.thread_file(1)).unwrap();
        assert!(first.lines().next().unwrap().contains(&format!("\"started_at\":\"{commit}\"")), "{first}");
        assert_eq!(std::fs::read_to_string(directory.thread_file(2)).unwrap(), header(2, VERSION));
        let store = Store::open(&directory.0).unwrap();
        assert_eq!(store.load(ThreadId(1)).unwrap().started_at, Some(commit));
        assert_eq!(store.load(ThreadId(2)).unwrap().started_at, None);
    }

    /// A thread's file as daemons before worktrees wrote it, whose header has no worktree, still loads: as the thread
    /// it was, in no worktree the daemon made. A daemon of that time reads a file with a worktree as one in none,
    /// since it reads past what it does not know of a header, and it neither writes a header nor removes a worktree.
    #[tokio::test]
    async fn a_file_written_before_worktrees_loads_as_a_thread_in_no_worktree() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (changes, thread) = one_exchange();
        let before = "{\"format\":\"nullcode-thread\",\"version\":4,\"id\":1,\"agent\":\"test\",\"folder\":\"/\"}\n";
        std::fs::write(directory.thread_file(1), before.to_owned() + &changes).unwrap();

        let loaded = store.load(ThreadId(1)).unwrap();

        assert_eq!(loaded.thread, thread);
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
                    r#"{{"format":"nullcode-thread","version":{VERSION},"id":"MARKER-7Q","agent":"test","folder":"/"}}"#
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
            assert_eq!(store.create("test", "/", &Origin::default()).unwrap().thread.id, ThreadId(1));
            store.close();
        }
        std::fs::write(directory.thread_file(7), "not a thread").unwrap();

        let store = Store::open(&directory.0).unwrap();

        assert_eq!(store.create("test", "/", &Origin::default()).unwrap().thread.id, ThreadId(8));
        assert_eq!(store.create("test", "/", &Origin::default()).unwrap().thread.id, ThreadId(9));
    }

    /// An id read from disk is never trusted to have room after it: one bad file must not stop the daemon, and
    /// every healthy thread with it.
    #[tokio::test]
    async fn a_file_whose_ids_leave_no_room_after_them_is_refused_and_the_rest_load() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(directory.0.join("threads")).unwrap();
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
        assert_eq!(store.create("test", "/", &Origin::default()).unwrap().thread.id, ThreadId(4));
    }

    /// A thread's file is found by its id's own name, so another spelling of the same number would be a second file
    /// claiming the thread.
    #[test]
    fn only_a_file_named_for_an_id_as_the_id_is_written_is_a_thread() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        for name in ["1.jsonl", "01.jsonl", "+2.jsonl", "3.jsonl.bak", "notes.jsonl", "4.json"] {
            std::fs::write(directory.0.join("threads").join(name), header(1, VERSION)).unwrap();
        }

        assert_eq!(store.thread_ids().unwrap(), [ThreadId(1)]);
    }

    /// Two daemons appending to one thread's file would interleave their changes and ruin it.
    #[test]
    fn a_second_store_cannot_open_a_directory_in_use_until_the_first_is_gone() {
        let directory = TestDirectory::new();
        let first = Store::open(&directory.0).unwrap();

        let second = Store::open(&directory.0);

        assert_eq!(second.err().map(|error| error.kind()), Some(io::ErrorKind::WouldBlock));
        drop(first);
        Store::open(&directory.0).unwrap();
    }

    /// Opens the store in `directory`, ends it with `end` while a program this process is starting holds a copy
    /// of every descriptor the process has, and opens the directory again before the program runs.
    fn reopen_while_a_program_starts(directory: &Path, end: impl FnOnce(Store) -> Option<Store>) -> io::Result<Store> {
        use std::os::unix::process::CommandExt;
        let first = Store::open(directory).unwrap();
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
        let starting = std::thread::spawn(move || command.status());
        let mut byte = 0u8;
        // SAFETY: a byte is read into a byte.
        assert_eq!(unsafe { libc::read(forked[0], (&raw mut byte).cast(), 1) }, 1, "the child did not fork");

        let kept = end(first);
        let reopened = Store::open(directory);

        // SAFETY: a byte is written from a byte.
        unsafe { libc::write(go[1], (&raw const byte).cast(), 1) };
        starting.join().unwrap().unwrap();
        for descriptor in [forked, go].concat() {
            // SAFETY: the descriptor is this test's, and nothing uses it again.
            unsafe { libc::close(descriptor) };
        }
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
        let new = directory.0.join("new");
        std::fs::create_dir(&directory.0).unwrap();
        std::fs::set_permissions(&directory.0, std::fs::Permissions::from_mode(0o755)).unwrap();

        drop(Store::open(&directory.0).unwrap());
        drop(Store::open(&new).unwrap());

        for path in [&directory.0, &new] {
            let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{} is {mode:o}", path.display());
        }
    }

    #[test]
    fn the_state_directory_is_the_one_chosen_else_under_the_xdg_state_home_else_under_home() {
        let os = |text: &str| Some(OsString::from(text));
        let resolve = resolve_state_directory;

        assert_eq!(resolve(os("/chosen"), os("/state"), os("/home/me")), Some(PathBuf::from("/chosen")));
        assert_eq!(resolve(None, os("/state"), os("/home/me")), Some(PathBuf::from("/state/nullcode")));
        assert_eq!(
            resolve(None, os("relative"), os("/home/me")),
            Some(PathBuf::from("/home/me/.local/state/nullcode"))
        );
        assert_eq!(resolve(None, None, os("/home/me")), Some(PathBuf::from("/home/me/.local/state/nullcode")));
        assert_eq!(resolve(None, None, None), None);
    }
}
