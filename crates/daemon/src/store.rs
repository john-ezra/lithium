//! The daemon's state on disk, in a directory private to the user:
//!
//! ```text
//! lock                   held by the one daemon using the directory
//! threads/<id>.jsonl     each thread: a header line, then the changes that made it, one per line, only appended
//! content/<sha256>       an image or a long output, kept once however many conversations refer to it
//! last-thread            the highest id a thread has been given, once a thread has been deleted
//! worktrees/<repository>/<branch>
//!                        each Git worktree the daemon made for a thread, by its repository's name and its branch's,
//!                        each made a folder's own name
//! ```
//!
//! A thread's file is its only copy. Loading a thread replays its changes, and every later change is appended,
//! so nothing on disk is ever rewritten. Deleting a thread removes its file, and each content file no other thread
//! refers to, and leaves no other trace of it. `last-thread` holds a number alone, so that the id of a thread deleted
//! is never given again in this directory, though it was the highest. Every entry here is the thing itself, never a
//! link, as the store checks once it holds the lock, and every file is opened without following one, so that what the
//! store reads and writes is only ever what is in the directory itself.

mod content;
mod journal;
mod open_files;

pub(crate) use journal::{Journal, Unrecorded};

use crate::agent::RunsOn;
use content::{Content, sync_directory};
use journal::{FileId, Removal, ThreadFile};
use nullcode_protocol::{Attachment, Choosable, ItemId, Part, SendId, Thread, ThreadEvent, ThreadId, decode, encode};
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
/// that a reader of the same version can do without raises nothing, as a worktree's or a start's in the header, or a
/// message's identifier in the change that it waits: such a reader passes over what it does not know of a line.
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
    /// Where the highest id given is written, and the highest written there, held while it is written.
    last_thread: (PathBuf, Mutex<u64>),
    journals: Mutex<Vec<journal::Shared>>,
    files: Arc<OpenFiles>,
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
    /// What the thread last ran on, as the thread settled it.
    pub runs_on: RunsOn,
    file: ThreadFile,
}

/// A thread as its file holds it, with the journal that records what happens next to that file.
pub(crate) struct StoredThread {
    pub thread: Thread,
    /// The id the thread's next item takes, above every item the thread has had.
    pub next_item: u64,
    /// As [`Origin::started_at`] gives it.
    pub started_at: Option<String>,
    /// The waiting message last handed to the thread's agent, if it still waits: the daemon stopped after handing it
    /// over and before the agent took it up.
    pub handed: Option<ItemId>,
    /// What the thread last ran on, as the thread settled it.
    pub runs_on: RunsOn,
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
    /// What the start that made the thread was named by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    send_id: Option<SendId>,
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
    RanOn(RanOn),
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

/// That the thread runs on `choice` of the `part`, which the program the agent starts next starts on unless the user
/// chooses otherwise, in place of what it ran on before. Only the daemon reads it.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename = "runs_on")]
pub(crate) struct RanOn {
    pub part: Part,
    pub choice: Choosable,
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
        let lock_path = own(directory, "lock", Kind::File)?;
        let (lock, _) = regular(OpenOptions::new().create(true).truncate(false).write(true).mode(0o600), &lock_path)
            .map_err(|error| io::Error::new(error.kind(), format!("lock in it cannot be opened: {error}")))?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("another nullcoded is using the state in {}", directory.display()),
            ),
            TryLockError::Error(error) => error,
        })?;
        let lock = Lock(lock);
        #[cfg(test)]
        if let Some(then) = tests::AFTER_LOCKING.take() {
            then();
        }
        // Checked once, under the lock, so that no other daemon changes them meanwhile.
        let threads = own(directory, "threads", Kind::Directory)?;
        let content = own(directory, "content", Kind::Directory)?;
        let worktrees = own(directory, "worktrees", Kind::Directory)?;
        let last_thread = own(directory, "last-thread", Kind::File)?;
        // What a daemon that died as it wrote `last-thread` left.
        let _ = std::fs::remove_file(incoming(&last_thread));
        let written = read_last_thread(&last_thread)?;
        let highest = thread_ids(&threads)?.into_iter().rev().find(|id| id.0 <= MAX_ID).map_or(0, |id| id.0);
        let next_thread = highest.max(written) + 1;
        let content = Content::open(content)?;
        Ok(Self(Arc::new(Inner {
            threads,
            worktrees,
            content,
            next_thread: AtomicU64::new(next_thread),
            last_thread: (last_thread, Mutex::new(written)),
            journals: Mutex::new(Vec::new()),
            files: Arc::new(files),
            open: RwLock::new(true),
            _lock: lock,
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

    /// Reads every entry among the thread files, each once, and hands `each` the thread that each file named for one
    /// holds, read back as [`Self::load`] says, or why it cannot be, in increasing order of id. What each entry
    /// refers to is taken from the very bytes the thread is loaded from, so that no content a thread is loaded
    /// referring to goes unseen; an entry that cannot be read leaves what is referred to unknown, so that no content
    /// is removed while the daemon runs. Once every entry has been read, the stored content none refers to is
    /// removed, as a daemon that stopped part way through deleting a thread leaves. Returns why which content is
    /// referred to is unknown, if it is, naming no entry whose name is not the daemon's own; the error is the failure
    /// to list the thread files. Blocks on the disk.
    pub(crate) fn load_threads(
        &self,
        mut each: impl FnMut(Result<LoadedThread, LoadError>),
    ) -> io::Result<Option<String>> {
        let mut names = std::fs::read_dir(&self.0.threads)?
            .map(|entry| Ok(entry?.file_name()))
            .collect::<io::Result<Vec<OsString>>>()?;
        names.sort_by_key(|name| thread_id(name).map_or((1, 0), |id| (0, id.0)));
        let mut unread = Unread::default();
        for name in names {
            let path = self.0.threads.join(&name);
            let Some(id) = thread_id(&name) else {
                match read_regular(&path) {
                    Ok(bytes) => self.0.content.note(None, content::mentions(&bytes)),
                    Err(error) => unread.add(None, &error),
                }
                continue;
            };
            let read = self.read(&path);
            let referred = read.as_ref().map(|(_, _, bytes)| content::mentions(bytes)).unwrap_or_default();
            self.0.content.note(Some(id), referred);
            each(match read {
                Ok((file, metadata, bytes)) => Self::loaded(id, path, file, &metadata, bytes),
                Err(error) => {
                    unread.add(Some(&path), &error);
                    Err(LoadError { path, reason: error.to_string() })
                }
            });
        }
        // An entry that came after the listing is no more seen than one that comes after the sweep, which no start
        // can see either, so listing again would close nothing.
        let unknown = unread.reason();
        self.0.content.counted(unknown.is_none());
        if let Err(error) = self.sweep() {
            eprintln!("nullcoded: cannot remove the stored content no thread refers to: {error}");
        }
        Ok(unknown)
    }

    /// Where the daemon makes the worktrees it makes for threads.
    pub(crate) fn worktrees(&self) -> &Path {
        &self.0.worktrees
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
            let given = self
                .0
                .next_thread
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| (next <= MAX_ID).then_some(next + 1));
            let id = ThreadId(given.map_err(|_| io::Error::other(format!("every thread id up to {MAX_ID} is taken")))?);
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
                send_id: Some(send_id),
            };
            let line = encode(&header);
            let metadata = match file.metadata().and_then(|metadata| (&file).write_all(&line).map(|()| metadata)) {
                Ok(metadata) => metadata,
                Err(error) => {
                    // Without its header whole the file is no thread, which the daemon, starting, says of it and
                    // leaves it, whether or not it goes.
                    let _ = std::fs::remove_file(&path);
                    return Err(error);
                }
            };
            // The thread is used only once its file is on disk, so that it is never recorded into a file that is
            // lost, unless the file cannot be taken back: with its header whole it is the thread whenever it is read,
            // so it is the thread this start made, and a start sent again finds it rather than make another.
            if let Err(error) = file.sync_all().and_then(|()| sync_directory(&self.0.threads)) {
                let Err(removal) = std::fs::remove_file(&path) else { return Err(error) };
                eprintln!(
                    "nullcoded: thread {} is started though the disk may not keep its file, which cannot be removed \
                     ({removal}): {error}",
                    id.0
                );
            }
            let (file_id, whole) = (FileId::of(&metadata), line.len() as u64);
            let file = ThreadFile { path, file: Arc::new(file), file_id, length: whole, whole };
            self.0.content.begin(id);
            return Ok(StoredThread {
                thread: Thread {
                    started_by: Some(send_id),
                    worktree: origin.worktree.is_some(),
                    ..Thread::new(id, agent, folder)
                },
                next_item: 0,
                started_at: origin.started_at.clone(),
                handed: None,
                runs_on: RunsOn::default(),
                journal: self.journal(&open, file),
            });
        }
    }

    /// Reads the thread `id` back from its file, as [`Self::load_threads`] does each, noting nothing of what it refers
    /// to.
    #[cfg(test)]
    pub(crate) fn load(&self, id: ThreadId) -> Result<LoadedThread, LoadError> {
        let path = self.thread_path(id);
        match self.read(&path) {
            Ok((file, metadata, bytes)) => Self::loaded(id, path, file, &metadata, bytes),
            Err(error) => Err(LoadError { path, reason: error.to_string() }),
        }
    }

    /// The file at `path` among the thread files, open to read back and append to, with what the system says of it
    /// and all it holds, if it is a regular file of its own. Opening waits on nothing, so that a pipe put there holds
    /// up no start.
    fn read(&self, path: &Path) -> io::Result<(File, std::fs::Metadata, Vec<u8>)> {
        let _open = self.writing()?;
        let (mut file, metadata) = regular(OpenOptions::new().read(true).append(true), path)?;
        journal::set_blocking(&file)?;
        let mut contents = Vec::new();
        file.read_to_end(&mut contents)?;
        Ok((file, metadata, contents))
    }

    /// The thread `id` as `contents`, all that its `file` at `path` held, say, as [`replay`] reads them. A last line
    /// cut short, by a crash in the middle of writing it, is passed over, and cut away once the thread is resumed and
    /// records a change.
    fn loaded(
        id: ThreadId,
        path: PathBuf,
        file: File,
        metadata: &std::fs::Metadata,
        contents: Vec<u8>,
    ) -> Result<LoadedThread, LoadError> {
        let refuse = |reason: String| LoadError { path: path.clone(), reason };
        if id.0 > MAX_ID {
            return Err(refuse(format!("its id is above the largest a thread may have, {MAX_ID}")));
        }
        let file_id = FileId::of(metadata);
        let Replayed { thread, kept, started_at, handed, runs_on, whole } = replay(id, &contents).map_err(refuse)?;
        let ids = thread.items.iter().map(|item| item.id).chain(thread.waiting.iter().map(|message| message.id));
        let next_item = ids.map(|id| id.0 + 1).max().unwrap_or(0);
        let (length, whole) = (contents.len() as u64, whole as u64);
        let file = ThreadFile { path, file: Arc::new(file), file_id, length, whole };
        Ok(LoadedThread { thread, next_item, kept, started_at, handed, runs_on, file })
    }

    /// Goes on recording the thread `loaded` in the file it was read from. Only a thread that will be served is
    /// resumed, so that the store holds no file open that nothing can write to. Once the store has closed, the
    /// thread records nothing, as any thread then does.
    pub(crate) fn resume(&self, loaded: LoadedThread) -> StoredThread {
        let LoadedThread { thread, next_item, started_at, handed, runs_on, file, .. } = loaded;
        let open = self.0.open.read().expect("the store's state is consistent");
        if file.length > file.whole && *open {
            eprintln!("nullcoded: {} ends in a line cut short, which is dropped", file.path.display());
        }
        StoredThread { thread, next_item, started_at, handed, runs_on, journal: self.journal(&open, file) }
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

    /// Removes every stored content file no thread file refers to, unless not every entry among the threads has been
    /// read to see what it refers to. The thread files' directory is synced first, and nothing removed if it cannot
    /// be, so that a thread's removal the last run could not sync is on disk before its content goes, and a power cut
    /// never brings a thread back without it. Blocks on the disk.
    fn sweep(&self) -> io::Result<()> {
        let _open = self.writing()?;
        sync_directory(&self.0.threads)?;
        self.0.content.sweep()
    }

    /// Deletes the thread `id`, whose journal is `journal`, from disk: once its id is written as given, so that no
    /// thread is given it again, its file is removed, as the journal's [`Journal::remove`] says, and its removal
    /// synced to disk, and then, once the disk keeps the removal of the file's last name, each content file no other
    /// thread refers to is removed. A file that was not at its name, or had another, may still be read, so its
    /// content is left for the next start, which reads every entry among the thread files. A crash before the file's
    /// removal is on disk leaves the thread whole, its file being written only by appending; one after leaves at most
    /// content no thread refers to, which the next daemon's [`Self::sweep`] removes. Where the removal cannot be
    /// synced, or a content file cannot be removed, the thread is deleted all the same, and its content left for that
    /// sweep: a power cut may then bring the thread back, whole. The error says why nothing was deleted. Blocks on
    /// the disk.
    pub(crate) fn delete(&self, id: ThreadId, journal: &Journal) -> io::Result<()> {
        let _open = self.writing()?;
        self.write_last_thread()?;
        let removal = journal.remove()?;
        self.0.journals.lock().expect("the list of journals is consistent").retain(|shared| !shared.is(journal));
        match (removal, sync_directory(&self.0.threads)) {
            (Removal::Gone, Ok(())) => self.0.content.forget(id),
            (Removal::Elsewhere, _) => {
                eprintln!(
                    "nullcoded: thread {}'s file was not at its name, or had another, so the stored content it \
                     referred to stays until the daemon starts again",
                    id.0
                );
                self.0.content.hold(id);
            }
            (Removal::Gone, Err(error)) => {
                eprintln!(
                    "nullcoded: cannot sync a thread's removal to disk, so the stored content it referred to stays \
                     until the daemon starts again: {error}"
                );
                self.0.content.hold(id);
            }
        }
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
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&incoming)?;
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

/// The id `last-thread`, at `path`, says was the highest given, or 0 if it is not there. Any other it cannot read an
/// id from is refused, since a guess could give a deleted thread's id to another; it is only ever renamed into
/// place whole, so only something other than the daemon leaves it so.
fn read_last_thread(path: &Path) -> io::Result<u64> {
    let why = match read_regular(path) {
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

/// What an entry the daemon keeps in its state directory is.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Directory,
    File,
}

/// The entry `name` of the state `directory`, a directory made private to the user if it is missing, refused unless
/// it is missing or is itself a `kind`, never a link to one. Every entry the daemon keeps below the state directory
/// is taken from here once, as the store opens and holds the lock, so that nothing the store reaches through it is
/// anywhere else; the error names the entry by the daemon's own name for it.
fn own(directory: &Path, name: &str, kind: Kind) -> io::Result<PathBuf> {
    let path = directory.join(name);
    if kind == Kind::Directory {
        match DirBuilder::new().mode(0o700).create(&path) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
    }
    let refused = |why| Err(io::Error::new(io::ErrorKind::InvalidData, format!("{name} in it is {why}")));
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound && kind == Kind::File => Ok(path),
        Err(error) => Err(io::Error::new(error.kind(), format!("{name} in it cannot be read: {error}"))),
        Ok(there) if there.file_type().is_symlink() => {
            refused("a link, and the daemon reaches nothing in its state through a link")
        }
        Ok(there) if kind == Kind::Directory && !there.is_dir() => refused("not a directory"),
        Ok(there) if kind == Kind::File && !there.is_file() => refused("not a regular file"),
        Ok(_) => Ok(path),
    }
}

/// The file at `path`, opened by `options` without following a link, waiting on nothing, as a pipe would have it
/// wait, and only if it is a regular file, with what the system says of it.
fn regular(options: &mut OpenOptions, path: &Path) -> io::Result<(File, std::fs::Metadata)> {
    let file = options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).map_err(|error| {
        match error.raw_os_error() {
            Some(libc::ELOOP) => io::Error::new(io::ErrorKind::InvalidInput, "it is a link"),
            _ => error,
        }
    })?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "it is not a regular file"));
    }
    Ok((file, metadata))
}

/// All that the regular file at `path` holds, read as [`regular`] opens it.
fn read_regular(path: &Path) -> io::Result<Vec<u8>> {
    let (mut file, _) = regular(OpenOptions::new().read(true), path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The entries among the thread files that could not be read, as the log may name them: the first whose name is
/// the daemon's own, a thread's, by its path, and the rest, whose names are the user's, only by how many.
#[derive(Default)]
struct Unread {
    named: Option<String>,
    others: usize,
}

impl Unread {
    /// Notes an entry that could not be read, for `error`, at `own` if its name is a thread's.
    fn add(&mut self, own: Option<&PathBuf>, error: &io::Error) {
        match own {
            Some(path) if self.named.is_none() => self.named = Some(format!("{}: {error}", path.display())),
            Some(_) => {}
            None => self.others += 1,
        }
    }

    fn reason(&self) -> Option<String> {
        let others = match self.others {
            0 => None,
            1 => Some("an entry among the thread files that is named for no thread cannot be read".to_owned()),
            count => {
                Some(format!("{count} entries among the thread files that are named for no thread cannot be read"))
            }
        };
        match (&self.named, others) {
            (Some(named), Some(others)) => Some(format!("{named}; and {others}")),
            (named, others) => named.clone().or(others),
        }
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
    kept: Option<String>,
    started_at: Option<String>,
    handed: Option<ItemId>,
    runs_on: RunsOn,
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
    let mut thread = Thread { started_by: header.send_id, worktree, ..Thread::new(id, header.agent, header.folder) };
    let (mut kept, mut handed, mut runs_on) = (None, None, RunsOn::default());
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
            Change::RanOn(RanOn { part, choice }) => runs_on.set(part, Some(choice)),
        }
    }
    let handed = handed.filter(|handed| thread.waiting.iter().any(|message| message.id == *handed));
    Ok(Replayed { thread, kept, started_at, handed, runs_on, whole })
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
    use nullcode_protocol::{Item, ItemId, ItemKind, ItemState};

    thread_local! {
        /// What a store opened on this thread does once it holds its directory's lock, if anything.
        pub(super) static AFTER_LOCKING: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::RefCell::new(None) };
    }
    use std::sync::atomic::AtomicU32;
    use std::time::Duration;

    /// The most a path inside a [`TestDirectory`] may add to its own, so that a socket may be bound at it: the state
    /// directory's `threads/` and a thread's file among it.
    const LONGEST_INSIDE: usize = 32;

    /// The longest a test directory's own path may be, so that a socket at any path inside it fits: macOS allows a
    /// socket's path 104 bytes with the zero that ends it, and Linux 108.
    const LONGEST_DIRECTORY: usize = 104 - 1 - LONGEST_INSIDE;

    /// A test's state directory, `0`, which is left for the store to make, inside a directory of the test's own that
    /// goes, with all it holds, once the test is done, so that whatever the test keeps [beside](Self::beside) the
    /// state goes with it. Both are named with every link resolved, as the system and Git name them, so that a test's
    /// paths compare with theirs where the temporary directory is reached through a link, as macOS's is. The test's
    /// own is in the temporary directory or, where a socket's path in it could be too long for the system, in `/tmp`,
    /// so that a socket may be bound at any path of up to [`LONGEST_INSIDE`] bytes in it, whatever `TMPDIR` is.
    pub(crate) struct TestDirectory(pub PathBuf, PathBuf);

    impl TestDirectory {
        pub(crate) fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!("nullcoded-store-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let resolved =
                |directory: &Path| std::fs::canonicalize(directory).expect("the temporary directory is there");
            let mut own = resolved(&std::env::temp_dir()).join(&name);
            if own.as_os_str().len() > LONGEST_DIRECTORY {
                own = resolved(Path::new("/tmp")).join(name);
            }
            std::fs::create_dir(&own).unwrap();
            Self(own.join("state"), own)
        }

        /// A path named `name` outside the state directory, which goes with the test directory.
        pub(crate) fn beside(&self, name: &str) -> PathBuf {
            self.1.join(name)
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

    /// How many thread files in `directory` this process holds open, by the file the system says each of its
    /// descriptors is open on.
    pub(crate) fn held_open(directory: &TestDirectory) -> usize {
        // The system names each file by its path with every link resolved, as a temporary directory on macOS has one.
        let threads = std::fs::canonicalize(directory.0.join("threads")).unwrap();
        let descriptors = std::fs::read_dir("/dev/fd").unwrap().flatten();
        let numbers = descriptors.filter_map(|descriptor| descriptor.file_name().to_str()?.parse::<i32>().ok());
        numbers.filter_map(open_on).filter(|file| file.starts_with(&threads)).count()
    }

    /// The file the descriptor `fd` of this process is open on, if it is open.
    #[cfg(target_os = "linux")]
    fn open_on(fd: i32) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/self/fd/{fd}")).ok()
    }

    /// The file the descriptor `fd` of this process is open on, if it is open.
    #[cfg(target_os = "macos")]
    fn open_on(fd: i32) -> Option<PathBuf> {
        use std::os::unix::ffi::OsStrExt;
        let mut path = [0u8; libc::PATH_MAX as usize];
        // SAFETY: F_GETPATH writes at most PATH_MAX bytes, a path ended by a zero byte, into the buffer.
        if unsafe { libc::fcntl(fd, libc::F_GETPATH, path.as_mut_ptr()) } == -1 {
            return None;
        }
        let path = std::ffi::CStr::from_bytes_until_nul(&path).ok()?;
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())))
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.1);
        }
    }

    /// The store in `directory`, opened and started as a daemon starts it, every thread file read and none kept.
    pub(crate) fn started(directory: &TestDirectory) -> Store {
        let store = Store::open(&directory.0).unwrap();
        store.load_threads(drop).unwrap();
        store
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
            started_by: None,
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
                    send_id: None,
                },
                Item {
                    id: ItemId(1),
                    kind: ItemKind::AssistantText,
                    text: "Hello there.".to_owned(),
                    attachments: Vec::new(),
                    state: ItemState::Complete,
                    request: None,
                    questions: None,
                    send_id: None,
                },
            ],
            waiting: Vec::new(),
            running_turn: None,
            head: None,
            worktree: false,
            terminal: false,
            settings: Default::default(),
            limits: nullcode_protocol::Limits::NotYetKnown,
            offer: Default::default(),
            chosen: Default::default(),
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
        let header = format!(
            "{{\"format\":\"nullcode-thread\",\"version\":{VERSION},\"id\":1,\"agent\":\"test\",\"folder\":\"/\",\"send_id\":\"{send_id}\"}}\n"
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

        let send_id = SendId::new().unwrap();
        let created = store.create("test", "/", &started, SendId::new().unwrap()).unwrap();
        let without = store.create("test", "/", &Origin::default(), send_id).unwrap();
        store.close();
        drop(store);

        assert_eq!((created.started_at.as_deref(), without.started_at), (Some(commit.as_str()), None));
        let first = std::fs::read_to_string(directory.thread_file(1)).unwrap();
        assert!(first.lines().next().unwrap().contains(&format!("\"started_at\":\"{commit}\"")), "{first}");
        let named = header(2, VERSION).replace("}\n", &format!(",\"send_id\":\"{send_id}\"}}\n"));
        assert_eq!(std::fs::read_to_string(directory.thread_file(2)).unwrap(), named);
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
            std::fs::write(directory.0.join("threads").join(name), header(1, VERSION)).unwrap();
        }

        let mut loaded = Vec::new();
        store.load_threads(|thread| loaded.push(thread.map(|thread| thread.thread.id).ok())).unwrap();

        assert_eq!(loaded, [Some(ThreadId(1))]);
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

    /// A start refused once it holds the directory gives it up at once, even while a program this process started
    /// as it held it still holds a copy of its lock, so that the start that follows is not refused for a daemon in
    /// the way.
    #[test]
    fn a_start_refused_once_it_holds_the_directory_gives_it_up_even_while_a_program_is_starting() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        std::fs::write(directory.0.join("last-thread"), b"twelve\n").unwrap();
        let starting = std::rc::Rc::new(std::cell::RefCell::new(None));
        let started = starting.clone();
        AFTER_LOCKING.set(Some(Box::new(move || *started.borrow_mut() = Some(Starting::new()))));

        let refused = Store::open(&directory.0).is_err();
        std::fs::write(directory.0.join("last-thread"), b"12\n").unwrap();
        let reopened = Store::open(&directory.0).map(drop);
        starting.take().expect("the hook ran").let_go();

        assert!(refused, "the damaged last-thread was taken");
        assert!(reopened.is_ok(), "the refused start still held the directory: {:?}", reopened.err());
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
        let StoredThread { thread, journal, .. } =
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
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
        let store = started(&directory);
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
            let mut loaded = Vec::new();
            store.load_threads(|thread| loaded.push(thread.is_ok())).unwrap();
            assert_eq!(loaded, [false, false], "a thread file was loaded");
            orphan.exists()
        };
        std::fs::remove_file(&unreadable).unwrap();
        started(&directory);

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
        let StoredThread { thread, journal, .. } =
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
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
        let StoredThread { thread, journal, .. } =
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let staged = directory.0.join("replacement");
        std::fs::write(&staged, header(1, VERSION)).unwrap();
        std::fs::rename(&staged, directory.thread_file(1)).unwrap();

        let refused = store.delete(thread.id, &journal).err().map(|error| error.to_string()).unwrap_or_default();

        assert!(refused.contains("replaced by another"), "the deletion does not say why it was refused: {refused}");
        assert_eq!(std::fs::read_to_string(directory.thread_file(1)).unwrap(), header(1, VERSION));
    }

    /// A new thread's file that the disk may not keep, as when its directory cannot be synced, and that cannot be taken
    /// back is the thread started, since its header is whole and the daemon, starting, reads it as the thread: the
    /// start is not refused, to be sent again and make a second file with its identifier, and the thread it is is the
    /// one the next daemon loads.
    #[test]
    fn a_new_threads_file_that_cannot_be_taken_back_is_the_thread_started() {
        let directory = TestDirectory::new();
        let store = started(&directory);
        let threads = directory.0.join("threads");
        let send_id = SendId::new().unwrap();
        content::tests::FAILING.set(Some(threads.clone()));
        content::tests::SEALED_ON_FAILING.set(true);
        let created = store.create("test", "/", &Origin::default(), send_id).map(|stored| stored.thread.id);
        content::tests::FAILING.set(None);
        content::tests::SEALED_ON_FAILING.set(false);
        std::fs::set_permissions(&threads, std::fs::Permissions::from_mode(0o700)).unwrap();
        store.close();
        drop(store);
        let mut loaded = Vec::new();
        Store::open(&directory.0).unwrap().load_threads(|thread| loaded.push(thread.unwrap().thread)).unwrap();

        let started: Vec<ThreadId> =
            loaded.iter().filter(|thread| thread.started_by == Some(send_id)).map(|thread| thread.id).collect();
        assert_eq!(created.ok(), Some(ThreadId(1)));
        assert_eq!(started, [ThreadId(1)]);
    }

    /// A deletion whose thread's removal the disk may not keep, as when its directory cannot be synced, removes no
    /// content, since a power cut could bring the thread back, and it must come back whole; the thread is still
    /// deleted, and the next daemon to start removes the content if the thread did not come back.
    #[tokio::test]
    async fn a_deletion_the_disk_may_not_keep_leaves_the_content_for_the_next_start() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (id, journal, image) = showing(&directory, &store, &[7; 1000]);
        content::tests::FAILING.set(Some(directory.0.join("threads")));

        let deleted = store.delete(id, &journal);
        content::tests::FAILING.set(None);

        assert!(deleted.is_ok(), "the thread was not taken as deleted: {deleted:?}");
        assert!(!directory.thread_file(id.0).exists(), "the thread's file is still there");
        assert!(image.exists(), "the content went before the thread's removal was on disk");
        store.close();
        drop((store, journal));
        started(&directory);
        assert!(!image.exists(), "the next start kept content no thread refers to");
    }

    /// A deletion is sure of its thread's file only when it removed that very file, its last name: one whose file
    /// has gone from its name, as renamed, or that has another name, as a link made by hand, may still be read, so it
    /// removes no content, the thread being deleted all the same, and the next start, which reads every entry, sees
    /// what the file refers to wherever it is among the thread files.
    #[tokio::test]
    async fn a_deletion_whose_file_is_elsewhere_or_has_another_name_removes_no_content() {
        for elsewhere in ["renamed", "linked"] {
            let directory = TestDirectory::new();
            let store = started(&directory);
            let (id, journal, image) = showing(&directory, &store, &[7; 1000]);
            let saved = directory.0.join("threads").join("saved.jsonl");
            match elsewhere {
                "renamed" => std::fs::rename(directory.thread_file(id.0), &saved).unwrap(),
                _ => std::fs::hard_link(directory.thread_file(id.0), &saved).unwrap(),
            }

            let deleted = store.delete(id, &journal);
            let kept = image.exists();
            store.close();
            drop((store, journal));
            started(&directory);

            assert!(deleted.is_ok(), "{elsewhere}: the thread was not taken as deleted: {deleted:?}");
            assert!(!directory.thread_file(id.0).exists(), "{elsewhere}: the thread's file is still at its name");
            assert!(kept, "{elsewhere}: the content its file still refers to was removed");
            assert!(image.exists(), "{elsewhere}: the next start removed content a thread file refers to");
        }
    }

    /// A start removes content only once the disk keeps what the thread files' directory holds, so that a removal
    /// the last run could not sync is on disk before the content it referred to goes: a start whose sync of it fails
    /// removes nothing, and the next whose sync holds removes what no thread refers to.
    #[tokio::test]
    async fn a_start_removes_content_only_once_the_disk_keeps_the_thread_files_as_they_are() {
        let directory = TestDirectory::new();
        let store = started(&directory);
        let (id, journal, image) = showing(&directory, &store, &[7; 1000]);
        content::tests::FAILING.set(Some(directory.0.join("threads")));
        store.delete(id, &journal).unwrap();
        store.close();
        drop((store, journal));

        started(&directory);
        let kept_unsynced = image.exists();
        content::tests::FAILING.set(None);
        content::tests::SYNCED.with_borrow_mut(Vec::clear);
        started(&directory);

        assert!(kept_unsynced, "a start that could not sync the thread files' directory removed content");
        assert!(!image.exists(), "a start whose sync held kept content no thread refers to");
        let synced: Vec<PathBuf> = content::tests::SYNCED.take().into_iter().map(|(synced, _)| synced).collect();
        assert_eq!(synced, [directory.0.join("threads"), directory.0.join("content")]);
    }

    /// Content that cannot be removed as its last thread is deleted leaves the thread deleted, and the next daemon to
    /// start removes it, as it refers to nothing.
    #[tokio::test]
    async fn content_that_cannot_be_removed_leaves_the_thread_deleted_and_is_removed_at_the_next_start() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (id, journal, image) = showing(&directory, &store, &[7; 1000]);
        let content = directory.0.join("content");
        std::fs::set_permissions(&content, std::fs::Permissions::from_mode(0o500)).unwrap();

        let deleted = store.delete(id, &journal);
        std::fs::set_permissions(&content, std::fs::Permissions::from_mode(0o700)).unwrap();

        assert!(deleted.is_ok(), "the thread was not taken as deleted: {deleted:?}");
        assert!(!directory.thread_file(id.0).exists(), "the thread's file is still there");
        assert!(image.exists(), "the content was removed after all");
        store.close();
        drop((store, journal));
        started(&directory);
        assert!(!image.exists(), "the next start kept content no thread refers to");
    }

    /// Once every id has been given, a start is refused and takes none, so `last-thread`, written as a thread is
    /// deleted, holds an id its reader takes, and the daemon starts again on the state.
    #[tokio::test]
    async fn a_start_refused_for_want_of_an_id_takes_none_and_the_state_opens_again() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        std::fs::write(directory.0.join("last-thread"), format!("{}\n", MAX_ID - 1)).unwrap();
        let store = Store::open(&directory.0).unwrap();
        let StoredThread { thread, journal, .. } =
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let refused = [(); 2].map(|()| store.create("test", "/", &Origin::default(), SendId::new().unwrap()).is_err());

        store.delete(thread.id, &journal).unwrap();
        store.close();
        drop((store, journal));

        assert_eq!((thread.id.0, refused), (MAX_ID, [true, true]));
        assert_eq!(std::fs::read_to_string(directory.0.join("last-thread")).unwrap(), format!("{MAX_ID}\n"));
        assert!(Store::open(&directory.0).is_ok(), "the state no longer opens");
    }

    /// The store opens nothing in its directory through a link, whatever the link leads to: not its lock, a thread's
    /// file, `last-thread`, or a file it writes before renaming it into place.
    #[tokio::test]
    async fn nothing_in_the_state_directory_is_opened_through_a_link() {
        let link = |target: &Path, at: &Path| std::os::unix::fs::symlink(target, at).unwrap();
        let victim = |directory: &TestDirectory| {
            let victim = directory.beside("victim");
            std::fs::write(&victim, b"the user's own\n").unwrap();
            victim
        };
        let mut wrong = Vec::new();

        let directory = TestDirectory::new();
        let target = victim(&directory);
        std::fs::create_dir_all(&directory.0).unwrap();
        link(&target, &directory.0.join("lock"));
        if Store::open(&directory.0).is_ok() {
            wrong.push("the lock was opened through a link");
        }

        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let held = directory.beside("held");
        std::fs::write(&held, b"5\n").unwrap();
        link(&held, &directory.0.join("last-thread"));
        if Store::open(&directory.0).is_ok() {
            wrong.push("last-thread was read through a link");
        }

        let directory = TestDirectory::new();
        let target = victim(&directory);
        let store = Store::open(&directory.0).unwrap();
        let StoredThread { thread, journal, .. } =
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        link(&target, &directory.0.join("last-thread.incoming"));
        let deleted = store.delete(thread.id, &journal);
        if deleted.is_ok() || std::fs::read(&target).unwrap() != b"the user's own\n" {
            wrong.push("last-thread was written through a link");
        }

        let directory = TestDirectory::new();
        let target = victim(&directory);
        let (store, thread) = (Store::open(&directory.0).unwrap(), ThreadId(1));
        store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        link(&target, &directory.0.join("content").join(".incoming-0"));
        let kept = store.keep(thread, "image/png", vec![7; 1000]);
        if kept.is_ok() || std::fs::read(&target).unwrap() != b"the user's own\n" {
            wrong.push("content was written through a link");
        }

        let directory = TestDirectory::new();
        let thread = directory.beside("thread");
        std::fs::write(&thread, header(1, VERSION)).unwrap();
        std::fs::create_dir_all(directory.0.join("threads")).unwrap();
        link(&thread, &directory.thread_file(1));
        if Store::open(&directory.0).unwrap().load(ThreadId(1)).is_ok() {
            wrong.push("a thread's file was loaded through a link");
        }

        assert_eq!(wrong, Vec::<&str>::new());
    }

    /// Below the state directory, whose own path is the user's, every entry the daemon keeps is the thing itself,
    /// never a link, and of the kind the daemon makes; a start that finds otherwise is refused, naming the entry, and
    /// reaches nothing where it leads. Content is trusted to be there only as a file of its own.
    #[tokio::test]
    async fn below_the_state_directory_nothing_is_a_link_or_of_another_kind_and_a_start_says_which() {
        let elsewhere = |directory: &TestDirectory| {
            let elsewhere = directory.beside("elsewhere");
            std::fs::create_dir_all(&elsewhere).unwrap();
            for name in [".incoming-0", "1.jsonl", &"a".repeat(64)] {
                std::fs::write(elsewhere.join(name), b"the user's own\n").unwrap();
            }
            elsewhere
        };
        let untouched = |elsewhere: &Path| {
            let mut names: Vec<_> =
                std::fs::read_dir(elsewhere).unwrap().map(|entry| entry.unwrap().file_name()).collect();
            names.sort();
            names.len() == 3 && std::fs::read(elsewhere.join("1.jsonl")).unwrap() == b"the user's own\n"
        };
        let mut wrong = Vec::new();
        for name in ["threads", "content", "worktrees", "lock", "last-thread"] {
            let directory = TestDirectory::new();
            std::fs::create_dir_all(&directory.0).unwrap();
            let target = elsewhere(&directory);
            let link = if name == "lock" || name == "last-thread" { target.join("1.jsonl") } else { target.clone() };
            std::os::unix::fs::symlink(&link, directory.0.join(name)).unwrap();
            match Store::open(&directory.0) {
                Ok(_) => wrong.push(format!("{name}, a link, was taken")),
                Err(error) if !error.to_string().starts_with(&format!("{name} in it is a link")) => {
                    wrong.push(format!("{name}, a link, was refused without being named: {error}"))
                }
                Err(_) => {}
            }
            if !untouched(&target) {
                wrong.push(format!("what {name} led to was changed"));
            }
        }
        for (name, kind) in [("threads", "a directory"), ("content", "a directory"), ("lock", "a regular file")] {
            let directory = TestDirectory::new();
            std::fs::create_dir_all(&directory.0).unwrap();
            let path = directory.0.join(name);
            match kind {
                "a directory" => std::fs::write(&path, b"").unwrap(),
                _ => assert_eq!(
                    unsafe {
                        libc::mkfifo(
                            std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap().as_ptr(),
                            0o600,
                        )
                    },
                    0
                ),
            }
            let (opened, opening) = std::sync::mpsc::channel();
            let at = directory.0.clone();
            std::thread::spawn(move || opened.send(Store::open(&at).map(|_| ()).map_err(|error| error.to_string())));
            match opening.recv_timeout(Duration::from_secs(120)) {
                Err(_) => wrong.push(format!("{name}, not {kind}, held the start")),
                Ok(Ok(())) => wrong.push(format!("{name}, not {kind}, was taken")),
                Ok(Err(error)) if error != format!("{name} in it is not {kind}") => {
                    wrong.push(format!("{name}, not {kind}, was refused without being named: {error}"))
                }
                Ok(Err(_)) => {}
            }
        }

        // The state directory itself may be reached however the user chose.
        let directory = TestDirectory::new();
        let real = directory.beside("real");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &directory.0).unwrap();
        if let Err(error) = Store::open(&directory.0) {
            wrong.push(format!("a state directory reached through a link was refused: {error}"));
        }

        // A link at a content file's name is never taken for the content, nor written through.
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let thread = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().thread.id;
        let bytes = vec![7; 1000];
        let Attachment::Stored { sha256, .. } = store.keep(thread, "image/png", bytes.clone()).unwrap() else {
            panic!("the image was not stored")
        };
        let target = elsewhere(&directory);
        let named = directory.0.join("content").join(sha256.to_string());
        std::fs::remove_file(&named).unwrap();
        std::os::unix::fs::symlink(target.join("1.jsonl"), &named).unwrap();
        store.keep(thread, "image/png", bytes.clone()).unwrap();
        if std::fs::symlink_metadata(&named).unwrap().is_symlink() || std::fs::read(&named).unwrap() != bytes {
            wrong.push("a link at a content file's name was taken for the content".to_owned());
        }
        if !untouched(&target) {
            wrong.push("a link at a content file's name was written through".to_owned());
        }

        assert_eq!(wrong, Vec::<String>::new());
    }

    /// What the store writes to its log names only entries whose names are the daemon's own: one among the thread
    /// files that it cannot read is named if it is named for a thread, and else only counted, since its name is the
    /// user's.
    #[tokio::test]
    async fn the_log_names_an_entry_among_the_thread_files_only_if_its_name_is_the_daemons_own() {
        use std::os::unix::fs::PermissionsExt;
        let unknown = |names: &[&str]| {
            let directory = TestDirectory::new();
            std::fs::create_dir_all(directory.0.join("threads")).unwrap();
            for name in names {
                let path = directory.0.join("threads").join(name);
                std::fs::write(&path, header(1, VERSION)).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
            }
            Store::open(&directory.0).unwrap().load_threads(drop).unwrap().unwrap_or_default()
        };

        let foreign = unknown(&["MARKER-private", "MARKER-other"]);
        let own = unknown(&["MARKER-private", "4.jsonl"]);

        assert!(!foreign.contains("MARKER") && foreign.contains('2'), "{foreign}");
        assert!(!own.contains("MARKER") && own.contains("4.jsonl"), "{own}");
    }

    /// A `last-thread` the daemon cannot read an id from is refused, since a guess could give a deleted thread's id
    /// to another, and the refusal says what the user can do. What a daemon that died as it wrote the file left
    /// beside it is removed, and the file read as it was.
    #[tokio::test]
    async fn a_damaged_last_thread_is_refused_saying_what_to_do_and_one_left_half_written_is_passed_over() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        std::fs::write(directory.0.join("last-thread"), b"twelve\n").unwrap();

        let refused = Store::open(&directory.0).err().map(|error| error.to_string()).unwrap_or_default();

        assert!(refused.contains("last-thread"), "the refusal does not name the file: {refused}");
        assert!(refused.contains("put back the highest id"), "the refusal does not say what to do: {refused}");
        std::fs::write(directory.0.join("last-thread"), b"12\n").unwrap();
        std::fs::write(directory.0.join("last-thread.incoming"), b"1").unwrap();
        let store = Store::open(&directory.0).unwrap();
        assert!(!directory.0.join("last-thread.incoming").exists(), "what was left half written is still there");
        assert_eq!(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().thread.id,
            ThreadId(13)
        );
    }

    /// Two threads that share an image, deleted at once, take it only once neither is left, however the two
    /// deletions fall.
    #[tokio::test]
    async fn an_image_two_threads_share_goes_once_both_are_deleted_at_once() {
        for round in 0..50 {
            let directory = TestDirectory::new();
            let store = started(&directory);
            let (first, first_journal, image) = showing(&directory, &store, &[7; 1000]);
            let (second, second_journal, _) = showing(&directory, &store, &[7; 1000]);

            std::thread::scope(|scope| {
                scope.spawn(|| store.delete(first, &first_journal).unwrap());
                scope.spawn(|| store.delete(second, &second_journal).unwrap());
            });

            assert!(!image.exists(), "round {round}: the image outlived both threads");
        }
    }

    /// A thread that keeps an image as another that refers to it is deleted is never left referring to a file it
    /// lacks, however the two fall.
    #[tokio::test]
    async fn content_kept_as_another_thread_with_it_is_deleted_stays() {
        for round in 0..50 {
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let (deleted, journal, image) = showing(&directory, &store, &[7; 1000]);
            let keeping = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().thread.id;

            std::thread::scope(|scope| {
                scope.spawn(|| store.delete(deleted, &journal).unwrap());
                scope.spawn(|| store.keep(keeping, "image/png", vec![7; 1000]).unwrap());
            });

            assert!(image.exists(), "round {round}: the image a thread had just kept was removed");
        }
    }
}
