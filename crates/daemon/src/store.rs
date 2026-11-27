//! The daemon's state on disk, in a directory private to the user:
//!
//! ```text
//! lock                   held by the one daemon using the directory
//! threads/<id>.jsonl     each thread: a header line, then the changes that made it, one per line, only appended
//! content/<sha256>       an image or a long output, kept once however many conversations refer to it
//! last-thread            the highest id a thread has been given, once a thread has been deleted
//! ```
//!
//! A thread's file is its only copy. Loading a thread replays its changes, and every later change is appended,
//! so nothing on disk is ever rewritten. Deleting a thread removes its file, and each content file no other thread
//! refers to, and leaves no other trace of it. `last-thread` holds a number alone, so that the id of a thread deleted
//! is never given again in this directory, though it was the highest.

mod content;
mod journal;
mod open_files;

pub(crate) use journal::Journal;

use content::{Content, sync_directory};
use journal::{FileId, ThreadFile};
use nullcode_protocol::{Attachment, Thread, ThreadEvent, ThreadId, decode, encode};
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
/// change to how the protocol writes a `ThreadEvent`, which is how the file writes each change clients see.
const VERSION: u32 = 4;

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
    content: Content,
    next_thread: AtomicU64,
    /// Where the highest id given is written, and the highest written there, held while it is written.
    last_thread: (PathBuf, Mutex<u64>),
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
    file: ThreadFile,
}

/// A thread as its file holds it, with the journal that records what happens next to that file.
pub(crate) struct StoredThread {
    pub thread: Thread,
    /// The id the thread's next item takes, above every item the thread has had.
    pub next_item: u64,
    /// What the thread's agent last kept, if it has kept anything.
    pub kept: Option<String>,
    pub journal: Journal,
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
}

/// What the thread's agent asked to keep, such as a provider's session, which replaces what it kept before. Only
/// the daemon reads it, and it hands it to the agent that answers the thread when the thread is next loaded.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename = "agent_kept")]
pub(crate) struct Kept {
    pub kept: String,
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
        let last_thread = directory.join("last-thread");
        // What a daemon that died as it wrote `last-thread` left.
        let _ = std::fs::remove_file(incoming(&last_thread));
        let written = read_last_thread(&last_thread)?;
        let highest = thread_ids(&threads)?.into_iter().rev().find(|id| id.0 <= MAX_ID).map_or(0, |id| id.0);
        let next_thread = highest.max(written) + 1;
        let content = Content::open(directory.join("content"))?;
        Ok(Self(Arc::new(Inner {
            threads,
            content,
            next_thread: AtomicU64::new(next_thread),
            last_thread: (last_thread, Mutex::new(written)),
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

    /// Starts a new, empty thread answered by the agent registered as `agent`, working in `folder`, with an id no
    /// thread has had.
    pub(crate) fn create(&self, agent: &str, folder: &str) -> io::Result<StoredThread> {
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
            };
            // The thread is used only once its file is on disk, so it is never recorded into a file that is lost.
            let written = (&file).write_all(&encode(&header)).and_then(|()| file.sync_all());
            let made = written.and_then(|()| sync_directory(&self.0.threads)).and_then(|()| file.metadata());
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
            self.0.content.refer(id, &[]);
            return Ok(StoredThread {
                thread: Thread::new(id, agent, folder),
                next_item: 0,
                kept: None,
                journal: self.journal(&open, file),
            });
        }
    }

    /// Reads the thread `id` back from its file by replaying its changes. A last line cut short, by a crash in the
    /// middle of writing it, is passed over, and cut away once the thread is resumed and records a change. Whether
    /// or not the file can be loaded, the stored content it refers to is noted, so that no other thread's deletion
    /// takes it.
    pub(crate) fn load(&self, id: ThreadId) -> Result<LoadedThread, LoadError> {
        let path = self.thread_path(id);
        let refuse = |reason: String| LoadError { path: path.clone(), reason };
        let _open = self.writing().map_err(|error| refuse(error.to_string()))?;
        let mut file = match OpenOptions::new().read(true).append(true).open(&path) {
            Ok(file) => file,
            Err(error) => {
                self.refer_unopened(id, &path);
                return Err(refuse(error.to_string()));
            }
        };
        let mut contents = Vec::new();
        if let Err(error) = file.read_to_end(&mut contents) {
            self.0.content.cannot_tell(&path, &error);
            return Err(refuse(error.to_string()));
        }
        self.0.content.refer(id, &contents);
        if id.0 > MAX_ID {
            return Err(refuse(format!("its id is above the largest a thread may have, {MAX_ID}")));
        }
        let file_id = FileId::of(&file.metadata().map_err(|error| refuse(error.to_string()))?);
        let whole = contents.iter().rposition(|byte| *byte == b'\n').map_or(0, |end| end + 1);
        let text = std::str::from_utf8(&contents[..whole]).map_err(|_| refuse("it is not UTF-8 text".to_owned()))?;
        let mut lines = text.lines();

        let first = lines.next().ok_or_else(|| refuse("it has no header".to_owned()))?;
        let identity: Identity = decode(first).map_err(|error| refuse(format!("its header, line 1, is {error}")))?;
        if identity.format != FORMAT {
            return Err(refuse("its header, line 1, names a format other than a Null Code thread's".to_owned()));
        }
        if identity.version != VERSION {
            return Err(refuse(format!(
                "it is written in thread format version {}, and this nullcoded reads only version {VERSION}",
                identity.version
            )));
        }
        let header: Header = decode(first).map_err(|error| refuse(format!("its header, line 1, is {error}")))?;
        if header.id != id {
            return Err(refuse(format!("its header names thread {}", header.id.0)));
        }

        let mut thread = Thread::new(id, header.agent, header.folder);
        let mut kept = None;
        for (number, line) in (2..).zip(lines) {
            let change: Change = decode(line).map_err(|error| refuse(format!("line {number} is {error}")))?;
            match change {
                Change::Thread(
                    ThreadEvent::ItemStarted { item, .. }
                    | ThreadEvent::Asked { item, .. }
                    | ThreadEvent::Questioned { item, .. }
                    | ThreadEvent::Woke { item, .. }
                    | ThreadEvent::MessageWaiting { item, .. },
                ) if item.0 > MAX_ID => {
                    return Err(refuse(format!(
                        "line {number} starts item {}, above the largest id an item may have, {MAX_ID}",
                        item.0
                    )));
                }
                Change::Thread(event) => thread.apply(&event),
                Change::Kept(Kept { kept: value }) => kept = Some(value),
            }
        }
        let ids = thread.items.iter().map(|item| item.id).chain(thread.waiting.iter().map(|message| message.id));
        let next_item = ids.map(|id| id.0 + 1).max().unwrap_or(0);
        let (length, whole) = (contents.len() as u64, whole as u64);
        let file = ThreadFile { path, file: Arc::new(file), file_id, length, whole };
        Ok(LoadedThread { thread, next_item, kept, file })
    }

    /// Notes the stored content the thread file at `path`, which could not be opened to load, refers to: whatever it
    /// holds, if it can be read at all, and nothing if it is not a file, which holds no thread.
    fn refer_unopened(&self, id: ThreadId, path: &Path) {
        // Opening waits on nothing, as a pipe with no writer would have it wait.
        let opened = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path);
        let mut contents = Vec::new();
        match opened.and_then(|mut file| file.read_to_end(&mut contents)) {
            Ok(_) => self.0.content.refer(id, &contents),
            Err(_) if !std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) => {}
            Err(error) => self.0.content.cannot_tell(path, &error),
        }
    }

    /// Goes on recording the thread `loaded` in the file it was read from. Only a thread that will be served is
    /// resumed, so that the store holds no file open that nothing can write to. Once the store has closed, the
    /// thread records nothing, as any thread then does.
    pub(crate) fn resume(&self, loaded: LoadedThread) -> StoredThread {
        let LoadedThread { thread, next_item, kept, file } = loaded;
        let open = self.0.open.read().expect("the store's state is consistent");
        if file.length > file.whole && *open {
            eprintln!("nullcoded: {} ends in a line cut short, which is dropped", file.path.display());
        }
        StoredThread { thread, next_item, kept, journal: self.journal(&open, file) }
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

    /// Removes every stored content file no thread file refers to, as a daemon that stopped part way through
    /// deleting a thread leaves. Must be called only once every thread file has been loaded, since only then is all
    /// that they refer to known. Blocks on the disk.
    pub(crate) fn sweep(&self) -> io::Result<()> {
        let _open = self.writing()?;
        self.0.content.sweep()
    }

    /// Deletes the thread `id`, whose journal is `journal`, from disk: once its id is written as given, so that no
    /// thread is given it again, its file is removed, as the journal's [`Journal::remove`] says, and its removal
    /// synced to disk, and then each content file no other thread refers to is removed. A crash before the file's
    /// removal is on disk leaves the thread whole, its file being written only by appending; one after leaves at
    /// most content no thread refers to, which the next daemon's [`Self::sweep`] removes. The error says why nothing
    /// was deleted. Blocks on the disk.
    pub(crate) fn delete(&self, id: ThreadId, journal: &Journal) -> io::Result<()> {
        let _open = self.writing()?;
        self.write_last_thread()?;
        let path = journal.remove()?;
        if let Err(error) = sync_directory(&self.0.threads) {
            eprintln!("nullcoded: cannot sync the removal of {} to disk: {error}", path.display());
        }
        self.0.journals.lock().expect("the list of journals is consistent").retain(|shared| !shared.is(journal));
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
        let incoming = incoming(path);
        let write = || {
            let mut file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&incoming)?;
            file.write_all(format!("{last}\n").as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&incoming, path)?;
            sync_directory(path.parent().expect("the file is in the state directory"))
        };
        if let Err(error) = write() {
            let _ = std::fs::remove_file(&incoming);
            return Err(error);
        }
        *written = last;
        Ok(())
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

/// Where `last-thread`, at `path`, is written before it is renamed into place.
fn incoming(path: &Path) -> PathBuf {
    path.with_extension("incoming")
}

/// The id `last-thread`, at `path`, says was the highest given, or 0 if it is not there.
fn read_last_thread(path: &Path) -> io::Result<u64> {
    let text = match std::fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        text => text?,
    };
    let id = text.strip_suffix('\n').and_then(|id| id.parse::<u64>().ok()).filter(|id| *id <= MAX_ID);
    id.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("{} holds no thread id", path.display())))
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
        let journal = store.create("test", "/").unwrap().journal;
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

        let created = store.create("test", "/").unwrap();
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
            assert_eq!(store.create("test", "/").unwrap().thread.id, ThreadId(1));
            store.close();
        }
        std::fs::write(directory.thread_file(7), "not a thread").unwrap();

        let store = Store::open(&directory.0).unwrap();

        assert_eq!(store.create("test", "/").unwrap().thread.id, ThreadId(8));
        assert_eq!(store.create("test", "/").unwrap().thread.id, ThreadId(9));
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
        assert_eq!(store.create("test", "/").unwrap().thread.id, ThreadId(4));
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

    /// A thread kept by `store` that refers to `image`, which it keeps, and the image's file.
    fn showing(directory: &TestDirectory, store: &Store, image: &[u8]) -> (ThreadId, Journal, PathBuf) {
        let StoredThread { thread, journal, .. } = store.create("test", "/").unwrap();
        let attachment = store.keep(thread.id, "image/png", image.to_vec()).unwrap();
        let Attachment::Stored { sha256, .. } = &attachment else { panic!("the image was not stored: {attachment:?}") };
        let file = directory.0.join("content").join(sha256.to_string());
        journal.record(&ThreadEvent::AttachmentAdded { item: ItemId(0), attachment });
        (thread.id, journal, file)
    }

    /// Once the store says a thread is deleted, its file is gone, and so is each content file only it referred to,
    /// and the disk keeps both removals, a crash or a power cut after it bringing back neither: each directory is
    /// synced once it no longer holds them.
    #[tokio::test]
    async fn deleting_a_thread_removes_its_file_and_its_content_and_syncs_their_directories() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (id, journal, image) = showing(&directory, &store, &[7; 1000]);
        content::tests::SYNCED.with_borrow_mut(Vec::clear);

        store.delete(id, &journal).unwrap();

        assert!(!directory.thread_file(id.0).exists(), "the thread's file is still there");
        assert!(!image.exists(), "the image only it referred to is still there");
        let synced = content::tests::SYNCED.take();
        let emptied = [directory.0.join("threads"), directory.0.join("content")].map(|emptied| (emptied, vec![]));
        assert!(emptied.iter().all(|emptied| synced.contains(emptied)), "not synced once emptied: {synced:?}");
        assert!(!journal.record(&ThreadEvent::TurnCompleted), "the thread deleted recorded a change");
        assert!(!directory.thread_file(id.0).exists(), "the change wrote the thread's file back");
        assert!(store.close(), "the store does not say the disk has every change");
    }

    /// The case the outline names: two conversations show the same image, which is one file. Deleting one leaves
    /// the image for the other, and deleting the other takes it, whether the threads were made by this store or
    /// read back by one opened since.
    #[tokio::test]
    async fn an_image_two_threads_show_stays_until_both_are_deleted_whether_or_not_the_store_was_opened_since() {
        for reopened in [false, true] {
            let directory = TestDirectory::new();
            let mut store = Store::open(&directory.0).unwrap();
            let (first, mut first_journal, image) = showing(&directory, &store, &[7; 1000]);
            let (second, mut second_journal, same) = showing(&directory, &store, &[7; 1000]);
            assert_eq!(image, same, "the same image is two files");
            if reopened {
                store.close();
                drop((store, first_journal, second_journal));
                store = Store::open(&directory.0).unwrap();
                [first_journal, second_journal] =
                    [first, second].map(|id| store.resume(store.load(id).unwrap()).journal);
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
            let StoredThread { thread, journal, .. } = store.create("test", "/").unwrap();
            given.push(thread.id.0);
            store.delete(thread.id, &journal).unwrap();
            store.close();
        }
        given.push(Store::open(&directory.0).unwrap().create("test", "/").unwrap().thread.id.0);

        assert_eq!(given, [1, 2, 3]);
        assert_eq!(std::fs::read_to_string(directory.0.join("last-thread")).unwrap(), "2\n", "more than a number kept");
    }

    /// A daemon that stopped after a thread's file was removed, and before its content was, leaves content no thread
    /// refers to, which the next daemon removes. Content a thread file it cannot read refers to stays, as does every
    /// content while a thread file cannot be read at all, since what that refers to is unknown.
    #[tokio::test]
    async fn content_no_thread_file_refers_to_is_swept_and_content_one_it_cannot_load_refers_to_stays() {
        use std::os::unix::fs::PermissionsExt;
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
        let unreadable = directory.thread_file(3);
        std::fs::write(&unreadable, header(3, VERSION)).unwrap();
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();

        let swept_with_one_unreadable = {
            let store = Store::open(&directory.0).unwrap();
            let loaded = store.thread_ids().unwrap().into_iter().map(|id| store.load(id).is_ok()).collect::<Vec<_>>();
            assert_eq!(loaded, [false, false], "a thread file was loaded");
            store.sweep().unwrap();
            orphan.exists()
        };
        std::fs::remove_file(&unreadable).unwrap();
        let store = Store::open(&directory.0).unwrap();
        for id in store.thread_ids().unwrap() {
            let _ = store.load(id);
        }
        store.sweep().unwrap();

        assert!(swept_with_one_unreadable, "content was removed while a thread file could not be read");
        assert!(!orphan.exists(), "content no thread refers to was kept");
        assert!(kept.exists(), "content a thread file of a later version refers to was removed");
    }

    /// A thread deleted as its agent hands it content is never left referring to a file it lacks, nor content left
    /// behind for it: content kept once it is deleted is refused, and nothing written.
    #[tokio::test]
    async fn a_thread_deleted_keeps_no_content() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let StoredThread { thread, journal, .. } = store.create("test", "/").unwrap();
        store.delete(thread.id, &journal).unwrap();

        let refused = store.keep(thread.id, "image/png", vec![7; 1000]);

        assert!(refused.is_err(), "a thread deleted kept content");
        assert_eq!(std::fs::read_dir(directory.0.join("content")).unwrap().count(), 0, "a content file was written");
    }

    /// A file put at a thread file's path by something other than the daemon is never the daemon's to remove: the
    /// thread is not deleted, and says why.
    #[tokio::test]
    async fn a_thread_whose_file_was_replaced_is_not_deleted_and_the_file_put_there_stays() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let StoredThread { thread, journal, .. } = store.create("test", "/").unwrap();
        let staged = directory.0.join("replacement");
        std::fs::write(&staged, header(1, VERSION)).unwrap();
        std::fs::rename(&staged, directory.thread_file(1)).unwrap();

        let refused = store.delete(thread.id, &journal).err().map(|error| error.to_string()).unwrap_or_default();

        assert!(refused.contains("replaced by another"), "the deletion does not say why it was refused: {refused}");
        assert_eq!(std::fs::read_to_string(directory.thread_file(1)).unwrap(), header(1, VERSION));
    }
}
