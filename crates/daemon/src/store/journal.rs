use super::open_files::OpenFiles;
use super::{Change, HandedOver, Kept, RanOn};
use nullcode_protocol::{Choosable, ItemId, Part, ThreadEvent, encode};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

/// How long appended text waits to be joined by the appends after it before it is written. A reply streams as
/// many small appends, and a line for each would keep many times more framing than text; a crash loses at most
/// this much of a reply that it cut off anyway.
pub(crate) const COMBINE_FOR: Duration = Duration::from_secs(1);

/// A thread's file, to which the thread's changes are appended.
///
/// Each change is written as it is recorded, bar held-back appends, so a crash of the daemon loses nothing else:
/// the kernel has it. The file is synced to disk only when the store closes, and only if this daemon has written to
/// it since it was last synced. A sync costs the filesystem a fixed amount whatever it syncs, measured at 64 KiB
/// counted and about 140 KB on the device on btrfs, so syncing each turn would write many times what a short turn
/// keeps; between closes, the filesystem's own writeback brings the file to disk within its interval, 30 seconds by
/// default on Linux, whether or not the file is open.
///
/// The file is open only while [`OpenFiles`] holds it. Once closed, it is opened again by its path for the next
/// write, but only if it is still the file the journal wrote, the same file at the length the journal left it, so
/// that a file put at the path or changed by something else since is never written to.
pub(crate) struct Journal(Arc<Mutex<Open>>);

/// What a journal writes its lines to: a thread's file, which only grows but for being cut back to its whole lines.
/// Tests stand a failing file in for it.
pub(super) trait Target: Send + Sync {
    fn cut(&self, length: u64) -> io::Result<()>;
    fn append(&self, bytes: &[u8]) -> Result<(), Unwritten>;
    fn sync(&self) -> io::Result<()>;
}

/// Which file a thread's file is: one put at its path in its place is another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FileId {
    device: u64,
    inode: u64,
}

impl FileId {
    pub(super) fn of(metadata: &Metadata) -> Self {
        Self { device: metadata.dev(), inode: metadata.ino() }
    }
}

/// What removing a journal's file came to.
#[derive(Debug, PartialEq)]
pub(super) enum Removal {
    /// The file is gone: it was removed at its path, which was its only name.
    Gone,
    /// The file was not at its path, or had another name besides, so it may still be read there.
    Elsewhere,
}

/// A thread's file as the store read or made it: open, which file it is, its length, and how much of that is whole
/// lines, any part of a line after them having been cut short by a crash.
pub(super) struct ThreadFile {
    pub path: PathBuf,
    pub file: Arc<dyn Target>,
    pub file_id: FileId,
    pub length: u64,
    pub whole: u64,
}

/// Why a change that holds only once the file has it was not recorded.
#[derive(Debug, PartialEq)]
pub(crate) enum Unrecorded {
    /// The store has closed, as it does when the daemon stops, or the thread has been deleted.
    Closed,
    /// Writing the file failed, as this says, in words for the user.
    Failed(String),
}

/// An append that failed after its first `landed` bytes reached the file.
pub(super) struct Unwritten {
    pub landed: usize,
    pub error: io::Error,
}

impl Target for File {
    fn cut(&self, length: u64) -> io::Result<()> {
        self.set_len(length)
    }

    fn append(&self, bytes: &[u8]) -> Result<(), Unwritten> {
        let (mut file, mut landed) = (self, 0);
        while landed < bytes.len() {
            match file.write(&bytes[landed..]) {
                Ok(0) => return Err(Unwritten { landed, error: io::ErrorKind::WriteZero.into() }),
                Ok(count) => landed += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(Unwritten { landed, error }),
            }
        }
        Ok(())
    }

    fn sync(&self) -> io::Result<()> {
        self.sync_data()
    }
}

/// The store's hold on a journal, which lasts until the store closes, so that closing writes the file of every thread
/// the store has opened, and syncs each this daemon has changed, whether or not anything still holds the thread or
/// its file is still open. A daemon that stops lets its threads go as it stops taking clients, before its store
/// closes.
pub(super) struct Shared(Arc<Mutex<Open>>);

/// How long a journal whose last write failed waits before trying again, if no change comes first.
const RETRY_AFTER: Duration = Duration::from_secs(1);

struct Open {
    path: PathBuf,
    file_id: FileId,
    files: Arc<OpenFiles>,
    /// The key the journal's file is held open under.
    key: u64,
    /// The file's length as the journal left it.
    length: u64,
    /// The file's length up to the end of the last line known to have been written whole. Beyond it lies part of a
    /// line, torn by a crash or left by a failed write, if the file is longer.
    whole: u64,
    /// Whether the journal has changed the file since it was last synced to disk.
    unsynced: bool,
    /// The lines recorded and not yet known to be in the file, in order. However long writing fails, they are no
    /// more than the part of the thread the daemon holds anyway.
    pending: Vec<u8>,
    /// Why the last write failed, if it did, so the file lacks changes clients have seen.
    behind: Option<String>,
    /// Whether a timer will try the write again.
    retrying: bool,
    /// Set when the store closes: nothing more is recorded or written.
    closed: bool,
    /// Text appended to one item and not yet a line.
    run: Option<Run>,
    /// How many runs have begun, so a run's timer can tell whether its run is still the one held back.
    runs: u64,
}

struct Run {
    item: ItemId,
    text: String,
}

impl Journal {
    /// A journal for `file`, which `files` holds open for it until it closes the file to make room for another.
    pub(super) fn new(file: ThreadFile, files: Arc<OpenFiles>) -> (Self, Shared) {
        let ThreadFile { path, file, file_id, length, whole } = file;
        let key = files.key();
        files.hold(key, file);
        let open = Open {
            path,
            file_id,
            files,
            key,
            length,
            whole,
            unsynced: false,
            pending: Vec::new(),
            behind: None,
            retrying: false,
            closed: false,
            run: None,
            runs: 0,
        };
        let open = Arc::new(Mutex::new(open));
        let shared = Shared(open.clone());
        (Self(open), shared)
    }

    /// Records `event` in the file. Consecutive appends to one item are held back and written as one change: when
    /// any other change is recorded, once [`COMBINE_FOR`] has passed since the first of them, or when the store
    /// closes. A write that fails loses nothing: what it held is written, whole and in order, by the next write
    /// that succeeds, tried with the next change, a run's end, every [`RETRY_AFTER`], and at close. Returns false,
    /// recording nothing, once the store has closed. Must be called inside a Tokio runtime.
    pub(crate) fn record(&self, event: &ThreadEvent) -> bool {
        let mut open = lock(&self.0);
        if open.closed {
            return false;
        }
        if let ThreadEvent::TextAppended { item, text } = event
            && let Some(run) = open.run.as_mut().filter(|run| run.item == *item)
        {
            run.text.push_str(text);
            return true;
        }
        open.end_run();
        if let ThreadEvent::TextAppended { item, text } = event {
            open.run = Some(Run { item: *item, text: text.clone() });
            open.runs += 1;
            let run = open.runs;
            later(Arc::downgrade(&self.0), COMBINE_FOR, move |journal, open| {
                if open.runs == run {
                    open.end_run();
                    catch_up(journal, open);
                }
            });
        } else {
            open.pending.extend(encode(&Change::Thread(event.clone())));
        }
        catch_up(&Arc::downgrade(&self.0), &mut open);
        true
    }

    /// Records `kept`, what the thread's agent asked to keep, in the file, in its place among the changes. Returns
    /// false, recording nothing, once the store has closed. Must be called inside a Tokio runtime.
    pub(crate) fn keep(&self, kept: &str) -> bool {
        let mut open = lock(&self.0);
        if open.closed {
            return false;
        }
        open.end_run();
        open.pending.extend(encode(&Change::Kept(Kept { kept: kept.to_owned() })));
        catch_up(&Arc::downgrade(&self.0), &mut open);
        true
    }

    /// Records that the thread runs on `choice` of the `part`, in its place among the changes. Returns false, recording
    /// nothing, once the store has closed. Must be called inside a Tokio runtime.
    pub(crate) fn run_on(&self, part: Part, choice: &Choosable) -> bool {
        let mut open = lock(&self.0);
        if open.closed {
            return false;
        }
        open.end_run();
        open.pending.extend(encode(&Change::RanOn(RanOn { part, choice: choice.clone() })));
        catch_up(&Arc::downgrade(&self.0), &mut open);
        true
    }

    /// Records that the daemon is handing the waiting message `message` to the thread's agent, in its place among the
    /// changes, once the file has it, or else says why not, as [`Self::record_whole`] does. Must be called inside a
    /// Tokio runtime.
    pub(crate) fn hand_over(&self, message: ItemId) -> Result<(), String> {
        self.write_whole(&Change::HandedOver(HandedOver { message })).map_err(|unrecorded| match unrecorded {
            Unrecorded::Closed => "the daemon is stopping".to_owned(),
            Unrecorded::Failed(why) => why,
        })
    }

    /// Records `event`, a change that holds only once the file has it, as a message the thread takes does, in its
    /// place among the changes, once the file has it whole; or else records nothing of it, now or later, and says why
    /// not: the store has closed, or writing the file failed. What was recorded before it is written as
    /// [`Self::record`] says, whatever comes of it. Must be called inside a Tokio runtime.
    pub(crate) fn record_whole(&self, event: &ThreadEvent) -> Result<(), Unrecorded> {
        self.write_whole(&Change::Thread(event.clone()))
    }

    fn write_whole(&self, change: &Change) -> Result<(), Unrecorded> {
        let mut open = lock(&self.0);
        if open.closed {
            return Err(Unrecorded::Closed);
        }
        open.end_run();
        let line = encode(change);
        open.pending.extend(&line);
        catch_up(&Arc::downgrade(&self.0), &mut open);
        if open.pending.is_empty() {
            return Ok(());
        }
        // Still whole in what is pending, as only lines that landed whole leave it, and last.
        let unwritten = open.pending.len() - line.len();
        open.pending.truncate(unwritten);
        let why = open.behind.clone().expect("a write that failed says why");
        if open.pending.is_empty() {
            open.behind = None;
        }
        Err(Unrecorded::Failed(why))
    }

    /// Whether the store has closed, after which nothing is recorded.
    pub(crate) fn closed(&self) -> bool {
        lock(&self.0).closed
    }

    /// Why changes clients have seen are missing from the file, if they are: how writing it last failed.
    #[cfg(test)]
    pub(crate) fn behind(&self) -> Option<String> {
        lock(&self.0).behind.clone()
    }

    /// Removes the journal's file, once a write it has under way has ended, and ends the journal: it records nothing
    /// more, drops what it held back, and closes the file, which nothing opens again. A file put at its path by
    /// something other than the daemon is never removed, and the journal goes on as it was. Says whether the file is
    /// gone: removed at its path, its only name, or else not at its path, or known by another name besides, and so
    /// perhaps still there to be read. Must be called only while the store is open.
    pub(super) fn remove(&self) -> io::Result<Removal> {
        let mut open = lock(&self.0);
        let removal = match std::fs::symlink_metadata(&open.path) {
            Ok(there) if FileId::of(&there) != open.file_id => {
                return Err(io::Error::other("its file has been replaced by another, which is left as it is"));
            }
            Ok(there) => {
                std::fs::remove_file(&open.path)?;
                if there.nlink() == 1 { Removal::Gone } else { Removal::Elsewhere }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Removal::Elsewhere,
            Err(error) => return Err(error),
        };
        open.closed = true;
        open.run = None;
        open.pending.clear();
        open.unsynced = false;
        open.files.release(open.key);
        Ok(removal)
    }

    /// Why changes clients have seen are missing from the file, if they still are once the journal has tried to write
    /// them now. Must be called inside a Tokio runtime.
    pub(crate) fn behind_now(&self) -> Option<String> {
        let mut open = lock(&self.0);
        if !open.closed {
            catch_up(&Arc::downgrade(&self.0), &mut open);
        }
        open.behind.clone()
    }
}

impl Shared {
    /// Whether this is the store's hold on `journal`.
    pub(super) fn is(&self, journal: &Journal) -> bool {
        Arc::ptr_eq(&self.0, &journal.0)
    }

    /// The file the journal records to.
    #[cfg(test)]
    pub(super) fn path(&self) -> PathBuf {
        lock(&self.0).path.clone()
    }

    /// Whether the journal's file is open.
    pub(super) fn is_open(&self) -> bool {
        let open = lock(&self.0);
        open.files.holds(open.key)
    }

    /// Ends the journal's recording before it has written anything, for a store that closed before it was made.
    pub(super) fn end(&self) {
        let mut open = lock(&self.0);
        open.closed = true;
        open.files.release(open.key);
    }

    /// Ends the journal's recording, once a write it has under way has ended, after which only [`Self::save`] writes
    /// to its file, opens it, or closes it. The wait is short: a write holds the journal only to open its file, which
    /// waits on nothing, and to cut and append to a regular file, which the system finishes or fails.
    pub(super) fn stop(&self) {
        lock(&self.0).closed = true;
    }

    /// Writes what the stopped journal holds back, syncs its file to disk if the journal has changed it since it was
    /// last synced, opening it again for that if it was closed, and closes the file. Returns whether the disk has
    /// every change the journal recorded.
    pub(super) fn save(&self) -> bool {
        let mut open = lock(&self.0);
        open.end_run();
        let written = open.write_pending();
        if open.unsynced {
            match open.file().and_then(|file| file.sync()) {
                Ok(()) => open.unsynced = false,
                Err(error) => eprintln!("nullcoded: cannot sync {} to disk: {error}", open.path.display()),
            }
        }
        if !written {
            eprintln!("nullcoded: stopping before the last changes to {} could be written", open.path.display());
        }
        open.files.release(open.key);
        written && !open.unsynced
    }
}

impl Open {
    /// The journal's file, open: the one held for it, or else the file at its path opened again, if that is still
    /// the file the journal wrote, at the length the journal left it.
    fn file(&self) -> io::Result<Arc<dyn Target>> {
        if let Some(file) = self.files.get(self.key) {
            return Ok(file);
        }
        let replaced = || io::Error::other("the thread's file has been replaced by another");
        let file = match reopen(&self.path) {
            Ok(file) => file,
            // What opening refuses may be what was put in its place, such as a pipe no one reads, a socket, a
            // directory, or a link.
            Err(error) => match std::fs::symlink_metadata(&self.path) {
                Ok(there) if FileId::of(&there) != self.file_id => return Err(replaced()),
                _ => return Err(error),
            },
        };
        let metadata = file.metadata()?;
        if FileId::of(&metadata) != self.file_id {
            return Err(replaced());
        }
        if metadata.len() != self.length {
            return Err(io::Error::other("the thread's file has been changed by something other than the daemon"));
        }
        set_blocking(&file)?;
        let file = self.files.reopened(file, &self.path);
        self.files.hold(self.key, file.clone());
        Ok(file)
    }

    /// Ends the held-back run, if there is one, making it a line to write.
    fn end_run(&mut self) {
        if let Some(Run { item, text }) = self.run.take() {
            self.pending.extend(encode(&Change::Thread(ThreadEvent::TextAppended { item, text })));
        }
    }

    /// Writes every pending line after the file's whole lines, first cutting away the part of a line a crash or a
    /// failed write left after them, so the file never has a gap, nor a broken line anywhere but its end. Every
    /// line that lands whole counts as written, even when the write then fails, so no cut removes it. Returns
    /// whether nothing is left pending.
    fn write_pending(&mut self) -> bool {
        if self.pending.is_empty() {
            return true;
        }
        let file = match self.file() {
            Ok(file) => file,
            Err(error) => return self.failed(error),
        };
        if self.length > self.whole {
            if let Err(error) = file.cut(self.whole) {
                return self.failed(error);
            }
            (self.length, self.unsynced) = (self.whole, true);
        }
        let (landed, failure) = match file.append(&self.pending) {
            Ok(()) => (self.pending.len(), None),
            Err(Unwritten { landed, error }) => (landed, Some(error)),
        };
        self.length += landed as u64;
        self.unsynced |= landed > 0;
        let whole_lines = self.pending[..landed].iter().rposition(|byte| *byte == b'\n').map_or(0, |end| end + 1);
        self.whole += whole_lines as u64;
        self.pending.drain(..whole_lines);
        match failure {
            Some(error) => self.failed(error),
            None => {
                if self.behind.take().is_some() {
                    eprintln!("nullcoded: {} is being saved again", self.path.display());
                }
                true
            }
        }
    }

    /// Notes that writing failed, saying so if it had not been failing, and returns that something is pending.
    fn failed(&mut self, error: io::Error) -> bool {
        if self.behind.is_none() {
            eprintln!(
                "nullcoded: cannot write to {}, so its thread is not being saved until it can be: {error}",
                self.path.display()
            );
        }
        self.behind = Some(error.to_string());
        false
    }
}

/// Opens the thread file at `path` again for appending, whatever has been put there since. Opening waits on nothing,
/// as a pipe with no reader would have it wait, and follows no link, so that only what is at the path itself is
/// opened, and anything but a regular file there opens, if at all, as what the daemon never wrote, and is refused.
fn reopen(path: &Path) -> io::Result<File> {
    OpenOptions::new().append(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path)
}

/// Has writes to `file` wait as writes to any file the daemon opened do, undoing the opening's not waiting.
pub(super) fn set_blocking(file: &File) -> io::Result<()> {
    let descriptor = file.as_raw_fd();
    // SAFETY: both calls only read and change the flags of a descriptor the file holds open.
    let set = unsafe {
        let flags = libc::fcntl(descriptor, libc::F_GETFL);
        flags != -1 && libc::fcntl(descriptor, libc::F_SETFL, flags & !libc::O_NONBLOCK) != -1
    };
    if set { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Writes what `open` has pending, and if that fails, has it tried again before long.
fn catch_up(journal: &Weak<Mutex<Open>>, open: &mut Open) {
    if open.closed || open.write_pending() || open.retrying {
        return;
    }
    open.retrying = true;
    later(journal.clone(), RETRY_AFTER, |journal, open| {
        open.retrying = false;
        catch_up(journal, open);
    });
}

/// Does `then` to the journal once `delay` has passed, if the journal is still there.
fn later(
    journal: Weak<Mutex<Open>>,
    delay: Duration,
    then: impl FnOnce(&Weak<Mutex<Open>>, &mut Open) + Send + 'static,
) {
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        if let Some(open) = journal.upgrade() {
            then(&journal, &mut lock(&open));
        }
    });
}

fn lock(open: &Mutex<Open>) -> MutexGuard<'_, Open> {
    // Nothing panics while the lock is held except on a bug that already broke the journal.
    open.lock().expect("the journal is consistent")
}

#[cfg(test)]
pub(super) mod tests {
    use super::{COMBINE_FOR, FileId, Journal, Target, ThreadFile, Unwritten};
    use crate::store::open_files::OpenFiles;
    use crate::store::tests::{TestDirectory, header, held_open};
    use crate::store::{LoadedThread, Origin, Store, StoredThread, VERSION};
    use nullcode_protocol::{ItemId, ItemKind, SendId, Thread, ThreadEvent, ThreadId};
    use std::collections::VecDeque;
    use std::fs::File;
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// How one write to a [`Failing`] file goes wrong.
    #[derive(Clone, Copy)]
    pub(crate) enum Fault {
        Succeeds,
        Refused,
        /// The first so many bytes land, and the rest do not.
        CutShort(usize),
    }

    /// A thread's file whose next writes go wrong as its faults say, in order, and then succeed, and which notes
    /// when it is synced to disk.
    struct Failing {
        file: File,
        faults: Faults,
        synced: Arc<AtomicBool>,
    }

    /// How a [`Failing`] file's next writes go wrong, in order, to which more may be added as it is written.
    pub(crate) type Faults = Arc<Mutex<VecDeque<Fault>>>;

    impl Target for Failing {
        fn cut(&self, length: u64) -> io::Result<()> {
            self.file.cut(length)
        }

        fn append(&self, bytes: &[u8]) -> Result<(), Unwritten> {
            let full = || io::Error::other("no space left");
            let fault = self.faults.lock().unwrap().pop_front();
            match fault {
                None | Some(Fault::Succeeds) => self.file.append(bytes),
                Some(Fault::Refused) => Err(Unwritten { landed: 0, error: full() }),
                Some(Fault::CutShort(landed)) => {
                    let landed = landed.min(bytes.len());
                    self.file.append(&bytes[..landed])?;
                    Err(Unwritten { landed, error: full() })
                }
            }
        }

        fn sync(&self) -> io::Result<()> {
            self.file.sync()?;
            self.synced.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    /// The journal the store keeps for a new thread `id`, its only one, over a file whose writes go wrong as `faults`
    /// say, and whether the file has been synced to disk.
    fn failing_journal(
        directory: &TestDirectory,
        store: &Store,
        id: u64,
        faults: Vec<Fault>,
    ) -> (Journal, Arc<AtomicBool>) {
        let (stored, synced) = failing_file(directory, store, id, Arc::new(Mutex::new(faults.into())));
        (stored.journal, synced)
    }

    /// A new thread `id` as the store keeps it, over a file whose writes go wrong as `faults` say.
    pub(crate) fn failing_thread(directory: &TestDirectory, store: &Store, id: u64, faults: Faults) -> StoredThread {
        failing_file(directory, store, id, faults).0
    }

    fn failing_file(
        directory: &TestDirectory,
        store: &Store,
        id: u64,
        faults: Faults,
    ) -> (StoredThread, Arc<AtomicBool>) {
        let path = directory.thread_file(id);
        std::fs::write(&path, header(id, VERSION)).unwrap();
        let file = File::options().append(true).open(&path).unwrap();
        let metadata = file.metadata().unwrap();
        let (file_id, whole) = (FileId::of(&metadata), metadata.len());
        let synced = Arc::new(AtomicBool::new(false));
        let file = Arc::new(Failing { file, faults, synced: synced.clone() });
        let (thread, kept) = (Thread::new(ThreadId(id), "test", "/"), None);
        let file = ThreadFile { path, file, file_id, length: whole, whole };
        let loaded = LoadedThread {
            thread,
            next_item: 0,
            kept,
            started_at: None,
            handed: None,
            runs_on: Default::default(),
            file,
        };
        (store.resume(loaded), synced)
    }

    /// The changes of one exchange whose items start at `first`, the reply streamed in `pieces`.
    fn exchange(first: u64, prompt: &str, pieces: &[&str]) -> Vec<ThreadEvent> {
        let (message, reply) = (ItemId(first), ItemId(first + 1));
        let mut events = vec![
            ThreadEvent::MessageWaiting { item: message, text: prompt.to_owned(), send_id: None },
            ThreadEvent::TurnStarted { message },
            ThreadEvent::ItemStarted { item: reply, kind: ItemKind::AssistantText, text: String::new() },
        ];
        events.extend(pieces.iter().map(|piece| appended(reply.0, piece)));
        events.extend([ThreadEvent::ItemCompleted { item: reply }, ThreadEvent::TurnCompleted]);
        events
    }

    fn replayed(events: &[ThreadEvent]) -> Thread {
        let mut thread = Thread::new(ThreadId(1), "test", "/");
        for event in events {
            thread.apply(event);
        }
        thread
    }

    #[tokio::test]
    async fn changes_recorded_while_writes_fail_reach_the_file_whole_and_in_order_once_writes_succeed() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (journal, _) = failing_journal(&directory, &store, 1, vec![Fault::Refused, Fault::Refused]);
        let events = [exchange(0, "One", &["Hel", "lo"]), exchange(2, "Two", &["Again"])].concat();

        journal.record(&events[0]);
        let behind = journal.behind().is_some();
        for event in &events[1..] {
            journal.record(event);
        }
        let caught_up = journal.behind().is_none();
        store.close();
        drop(store);

        let stored = Store::open(&directory.0).unwrap().load(ThreadId(1)).unwrap();
        assert_eq!(stored.thread, replayed(&events));
        assert_eq!(stored.next_item, 4, "an item id would be handed out again");
        assert!(behind && caught_up, "the journal does not tell when it is behind");
    }

    /// A write that lands some bytes of a line and then fails leaves a broken line, which must never end up
    /// inside the file, where loading refuses it.
    #[tokio::test]
    async fn a_write_cut_short_is_cut_away_and_written_again_whole() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (journal, _) = failing_journal(&directory, &store, 1, vec![Fault::CutShort(10)]);
        let events = [exchange(0, "One", &["Hel", "lo"]), exchange(2, "Two", &["Again"])].concat();

        for event in &events {
            journal.record(event);
        }
        store.close();
        drop(store);

        let stored = Store::open(&directory.0).unwrap().load(ThreadId(1)).unwrap();
        assert_eq!(stored.thread, replayed(&events));
        assert_eq!(stored.next_item, 4);
    }

    /// A write that lands whole lines and then part of another has put those lines on disk, so no later attempt may
    /// cut them away again: a crash after it still finds them.
    #[tokio::test]
    async fn whole_lines_a_failed_write_landed_stay_in_the_file_when_the_next_attempt_fails() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let waiting = "{\"type\":\"message_waiting\",\"item\":0,\"text\":\"One\"}\n".len();
        let faults = vec![Fault::Refused, Fault::CutShort(waiting + 5), Fault::Refused];
        let (journal, _) = failing_journal(&directory, &store, 1, faults);
        let events = exchange(0, "One", &[]);

        // Refused; then that line and part of the next land; then refused again.
        for event in &events[..3] {
            journal.record(event);
        }

        // Read as a crash would leave the file, without closing the journal.
        assert_eq!(store.load(ThreadId(1)).unwrap().thread, replayed(&events[..1]));
    }

    /// A hand-over the file could not take is one the daemon never made, as the agent is never sent the message, so
    /// nothing of it may reach the file later: not by the next change, nor as the store closes. Part of it that landed
    /// is cut away before the next write, and, if none follows, is a torn last line, which loading passes over.
    #[tokio::test]
    async fn a_hand_over_the_file_could_not_take_never_reaches_it() {
        for fault in [Fault::Refused, Fault::CutShort(10)] {
            for changed_after in [false, true] {
                let directory = TestDirectory::new();
                let store = Store::open(&directory.0).unwrap();
                let (journal, _) = failing_journal(&directory, &store, 1, vec![Fault::Succeeds, fault]);
                let waiting = ThreadEvent::MessageWaiting { item: ItemId(0), text: "One".to_owned(), send_id: None };
                journal.record(&waiting);

                let handed = journal.hand_over(ItemId(0)).is_ok();
                if changed_after {
                    journal.record(&ThreadEvent::MessageWaiting {
                        item: ItemId(1),
                        text: "Two".to_owned(),
                        send_id: None,
                    });
                }
                store.close();
                drop(store);

                assert!(!handed, "the hand-over was taken as written");
                let stored = Store::open(&directory.0).unwrap().load(ThreadId(1)).unwrap();
                assert_eq!(stored.handed, None, "a hand-over the file refused was read back");
                let file = std::fs::read_to_string(directory.thread_file(1)).unwrap();
                let whole = &file[..file.rfind('\n').map_or(0, |end| end + 1)];
                assert!(!whole.contains("handed_over"), "the hand-over was written whole");
            }
        }
    }

    /// A hand-over the file could not take leaves nothing of itself behind, so the journal is behind afterwards only
    /// if something else is still to be written.
    #[tokio::test]
    async fn a_hand_over_the_file_could_not_take_leaves_the_journal_behind_only_with_something_else_to_write() {
        for (faults, behind) in [(vec![Fault::Succeeds, Fault::Refused], false), (vec![Fault::Refused; 2], true)] {
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let (journal, _) = failing_journal(&directory, &store, 1, faults);
            journal.record(&ThreadEvent::MessageWaiting { item: ItemId(0), text: "One".to_owned(), send_id: None });

            let handed = journal.hand_over(ItemId(0));

            assert!(handed.is_err(), "the hand-over was taken as written");
            assert_eq!(journal.behind().is_some(), behind, "the journal says otherwise of whether it is behind");
        }
    }

    /// The end of a turn is the last write before a thread sits idle, perhaps for hours, so a failure there must not
    /// wait for the next change to be tried again.
    #[tokio::test(start_paused = true)]
    async fn a_failed_write_is_tried_again_while_the_thread_is_idle() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (journal, _) = failing_journal(&directory, &store, 1, vec![Fault::Refused]);
        let events = exchange(0, "One", &[]);
        for event in &events[..events.len() - 1] {
            journal.record(event);
        }

        journal.record(events.last().unwrap());
        tokio::time::sleep(Duration::from_secs(5)).await;

        assert_eq!(store.load(ThreadId(1)).unwrap().thread, replayed(&events));
    }

    /// A thread's file is synced to disk only as the store closes, so closing must write and sync the file of every
    /// thread the store has opened, whether or not anything still holds the thread: one in the middle of a reply, one
    /// let go with its reply held back, and one let go while a write that failed waits to be tried again.
    #[tokio::test]
    async fn closing_the_store_writes_and_syncs_every_threads_file_whether_or_not_its_thread_is_still_held() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (held, held_synced) = failing_journal(&directory, &store, 1, vec![]);
        let (gone, gone_synced) = failing_journal(&directory, &store, 2, vec![]);
        let (failed, failed_synced) = failing_journal(&directory, &store, 3, vec![Fault::Refused]);
        held.record(&appended(0, "Held"));
        gone.record(&appended(0, "Gone"));
        failed.record(&ThreadEvent::TurnCompleted);
        drop((gone, failed));

        store.close();

        assert_eq!(directory.changes(1), [appended_line(0, "Held")]);
        assert_eq!(directory.changes(2), [appended_line(0, "Gone")]);
        assert_eq!(directory.changes(3), [r#"{"type":"turn_completed"}"#]);
        let synced = [held_synced, gone_synced, failed_synced].map(|synced| synced.load(Ordering::SeqCst));
        assert_eq!(synced, [true; 3], "not every thread's file was synced to disk");
        drop(held);
    }

    fn appended(item: u64, text: &str) -> ThreadEvent {
        ThreadEvent::TextAppended { item: ItemId(item), text: text.to_owned() }
    }

    fn appended_line(item: u64, text: &str) -> String {
        format!("{{\"type\":\"text_appended\",\"item\":{item},\"text\":\"{text}\"}}")
    }

    fn waiting(item: u64, text: &str) -> ThreadEvent {
        ThreadEvent::MessageWaiting { item: ItemId(item), text: text.to_owned(), send_id: None }
    }

    fn waiting_line(item: u64, text: &str) -> String {
        format!("{{\"type\":\"message_waiting\",\"item\":{item},\"text\":\"{text}\"}}")
    }

    /// The store holds open no more thread files than it may, so a thread whose file it closed to make room opens
    /// that same file again for its next change, and every change reaches its own thread's file.
    #[tokio::test]
    async fn a_thread_whose_file_was_closed_to_make_room_writes_its_next_change_to_that_same_file() {
        let directory = TestDirectory::new();
        let store = Store::open_holding(&directory.0, 2).unwrap();
        let journals: Vec<Journal> = (0..5)
            .map(|_| store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal)
            .collect();
        let (mut most_held, mut most_open) = (0, 0);
        for round in 0..2 {
            for (n, journal) in journals.iter().enumerate() {
                journal.record(&waiting(round, &n.to_string()));
                most_held = most_held.max(store.0.files.count());
                most_open = most_open.max(held_open(&directory));
            }
        }
        store.close();

        assert_eq!(most_held, 2, "the store held open more thread files than it may, or fewer than it could");
        assert!(most_open <= 2, "{most_open} thread files were open at once");
        for n in 0..5 {
            let changes = [waiting_line(0, &n.to_string()), waiting_line(1, &n.to_string())];
            assert_eq!(directory.changes(n + 1), changes, "thread {}", n + 1);
        }
    }

    /// A thread whose file was closed opens it again only if it is still the file the thread wrote, at the length it
    /// left it. A file put in its place, or the file changed, by something other than the daemon is never written to,
    /// and the thread says why it is not being saved.
    #[tokio::test]
    async fn a_closed_file_replaced_or_changed_since_is_never_written_to_and_the_thread_says_why() {
        let directory = TestDirectory::new();
        let store = Store::open_holding(&directory.0, 1).unwrap();
        let replaced = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal;
        let changed = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal;
        let _last = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal;
        // The same bytes as the file it replaces, so only which file it is tells them apart.
        let staged = directory.0.join("replacement");
        std::fs::write(&staged, header(1, VERSION)).unwrap();
        std::fs::rename(&staged, directory.thread_file(1)).unwrap();
        let foreign = "{\"type\":\"turn_completed\"}\n";
        let written = std::fs::read_to_string(directory.thread_file(2)).unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(directory.thread_file(2))
            .unwrap()
            .write_all(foreign.as_bytes())
            .unwrap();

        let why = [&replaced, &changed].map(|journal| {
            journal.record(&waiting(0, "Lost"));
            journal.behind().unwrap_or_default()
        });
        store.close();

        assert!(why[0].contains("replaced by another"), "the thread does not say why: {}", why[0]);
        assert!(why[1].contains("changed by something other than the daemon"), "{}", why[1]);
        assert_eq!(std::fs::read_to_string(directory.thread_file(1)).unwrap(), header(1, VERSION));
        assert_eq!(std::fs::read_to_string(directory.thread_file(2)).unwrap(), written + foreign);
    }

    /// Does `act` on a thread of its own, inside this test's runtime, and gives what it came to if it ended within
    /// five seconds, so that a test of something that must not wait fails rather than waits with it.
    fn within_seconds<T: Send + 'static>(act: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let (runtime, (done, ended)) = (tokio::runtime::Handle::current(), std::sync::mpsc::channel());
        std::thread::spawn(move || {
            let _entered = runtime.enter();
            let _ = done.send(act());
        });
        ended.recv_timeout(Duration::from_secs(5)).ok()
    }

    /// Something put at `path` in place of a thread's file, and how to take it away again.
    type Put = (&'static str, fn(&Path, &Path), fn(&Path));

    /// What could be put at a thread file's path that opening could wait on or act on: each is made at the path it is
    /// given, the second path being the thread's own file, moved aside.
    const PUT: [Put; 5] = [
        ("a pipe no one reads", |path, _| make_fifo(path), remove),
        ("a socket", |path, _| drop(std::os::unix::net::UnixListener::bind(path).unwrap()), remove),
        ("a directory", |path, _| std::fs::create_dir(path).unwrap(), |path| std::fs::remove_dir(path).unwrap()),
        ("a link to the thread's own file", |path, aside| std::os::unix::fs::symlink(aside, path).unwrap(), remove),
        ("a link to a device", |path, _| std::os::unix::fs::symlink("/dev/null", path).unwrap(), remove),
    ];

    fn make_fifo(path: &Path) {
        let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: the path is a C string that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0, "{}", io::Error::last_os_error());
    }

    fn remove(path: &Path) {
        std::fs::remove_file(path).unwrap();
    }

    /// Whatever is put at a closed file's path in its place, the thread opens nothing there that could make it wait
    /// or act on being opened. Each is refused in the words a file put in its place is, and once the thread's own
    /// file is back, the thread is saved again, losing nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn whatever_is_put_at_a_closed_files_path_is_refused_without_waiting_and_the_thread_recovers() {
        let directory = TestDirectory::new();
        let store = Store::open_holding(&directory.0, 1).unwrap();
        let journal = Arc::new(store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal);
        let _last = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal;
        let (path, aside) = (directory.thread_file_as_socket(1), directory.0.join("aside"));
        std::fs::rename(&path, &aside).unwrap();

        let mut refused = Vec::new();
        for (n, (what, put, take_away)) in PUT.into_iter().enumerate() {
            put(&path, &aside);
            let journal = journal.clone();
            let why = within_seconds(move || {
                journal.record(&waiting(n as u64, what));
                journal.behind().unwrap_or_default()
            });
            // A thread that waits holds its journal, so nothing more can be asked of it.
            let why = why.unwrap_or_else(|| panic!("the thread waited on {what} at its file's path"));
            take_away(&path);
            refused.push((what, why));
        }
        std::fs::rename(&aside, &path).unwrap();
        journal.record(&waiting(PUT.len() as u64, "Back"));
        let saved = journal.behind().is_none();
        store.close();

        let words = "the thread's file has been replaced by another";
        let wrong: Vec<_> = refused.iter().filter(|(_, why)| why != words).collect();
        assert!(wrong.is_empty(), "these were refused in other words: {wrong:?}");
        assert!(saved, "the thread was not saved again once its file was back");
        let lines = PUT.iter().enumerate().map(|(n, (what, ..))| waiting_line(n as u64, what));
        assert_eq!(directory.changes(1), lines.chain([waiting_line(PUT.len() as u64, "Back")]).collect::<Vec<_>>());
    }

    /// A stop with a pipe no one reads at a changed file's path neither waits on it nor syncs it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stop_with_a_pipe_at_a_changed_files_path_finishes() {
        let directory = TestDirectory::new();
        let store = Store::open_holding(&directory.0, 1).unwrap();
        let journal = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal;
        journal.record(&ThreadEvent::TurnCompleted);
        let _last = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal;
        std::fs::rename(directory.thread_file(1), directory.0.join("aside")).unwrap();
        make_fifo(&directory.thread_file(1));

        let stopped = within_seconds(move || store.close());

        assert_eq!(stopped, Some(false), "the stop waited on the pipe, or said it synced the file");
    }

    /// What has been done to the thread files the store opened again, in order, each with its path.
    type Log = Arc<Mutex<Vec<(Done, PathBuf)>>>;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Done {
        Opened,
        Appended,
        Synced,
    }

    /// A write held inside its append: it says it has begun, and goes on once let go.
    struct Held {
        begun: std::sync::mpsc::Sender<()>,
        go: std::sync::mpsc::Receiver<()>,
    }

    /// A thread file opened again, which notes in its log what is done to it, and whose first append is held, if a
    /// hold was put on it.
    struct Watched {
        file: File,
        path: PathBuf,
        log: Log,
        held: Mutex<Option<Held>>,
    }

    impl Target for Watched {
        fn cut(&self, length: u64) -> io::Result<()> {
            self.file.cut(length)
        }

        fn append(&self, bytes: &[u8]) -> Result<(), Unwritten> {
            if let Some(held) = self.held.lock().unwrap().take() {
                held.begun.send(()).unwrap();
                held.go.recv().unwrap();
            }
            self.file.append(bytes)?;
            self.log.lock().unwrap().push((Done::Appended, self.path.clone()));
            Ok(())
        }

        fn sync(&self) -> io::Result<()> {
            self.file.sync()?;
            self.log.lock().unwrap().push((Done::Synced, self.path.clone()));
            Ok(())
        }
    }

    /// A set of at most `most` open files, each opened again watched, noting in `log`, and the first opened at the
    /// path of `held` holding its first append.
    fn watched(most: usize, log: &Log, held: Option<(PathBuf, Held)>) -> OpenFiles {
        let (log, held) = (log.clone(), Mutex::new(held));
        OpenFiles::new(most).standing_in(Box::new(move |file, path| {
            log.lock().unwrap().push((Done::Opened, path.to_owned()));
            let mut held = held.lock().unwrap();
            let hold = held.take_if(|(at, _)| at == path).map(|(_, hold)| hold);
            Arc::new(Watched { file, path: path.to_owned(), log: log.clone(), held: Mutex::new(hold) })
        }))
    }

    /// How many times `log` says `done` was done to the file at `path`.
    fn times(log: &Log, done: Done, path: &Path) -> usize {
        log.lock().unwrap().iter().filter(|entry| **entry == (done, path.to_owned())).count()
    }

    /// Closing the store syncs every thread file this daemon has changed since it was last synced, once, opening
    /// again each that was closed to make room, and no other: a file loaded and left as it was holds nothing of this
    /// daemon's for the disk to lack, whether its file is still open or was closed.
    #[tokio::test]
    async fn closing_the_store_syncs_each_file_it_changed_though_closed_and_no_other() {
        let directory = TestDirectory::new();
        let log = Log::default();
        let store = Store::open_with(&directory.0, watched(1, &log, None)).unwrap();
        std::fs::write(directory.thread_file(1), header(1, VERSION)).unwrap();
        let _unchanged_and_closed = store.resume(store.load(ThreadId(1)).unwrap()).journal;
        let changed: Vec<Journal> = (0..4)
            .map(|_| store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal)
            .collect();
        for journal in &changed {
            journal.record(&ThreadEvent::TurnCompleted);
        }
        let (_unchanged_and_open, open_synced) = failing_journal(&directory, &store, 6, vec![]);

        let saved = store.close();

        let synced: Vec<_> = (1..=5).map(|id| times(&log, Done::Synced, &directory.thread_file(id))).collect();
        assert_eq!(synced, [0, 1, 1, 1, 1], "how many times each of threads 1 to 5 was synced");
        assert!(!open_synced.load(Ordering::SeqCst), "a file left as it was, and open, was synced");
        assert!(saved, "the store did not say the disk has every change");
        for id in 2..=5 {
            assert_eq!(directory.changes(id), [r#"{"type":"turn_completed"}"#]);
        }
    }

    /// Every descriptor this process may still open, each held open until the files are dropped.
    fn exhaust() -> Vec<File> {
        let mut held = Vec::new();
        loop {
            match File::open("/dev/null") {
                Ok(file) => held.push(file),
                Err(error) if error.raw_os_error() == Some(libc::EMFILE) => return held,
                Err(error) => panic!("{error}"),
            }
        }
    }

    /// Whether this is the process of its own that the test `test` of this module runs alone in, for one that uses up
    /// what the whole process may have. In any other, runs the test there, failing if it fails, and returns false.
    fn alone_in_a_process(test: &str) -> bool {
        const ALONE: &str = "NULLCODE_TEST_ALONE";
        // The harness names a test by its path within the crate.
        let module = module_path!().split_once("::").map_or(module_path!(), |(_, module)| module);
        let name = format!("{module}::{test}");
        if std::env::var_os(ALONE).is_some_and(|alone| *alone == *name) {
            return true;
        }
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name.as_str(), "--exact", "--nocapture", "--test-threads", "1"])
            .env(ALONE, &name)
            .output()
            .unwrap();
        let output = [run.stdout, run.stderr].concat();
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&output));
        assert!(String::from_utf8_lossy(&output).contains("1 passed"), "the test did not run alone");
        false
    }

    /// Lets this process have at most 64 files open.
    fn limit_open_files() {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: both calls only read and change this process's own limit, from a value valid for it.
        unsafe {
            assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0, "{}", io::Error::last_os_error());
            limit.rlim_cur = limit.rlim_cur.min(64);
            assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0, "{}", io::Error::last_os_error());
        }
    }

    /// Once the store begins to close, no write opens a thread's file, writes to it, or closes one to make room, so
    /// what the close found open stays open until it is saved, and the close needs no descriptor to spare. A write
    /// under way as the close begins ends whole before its file is synced, and a change after it is refused.
    #[test]
    fn a_write_under_way_as_the_store_closes_ends_before_the_save_and_none_begins_after() {
        if !alone_in_a_process("a_write_under_way_as_the_store_closes_ends_before_the_save_and_none_begins_after") {
            return;
        }
        limit_open_files();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let ((begun, has_begun), (let_go, go)) = (std::sync::mpsc::channel(), std::sync::mpsc::channel());
        let (log, held) = (Log::default(), Held { begun, go });
        let store = Store::open_with(&directory.0, watched(2, &log, Some((directory.thread_file(3), held)))).unwrap();
        let [closed, open, under_way] = [(); 3]
            .map(|_| Arc::new(store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal));
        // Each writes once, opening its file again, so that the first's file is the one closed to make room as the
        // third writes, and the third's write is held inside its append.
        closed.record(&waiting(0, "Closed"));
        open.record(&waiting(0, "Open"));
        let writing = std::thread::spawn({
            let (under_way, runtime) = (under_way.clone(), runtime.handle().clone());
            move || {
                let _entered = runtime.enter();
                under_way.record(&waiting(0, "Under way"))
            }
        });
        has_begun.recv().unwrap();
        let exhausted = exhaust();

        let closing = std::thread::spawn({
            let store = store.clone();
            move || store.close()
        });
        // The journals stop in the order they were made, so the second refusing a change means the close has begun,
        // and waits on the write under way in the third.
        let (mut probes, began) = (0, std::time::Instant::now());
        while open.record(&waiting(probes + 1, "Probe")) {
            probes += 1;
            assert!(began.elapsed() < Duration::from_secs(5), "the store went on taking changes as it closed");
        }
        let refused = !closed.record(&waiting(1, "Refused"));
        let opened_while_closing = times(&log, Done::Opened, &directory.thread_file(1));
        let_go.send(()).unwrap();
        let recorded = writing.join().unwrap();
        let saved = closing.join().unwrap();
        drop(exhausted);

        assert!(saved, "the close did not save every change");
        assert!(recorded, "the write under way as the close began was refused");
        assert!(refused, "a change to a thread whose file was closed was taken as the store closed");
        assert_eq!(opened_while_closing, 1, "a change opened a closed file again as the store closed");
        let synced: Vec<_> = (1..=3).map(|id| times(&log, Done::Synced, &directory.thread_file(id))).collect();
        assert_eq!(synced, [1, 1, 1], "how many times each of threads 1 to 3 was synced");
        let third = directory.thread_file(3);
        let third: Vec<_> =
            log.lock().unwrap().iter().filter(|(_, path)| *path == third).map(|(done, _)| *done).collect();
        assert_eq!(third, [Done::Opened, Done::Appended, Done::Synced], "what was done to the third thread's file");
        assert_eq!(directory.changes(1), [waiting_line(0, "Closed")]);
        let probed = (1..=probes).map(|n| waiting_line(n, "Probe"));
        assert_eq!(directory.changes(2), [waiting_line(0, "Open")].into_iter().chain(probed).collect::<Vec<_>>());
        assert_eq!(directory.changes(3), [waiting_line(0, "Under way")]);
    }

    /// A write that failed waits to be tried again, and the file it failed on may be closed meanwhile. Trying again
    /// opens that same file, at the length the failed write left it, and cuts away the part of a line it left there.
    #[tokio::test(start_paused = true)]
    async fn a_failed_write_whose_file_was_closed_meanwhile_is_tried_again_in_that_same_file() {
        let directory = TestDirectory::new();
        let store = Store::open_holding(&directory.0, 1).unwrap();
        let (journal, _) = failing_journal(&directory, &store, 1, vec![Fault::CutShort(10)]);
        let events = exchange(0, "One", &[]);
        journal.record(&events[0]);
        let failed = journal.behind().is_some();

        let _other = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal;
        tokio::time::sleep(Duration::from_secs(5)).await;

        assert!(failed && journal.behind().is_none(), "the write was not tried again, or failed again");
        assert_eq!(store.load(ThreadId(1)).unwrap().thread, replayed(&events[..1]));
    }

    #[tokio::test(start_paused = true)]
    async fn appends_to_one_item_are_stored_as_one_change_never_one_per_append_or_a_copy_of_the_item() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let journal = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal;
        let pieces: Vec<String> = (0..40).map(|n| format!("piece{n} ")).collect();

        journal.record(&ThreadEvent::ItemStarted {
            item: ItemId(0),
            kind: ItemKind::AssistantText,
            text: String::new(),
        });
        for piece in &pieces {
            tokio::time::sleep(Duration::from_millis(10)).await;
            journal.record(&appended(0, piece));
        }
        journal.record(&ThreadEvent::ItemCompleted { item: ItemId(0) });

        assert_eq!(
            directory.changes(1),
            [
                r#"{"type":"item_started","item":0,"kind":"assistant_text","text":""}"#.to_owned(),
                appended_line(0, &pieces.concat()),
                r#"{"type":"item_completed","item":0}"#.to_owned(),
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_stream_reaches_the_file_a_run_at_a_time_while_it_streams() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let journal = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal;

        // A piece every 300 milliseconds for three seconds, so no piece falls due with a run's end.
        for n in 0..10 {
            journal.record(&appended(0, &n.to_string()));
            tokio::time::sleep(Duration::from_millis(300)).await;
        }

        assert_eq!(directory.changes(1), [appended_line(0, "0123"), appended_line(0, "4567")]);
        tokio::time::sleep(COMBINE_FOR).await;
        assert_eq!(directory.changes(1)[2..], [appended_line(0, "89")]);
    }

    #[tokio::test(start_paused = true)]
    async fn appends_to_another_item_end_the_run_before_them() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let journal = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal;

        for event in [appended(0, "a"), appended(0, "b"), appended(1, "c"), appended(0, "d")] {
            journal.record(&event);
        }
        store.close();

        assert_eq!(directory.changes(1), [appended_line(0, "ab"), appended_line(1, "c"), appended_line(0, "d")]);
    }

    #[tokio::test(start_paused = true)]
    async fn closing_the_store_writes_what_was_held_back_and_records_nothing_after() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let journal = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal;
        journal.record(&appended(0, "held back"));

        store.close();
        journal.record(&ThreadEvent::TurnCompleted);
        tokio::time::sleep(Duration::from_secs(2)).await;

        assert_eq!(directory.changes(1), [appended_line(0, "held back")]);
    }

    /// A deletion of a thread whose change is being written waits for that write to end, and then removes the file,
    /// which nothing opens or writes again: the write under way cannot land in a file put back at its path.
    #[test]
    fn a_thread_deleted_as_its_change_is_written_is_removed_once_the_write_ends_and_never_opened_again() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let ((begun, has_begun), (let_go, go)) = (std::sync::mpsc::channel(), std::sync::mpsc::channel());
        let (log, held) = (Log::default(), Held { begun, go });
        let store = Store::open_with(&directory.0, watched(1, &log, Some((directory.thread_file(1), held)))).unwrap();
        let StoredThread { thread, journal, .. } =
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        // Closes the first thread's file to make room, so that its next change opens it again, watched.
        let _other = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().journal;
        let journal = Arc::new(journal);
        let writing = std::thread::spawn({
            let (journal, runtime) = (journal.clone(), runtime.handle().clone());
            move || {
                let _entered = runtime.enter();
                journal.record(&waiting(0, "Under way"))
            }
        });
        has_begun.recv().unwrap();

        let (deleted, has_deleted) = std::sync::mpsc::channel();
        let deleting = std::thread::spawn({
            let (store, journal) = (store.clone(), journal.clone());
            move || deleted.send(store.delete(thread.id, &journal).map_err(|error| error.to_string())).unwrap()
        });
        let deleted_before_the_write_ended = has_deleted.recv_timeout(Duration::from_millis(200)).ok();
        let_go.send(()).unwrap();
        let recorded = writing.join().unwrap();
        let deleted = has_deleted.recv().unwrap();
        deleting.join().unwrap();
        let recorded_after = journal.record(&waiting(1, "After"));

        assert_eq!(deleted_before_the_write_ended, None, "the deletion did not wait for the write under way");
        assert!(recorded, "the write under way as the deletion began was refused");
        assert_eq!(deleted, Ok(()));
        assert!(!directory.thread_file(1).exists(), "the thread's file is still there");
        assert!(!recorded_after, "a change was taken after the thread was deleted");
        assert_eq!(
            times(&log, Done::Opened, &directory.thread_file(1)),
            1,
            "the deleted thread's file was opened again"
        );
        assert!(store.close(), "the store does not say the disk has every change");
    }

    /// The store may hold a thread's file open or have closed it to make room. Either way, deleting the thread leaves
    /// nothing that opens it again by its path or keeps it open: the file is gone, no change reaches its path, and
    /// the store's close, which syncs each file it changed, has none of it left to sync.
    #[tokio::test]
    async fn a_thread_deleted_whether_its_file_is_held_open_or_was_closed_is_never_opened_again() {
        let directory = TestDirectory::new();
        let log = Log::default();
        let store = Store::open_with(&directory.0, watched(1, &log, None)).unwrap();
        let [closed, open] =
            [(); 2].map(|_| store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap());
        for (n, created) in [&closed, &open].into_iter().enumerate() {
            created.journal.record(&waiting(0, &n.to_string()));
        }
        let was_held = (store.0.files.count(), held_open(&directory));

        let deleted = [&closed, &open].map(|created| store.delete(created.thread.id, &created.journal).is_ok());
        let recorded_after = [&closed, &open].map(|created| created.journal.record(&waiting(1, "After")));
        let saved = store.close();

        assert_eq!(was_held, (1, 1), "the store did not hold the second file open, with the first closed");
        assert_eq!(deleted, [true, true]);
        assert_eq!((store.0.files.count(), held_open(&directory)), (0, 0), "a deleted thread's file is held");
        assert_eq!(recorded_after, [false, false], "a change was taken after its thread was deleted");
        for id in 1..=2 {
            let file = directory.thread_file(id);
            assert!(!file.exists(), "thread {id}'s file is still there");
            assert_eq!(times(&log, Done::Opened, &file), 1, "thread {id}'s file was opened again");
            assert_eq!(times(&log, Done::Synced, &file), 0, "thread {id}'s file was synced after its deletion");
        }
        assert!(saved, "the store does not say the disk has every change");
    }

    /// Text held back to be written as one change, and a write waiting to be tried again, would each be written by a
    /// timer after the thread was deleted, putting a file back at its path; neither is.
    #[tokio::test(start_paused = true)]
    async fn what_a_deleted_thread_held_back_or_waited_to_try_again_is_never_written() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let held_back = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        held_back.journal.record(&appended(0, "held back"));
        let (failed, _) = failing_journal(&directory, &store, 2, vec![Fault::Refused]);
        failed.record(&waiting(0, "Failed"));
        let waited = failed.behind().is_some();

        store.delete(held_back.thread.id, &held_back.journal).unwrap();
        store.delete(ThreadId(2), &failed).unwrap();
        tokio::time::sleep(Duration::from_secs(10)).await;

        assert!(waited, "the failed write was not waiting to be tried again");
        assert!(!directory.thread_file(1).exists(), "the text held back was written after the deletion");
        assert!(!directory.thread_file(2).exists(), "the failed write was tried again after the deletion");
    }
}
