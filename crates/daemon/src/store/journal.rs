use super::open_files::OpenFiles;
use super::{Change, Kept};
use nullcode_protocol::{ItemId, ThreadEvent, encode};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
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

/// A thread's file as the store read or made it: open, which file it is, its length, and how much of that is whole
/// lines, any part of a line after them having been cut short by a crash.
pub(super) struct ThreadFile {
    pub path: PathBuf,
    pub file: Arc<dyn Target>,
    pub file_id: FileId,
    pub length: u64,
    pub whole: u64,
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

    /// Why changes clients have seen are missing from the file, if they are: how writing it last failed.
    pub(crate) fn behind(&self) -> Option<String> {
        lock(&self.0).behind.clone()
    }

    /// Whether the journal has changed its file since it was last synced to disk.
    #[cfg(test)]
    fn unsynced(&self) -> bool {
        lock(&self.0).unsynced
    }
}

impl Shared {
    /// The file the journal records to.
    #[cfg(test)]
    pub(super) fn path(&self) -> PathBuf {
        lock(&self.0).path.clone()
    }

    /// Ends the journal's recording before it has written anything, for a store that closed before it was made.
    pub(super) fn end(&self) {
        let mut open = lock(&self.0);
        open.closed = true;
        open.files.release(open.key);
    }

    /// Writes what the journal holds back, syncs its file to disk if the journal has changed it since it was last
    /// synced, opening it again for that if it was closed, and ends its recording, closing the file.
    pub(super) fn close(&self) {
        let mut open = lock(&self.0);
        if open.closed {
            return;
        }
        open.closed = true;
        open.end_run();
        open.write_pending();
        if open.unsynced {
            match open.file().and_then(|file| file.sync()) {
                Ok(()) => open.unsynced = false,
                Err(error) => eprintln!("nullcoded: cannot sync {} to disk: {error}", open.path.display()),
            }
        }
        if open.behind.is_some() {
            eprintln!("nullcoded: stopping before the last changes to {} could be written", open.path.display());
        }
        open.files.release(open.key);
    }
}

impl Open {
    /// The journal's file, open: the one held for it, or else the file at its path opened again, if that is still
    /// the file the journal wrote, at the length the journal left it.
    fn file(&self) -> io::Result<Arc<dyn Target>> {
        if let Some(file) = self.files.get(self.key) {
            return Ok(file);
        }
        let file = OpenOptions::new().append(true).open(&self.path)?;
        let metadata = file.metadata()?;
        if FileId::of(&metadata) != self.file_id {
            return Err(io::Error::other("the thread's file has been replaced by another"));
        }
        if metadata.len() != self.length {
            return Err(io::Error::other("the thread's file has been changed by something other than the daemon"));
        }
        let file: Arc<dyn Target> = Arc::new(file);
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
mod tests {
    use super::{COMBINE_FOR, FileId, Journal, Target, ThreadFile, Unwritten};
    use crate::store::tests::{TestDirectory, header, held_open};
    use crate::store::{LoadedThread, Store, VERSION};
    use nullcode_protocol::{ItemId, ItemKind, Thread, ThreadEvent, ThreadId};
    use std::collections::VecDeque;
    use std::fs::File;
    use std::io::{self, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// How one write to a [`Failing`] file goes wrong.
    enum Fault {
        Refused,
        /// The first so many bytes land, and the rest do not.
        CutShort(usize),
    }

    /// A thread's file whose next writes go wrong as its faults say, in order, and then succeed, and which notes
    /// when it is synced to disk.
    struct Failing {
        file: File,
        faults: Mutex<VecDeque<Fault>>,
        synced: Arc<AtomicBool>,
    }

    impl Target for Failing {
        fn cut(&self, length: u64) -> io::Result<()> {
            self.file.cut(length)
        }

        fn append(&self, bytes: &[u8]) -> Result<(), Unwritten> {
            let full = || io::Error::other("no space left");
            let fault = self.faults.lock().unwrap().pop_front();
            match fault {
                None => self.file.append(bytes),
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
        let path = directory.thread_file(id);
        std::fs::write(&path, header(id, VERSION)).unwrap();
        let file = File::options().append(true).open(&path).unwrap();
        let metadata = file.metadata().unwrap();
        let (file_id, whole) = (FileId::of(&metadata), metadata.len());
        let synced = Arc::new(AtomicBool::new(false));
        let file = Arc::new(Failing { file, faults: Mutex::new(faults.into()), synced: synced.clone() });
        let (thread, kept) = (Thread::new(ThreadId(id), "test", "/"), None);
        let file = ThreadFile { path, file, file_id, length: whole, whole };
        (store.resume(LoadedThread { thread, next_item: 0, kept, file }).journal, synced)
    }

    /// The changes of one exchange whose items start at `first`, the reply streamed in `pieces`.
    fn exchange(first: u64, prompt: &str, pieces: &[&str]) -> Vec<ThreadEvent> {
        let (message, reply) = (ItemId(first), ItemId(first + 1));
        let mut events = vec![
            ThreadEvent::MessageWaiting { item: message, text: prompt.to_owned() },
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
        ThreadEvent::MessageWaiting { item: ItemId(item), text: text.to_owned() }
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
        let journals: Vec<Journal> = (0..5).map(|_| store.create("test", "/").unwrap().journal).collect();
        let (mut most_held, mut most_open) = (0, None);
        for round in 0..2 {
            for (n, journal) in journals.iter().enumerate() {
                journal.record(&waiting(round, &n.to_string()));
                most_held = most_held.max(store.0.files.count());
                most_open = most_open.max(held_open(&directory));
            }
        }
        store.close();

        assert_eq!(most_held, 2, "the store held open more thread files than it may, or fewer than it could");
        assert!(most_open.is_none_or(|open| open <= 2), "{most_open:?} thread files were open at once");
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
        let replaced = store.create("test", "/").unwrap().journal;
        let changed = store.create("test", "/").unwrap().journal;
        let _last = store.create("test", "/").unwrap().journal;
        // The same bytes as the file it replaces, so only which file it is tells them apart.
        let staged = directory.0.join("replacement");
        std::fs::write(&staged, header(1, VERSION)).unwrap();
        std::fs::rename(&staged, directory.thread_file(1)).unwrap();
        let foreign = "{\"type\":\"turn_completed\"}\n";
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
        assert_eq!(std::fs::read_to_string(directory.thread_file(2)).unwrap(), header(2, VERSION) + foreign);
    }

    /// Closing the store syncs every thread file this daemon has changed since it was last synced, opening again each
    /// that was closed to make room, and no other: a file loaded and left as it was holds nothing of this daemon's
    /// for the disk to lack.
    #[tokio::test]
    async fn closing_the_store_syncs_each_file_it_changed_though_closed_and_no_other() {
        let directory = TestDirectory::new();
        let store = Store::open_holding(&directory.0, 2).unwrap();
        std::fs::write(directory.thread_file(1), header(1, VERSION)).unwrap();
        let unchanged = store.resume(store.load(ThreadId(1)).unwrap()).journal;
        let changed: Vec<Journal> = (0..4).map(|_| store.create("test", "/").unwrap().journal).collect();
        for journal in &changed {
            journal.record(&ThreadEvent::TurnCompleted);
        }
        let journals: Vec<&Journal> = [&unchanged].into_iter().chain(&changed).collect();
        let unsynced = || journals.iter().map(|journal| journal.unsynced()).collect::<Vec<_>>();

        let before = unsynced();
        store.close();

        assert_eq!(before, [false, true, true, true, true]);
        assert_eq!(unsynced(), [false; 5], "a changed file was not synced");
        for id in 2..=5 {
            assert_eq!(directory.changes(id), [r#"{"type":"turn_completed"}"#]);
        }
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

        let _other = store.create("test", "/").unwrap().journal;
        tokio::time::sleep(Duration::from_secs(5)).await;

        assert!(failed && journal.behind().is_none(), "the write was not tried again, or failed again");
        assert_eq!(store.load(ThreadId(1)).unwrap().thread, replayed(&events[..1]));
    }

    #[tokio::test(start_paused = true)]
    async fn appends_to_one_item_are_stored_as_one_change_never_one_per_append_or_a_copy_of_the_item() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let journal = store.create("test", "/").unwrap().journal;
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
        let journal = store.create("test", "/").unwrap().journal;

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
        let journal = store.create("test", "/").unwrap().journal;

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
        let journal = store.create("test", "/").unwrap().journal;
        journal.record(&appended(0, "held back"));

        store.close();
        journal.record(&ThreadEvent::TurnCompleted);
        tokio::time::sleep(Duration::from_secs(2)).await;

        assert_eq!(directory.changes(1), [appended_line(0, "held back")]);
    }
}
