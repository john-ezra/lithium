use super::{Change, HandedOver, Kept, Settling};
use lithium_protocol::{ItemId, ThreadEvent, encode};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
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
/// default on Linux.
///
/// The file is opened by its path for each write and closed once the write is done, so however many threads the
/// daemon holds, it holds none of their files open between writes.
pub(crate) struct Journal(Arc<Mutex<Open>>);

/// What a journal writes its lines to: the thread's file at a path, which only grows but for being cut back to its
/// whole lines. Tests stand a failing file in for it.
pub(super) trait Target: Send + Sync {
    fn cut(&self, path: &Path, length: u64) -> io::Result<()>;
    fn append(&self, path: &Path, bytes: &[u8]) -> Result<(), Unwritten>;
    fn sync(&self, path: &Path) -> io::Result<()>;
}

/// The thread's file itself, opened for each of these and closed after it.
pub(super) struct OnDisk;

/// A thread's file as the store read or made it: where it is, what writes to it, its length, and how much of that is
/// whole lines, any part of a line after them having been cut short by a crash.
pub(super) struct ThreadFile {
    pub path: PathBuf,
    pub target: Arc<dyn Target>,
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

impl OnDisk {
    fn open(path: &Path) -> io::Result<File> {
        OpenOptions::new().append(true).open(path)
    }
}

impl Target for OnDisk {
    fn cut(&self, path: &Path, length: u64) -> io::Result<()> {
        Self::open(path)?.set_len(length)
    }

    fn append(&self, path: &Path, bytes: &[u8]) -> Result<(), Unwritten> {
        let mut file = Self::open(path).map_err(|error| Unwritten { landed: 0, error })?;
        let mut landed = 0;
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

    fn sync(&self, path: &Path) -> io::Result<()> {
        Self::open(path)?.sync_data()
    }
}

/// The store's hold on a journal, which lasts until the store closes, so that closing writes the file of every thread
/// the store has opened, and syncs each this daemon has changed, whether or not anything still holds the thread. A
/// daemon that stops lets its threads go as it stops taking clients, before its store closes.
pub(super) struct Shared(Arc<Mutex<Open>>);

struct Open {
    path: PathBuf,
    target: Arc<dyn Target>,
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
    /// A journal for `file`.
    pub(super) fn new(file: ThreadFile) -> (Self, Shared) {
        let ThreadFile { path, target, length, whole } = file;
        let open = Open {
            path,
            target,
            length,
            whole,
            unsynced: false,
            pending: Vec::new(),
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
    /// that succeeds, tried with the next change, a run's end, and at close. Returns false,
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
            later(Arc::downgrade(&self.0), COMBINE_FOR, move |open| {
                if open.runs == run && !open.closed {
                    open.end_run();
                    let _ = open.catch_up();
                }
            });
        } else {
            open.pending.extend(encode(&Change::Thread(event.clone())));
        }
        let _ = open.catch_up();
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
        let _ = open.catch_up();
        true
    }

    /// Records `settling`, what the file keeps for settling the thread by itself, in its place among the changes.
    /// Once the store has closed it records nothing. Must be called inside a Tokio runtime.
    pub(crate) fn settling(&self, settling: Settling) {
        let mut open = lock(&self.0);
        if open.closed {
            return;
        }
        open.end_run();
        open.pending.extend(encode(&Change::Settling(settling)));
        let _ = open.catch_up();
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
        let Err(why) = open.catch_up() else { return Ok(()) };
        // Still whole in what is pending, as only lines that landed whole leave it, and last.
        let unwritten = open.pending.len() - line.len();
        open.pending.truncate(unwritten);
        Err(Unrecorded::Failed(why))
    }

    /// Whether the store has closed, after which nothing is recorded.
    pub(crate) fn closed(&self) -> bool {
        lock(&self.0).closed
    }

    /// Removes the journal's file, once a write it has under way has ended, and ends the journal: it records nothing
    /// more, drops what it held back, and never opens the file again. A file already gone is removed. Must be called
    /// only while the store is open.
    pub(super) fn remove(&self) -> io::Result<()> {
        let mut open = lock(&self.0);
        match std::fs::remove_file(&open.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        open.closed = true;
        open.run = None;
        open.pending.clear();
        open.unsynced = false;
        Ok(())
    }
}

impl Shared {
    /// Whether this is the store's hold on `journal`.
    pub(super) fn is(&self, journal: &Journal) -> bool {
        Arc::ptr_eq(&self.0, &journal.0)
    }

    /// Ends the journal's recording before it has written anything, for a store that closed before it was made.
    pub(super) fn end(&self) {
        lock(&self.0).closed = true;
    }

    /// Ends the journal's recording, once a write it has under way has ended, writes what it holds back, and syncs
    /// its file to disk if the journal has changed it since it was last synced. Returns whether the disk has every
    /// change the journal recorded.
    pub(super) fn save(&self) -> bool {
        let mut open = lock(&self.0);
        open.closed = true;
        open.end_run();
        let written = open.catch_up().is_ok();
        if open.unsynced {
            match open.target.sync(&open.path) {
                Ok(()) => open.unsynced = false,
                Err(error) => eprintln!("lithiumd: cannot sync {} to disk: {error}", open.path.display()),
            }
        }
        if !written {
            eprintln!("lithiumd: stopping before the last changes to {} could be written", open.path.display());
        }
        written && !open.unsynced
    }
}

impl Open {
    /// Ends the held-back run, if there is one, making it a line to write.
    fn end_run(&mut self) {
        if let Some(Run { item, text }) = self.run.take() {
            self.pending.extend(encode(&Change::Thread(ThreadEvent::TextAppended { item, text })));
        }
    }

    /// Writes every pending line after the file's whole lines, first cutting away the part of a line a crash or a
    /// failed write left after them, so the file never has a gap, nor a broken line anywhere but its end. Every
    /// line that lands whole counts as written, even when the write then fails, so no cut removes it. The error says
    /// why something is left pending.
    fn write_pending(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        if self.length > self.whole {
            self.target.cut(&self.path, self.whole)?;
            (self.length, self.unsynced) = (self.whole, true);
        }
        let (landed, failure) = match self.target.append(&self.path, &self.pending) {
            Ok(()) => (self.pending.len(), None),
            Err(Unwritten { landed, error }) => (landed, Some(error)),
        };
        self.length += landed as u64;
        self.unsynced |= landed > 0;
        let whole_lines = self.pending[..landed].iter().rposition(|byte| *byte == b'\n').map_or(0, |end| end + 1);
        self.whole += whole_lines as u64;
        self.pending.drain(..whole_lines);
        failure.map_or(Ok(()), Err)
    }

    /// Writes what is pending, as [`Self::write_pending`] does, saying on stderr why it could not, in which case the
    /// next write tries again. The error says why, in words for the user.
    fn catch_up(&mut self) -> Result<(), String> {
        self.write_pending().map_err(|error| {
            eprintln!("lithiumd: cannot write to {}: {error}", self.path.display());
            error.to_string()
        })
    }
}

/// Does `then` to the journal once `delay` has passed, if the journal is still there.
fn later(journal: Weak<Mutex<Open>>, delay: Duration, then: impl FnOnce(&mut Open) + Send + 'static) {
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        if let Some(open) = journal.upgrade() {
            then(&mut lock(&open));
        }
    });
}

fn lock(open: &Mutex<Open>) -> MutexGuard<'_, Open> {
    // Nothing panics while the lock is held except on a bug that already broke the journal.
    open.lock().expect("the journal is consistent")
}

#[cfg(test)]
pub(super) mod tests {
    use super::{COMBINE_FOR, Journal, OnDisk, Target, ThreadFile, Unwritten};
    use crate::store::tests::{TestDirectory, header};
    use crate::store::{LoadedThread, Origin, Settling, Store, StoredThread, VERSION};
    use lithium_protocol::{ItemId, ItemKind, SendId, Thread, ThreadEvent, ThreadId};
    use std::collections::VecDeque;
    use std::io;
    use std::path::Path;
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
        faults: Faults,
        synced: Arc<AtomicBool>,
    }

    /// How a [`Failing`] file's next writes go wrong, in order, to which more may be added as it is written.
    pub(crate) type Faults = Arc<Mutex<VecDeque<Fault>>>;

    impl Target for Failing {
        fn cut(&self, path: &Path, length: u64) -> io::Result<()> {
            OnDisk.cut(path, length)
        }

        fn append(&self, path: &Path, bytes: &[u8]) -> Result<(), Unwritten> {
            let full = || io::Error::other("no space left");
            let fault = self.faults.lock().unwrap().pop_front();
            match fault {
                None | Some(Fault::Succeeds) => OnDisk.append(path, bytes),
                Some(Fault::Refused) => Err(Unwritten { landed: 0, error: full() }),
                Some(Fault::CutShort(landed)) => {
                    let landed = landed.min(bytes.len());
                    OnDisk.append(path, &bytes[..landed])?;
                    Err(Unwritten { landed, error: full() })
                }
            }
        }

        fn sync(&self, path: &Path) -> io::Result<()> {
            OnDisk.sync(path)?;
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
        let whole = std::fs::metadata(&path).unwrap().len();
        let synced = Arc::new(AtomicBool::new(false));
        let target = Arc::new(Failing { faults, synced: synced.clone() });
        let (thread, kept) = (Thread::new(ThreadId(id), "test", "/"), None);
        let file = ThreadFile { path, target, length: whole, whole };
        (
            store.resume(LoadedThread {
                thread,
                next_item: 0,
                kept,
                origin: Origin::default(),
                handed: None,
                settling: Settling::default(),
                file,
            }),
            synced,
        )
    }

    /// The changes of one exchange whose items start at `first`, the reply streamed in `pieces`.
    fn exchange(first: u64, prompt: &str, pieces: &[&str]) -> Vec<ThreadEvent> {
        let (message, reply) = (ItemId(first), ItemId(first + 1));
        let mut events = vec![
            ThreadEvent::MessageWaiting {
                item: message,
                text: prompt.to_owned(),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
            },
            ThreadEvent::TurnStarted { message, at: None },
            ThreadEvent::ItemStarted { item: reply, kind: ItemKind::AssistantText, text: String::new(), at: None },
        ];
        events.extend(pieces.iter().map(|piece| appended(reply.0, piece)));
        events.extend([ThreadEvent::ItemCompleted { item: reply, at: None }, ThreadEvent::TurnCompleted { at: None }]);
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

        for event in &events {
            journal.record(event);
        }
        store.close();
        drop(store);

        let stored = Store::open(&directory.0).unwrap().load(ThreadId(1)).unwrap();
        assert_eq!(stored.thread, replayed(&events));
        assert_eq!(stored.next_item, 4, "an item id would be handed out again");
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
                let waiting = ThreadEvent::MessageWaiting {
                    item: ItemId(0),
                    text: "One".to_owned(),
                    send_id: None,
                    selection: None,
                    attachments: Vec::new(),
                    held: false,
                    unattended: false,
                };
                journal.record(&waiting);

                let handed = journal.hand_over(ItemId(0)).is_ok();
                if changed_after {
                    journal.record(&ThreadEvent::MessageWaiting {
                        item: ItemId(1),
                        text: "Two".to_owned(),
                        send_id: None,
                        selection: None,
                        attachments: Vec::new(),
                        held: false,
                        unattended: false,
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

    /// A thread's file is synced to disk only as the store closes, so closing must write and sync the file of every
    /// thread the store has opened, whether or not anything still holds the thread: one in the middle of a reply, one
    /// let go with its reply held back, and one let go while a write that failed waits for the next.
    #[tokio::test]
    async fn closing_the_store_writes_and_syncs_every_threads_file_whether_or_not_its_thread_is_still_held() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (held, held_synced) = failing_journal(&directory, &store, 1, vec![]);
        let (gone, gone_synced) = failing_journal(&directory, &store, 2, vec![]);
        let (failed, failed_synced) = failing_journal(&directory, &store, 3, vec![Fault::Refused]);
        held.record(&appended(0, "Held"));
        gone.record(&appended(0, "Gone"));
        failed.record(&ThreadEvent::TurnCompleted { at: None });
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
            at: None,
        });
        for piece in &pieces {
            tokio::time::sleep(Duration::from_millis(10)).await;
            journal.record(&appended(0, piece));
        }
        journal.record(&ThreadEvent::ItemCompleted { item: ItemId(0), at: None });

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
        journal.record(&ThreadEvent::TurnCompleted { at: None });
        tokio::time::sleep(Duration::from_secs(2)).await;

        assert_eq!(directory.changes(1), [appended_line(0, "held back")]);
    }

    /// Text held back to be written as one change would be written by a timer after the thread was deleted, putting a
    /// file back at its path; it is not.
    #[tokio::test(start_paused = true)]
    async fn what_a_deleted_thread_held_back_is_never_written() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let held_back = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        held_back.journal.record(&appended(0, "held back"));

        store.delete(held_back.thread.id, &held_back.journal).unwrap();
        tokio::time::sleep(Duration::from_secs(10)).await;

        assert!(!directory.thread_file(1).exists(), "the text held back was written after the deletion");
    }
}
