use super::{Activity, AgentSessionState, Change, HandedOver};
use crate::usage::Used;
use crate::workflows::RunLine;
use lithium_protocol::{ItemId, ThreadEvent, encode};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

/// A reply streams as many small appends, and a line for each would keep many times more framing than text. A crash
/// loses at most this much of a reply it cut off anyway.
pub(crate) const COMBINE_FOR: Duration = Duration::from_secs(1);

/// Synced to disk only as the store closes: a sync costs a fixed amount whatever it syncs, measured at 64 KiB counted
/// and about 140 KB on the device on btrfs, so syncing each turn would write many times what a short turn keeps.
/// Between closes the kernel's writeback brings the file to disk, within 30 seconds by default on Linux. The file is
/// opened for each write and closed after it, so the daemon holds no thread's file open between writes.
pub(crate) struct Journal(Arc<Mutex<OpenJournal>>);

/// Only grows, but for being cut back to its whole lines. Tests stand a failing file in for it.
pub(super) trait Target: Send + Sync {
    fn cut(&self, path: &Path, length: u64) -> io::Result<()>;
    fn append(&self, path: &Path, bytes: &[u8]) -> Result<(), PartialWrite>;
    fn sync(&self, path: &Path) -> io::Result<()>;
}

pub(super) struct OnDisk;

pub(super) struct ThreadFile {
    pub path: PathBuf,
    pub target: Arc<dyn Target>,
    pub length: u64,
    pub whole: u64,
}

#[derive(Debug, PartialEq)]
pub(crate) enum RecordFailure {
    Closed,
    /// In words for the user.
    Failed(String),
}

/// In words for the user.
impl From<RecordFailure> for String {
    fn from(failure: RecordFailure) -> Self {
        match failure {
            RecordFailure::Closed => "the daemon is stopping".to_owned(),
            RecordFailure::Failed(why) => why,
        }
    }
}

pub(super) struct PartialWrite {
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
        OpenOptions::new().write(true).open(path)?.set_len(length)
    }

    fn append(&self, path: &Path, bytes: &[u8]) -> Result<(), PartialWrite> {
        let mut file = Self::open(path).map_err(|error| PartialWrite { landed: 0, error })?;
        let mut landed = 0;
        while landed < bytes.len() {
            match file.write(&bytes[landed..]) {
                Ok(0) => return Err(PartialWrite { landed, error: io::ErrorKind::WriteZero.into() }),
                Ok(count) => landed += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(PartialWrite { landed, error }),
            }
        }
        Ok(())
    }

    fn sync(&self, path: &Path) -> io::Result<()> {
        Self::open(path)?.sync_data()
    }
}

/// Lasts until the store closes, so that closing writes and syncs every thread's file, whether or not anything still
/// holds the thread.
pub(super) struct Shared(Arc<Mutex<OpenJournal>>);

struct OpenJournal {
    path: PathBuf,
    target: Arc<dyn Target>,
    length: u64,
    /// Beyond it lies part of a line, torn by a crash or left by a failed write.
    whole: u64,
    unsynced: bool,
    /// However long writing fails, these are no more than the part of the thread the daemon holds anyway.
    pending: Vec<u8>,
    closed: bool,
    run: Option<Run>,
    /// Lets a run's timer tell whether its run is still the one held back.
    runs: u64,
}

struct Run {
    item: ItemId,
    text: String,
}

/// What the file held up to a moment. Readable while the journal writes, since a line that has landed whole is never
/// written again: the file only grows, and is cut back only to its whole lines.
pub(crate) struct WholeLines {
    path: PathBuf,
    length: u64,
}

impl WholeLines {
    /// Blocks on the disk.
    pub(super) fn read(&self) -> io::Result<Vec<u8>> {
        let mut lines = std::fs::read(&self.path)?;
        lines.truncate(usize::try_from(self.length).unwrap_or(usize::MAX));
        Ok(lines)
    }
}

impl Journal {
    pub(super) fn new(file: ThreadFile) -> (Self, Shared) {
        let ThreadFile { path, target, length, whole } = file;
        let open = OpenJournal {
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

    /// A write that fails loses nothing: the next write that succeeds writes what it held, whole and in order. Must be
    /// called inside a Tokio runtime.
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

    /// Must be called inside a Tokio runtime.
    pub(crate) fn keep(&self, kept: &str) -> bool {
        let mut open = lock(&self.0);
        if open.closed {
            return false;
        }
        open.end_run();
        open.pending.extend(encode(&Change::Kept(AgentSessionState { kept: kept.to_owned() })));
        let _ = open.catch_up();
        true
    }

    /// Records nothing once the store has closed. Must be called inside a Tokio runtime.
    pub(crate) fn activity(&self, activity: Activity) {
        let mut open = lock(&self.0);
        if open.closed {
            return;
        }
        open.end_run();
        open.pending.extend(encode(&Change::Activity(activity)));
        let _ = open.catch_up();
    }

    /// Must be called inside a Tokio runtime.
    pub(crate) fn used(&self, used: &Used) -> bool {
        let mut open = lock(&self.0);
        if open.closed {
            return false;
        }
        open.end_run();
        open.pending.extend(encode(&Change::Used(used.clone())));
        let _ = open.catch_up();
        true
    }

    /// Must be called inside a Tokio runtime.
    pub(crate) fn hand_over(&self, message: ItemId) -> Result<(), String> {
        self.write_whole(&Change::HandedOver(HandedOver { message, stopped: false })).map_err(|unrecorded| {
            match unrecorded {
                RecordFailure::Closed => "the daemon is stopping".to_owned(),
                RecordFailure::Failed(why) => why,
            }
        })
    }

    /// That the turn `opening` opened ended only because the daemon stopped. Must be called inside a Tokio runtime.
    pub(crate) fn stopped(&self, opening: ItemId) {
        let mut open = lock(&self.0);
        if open.closed {
            return;
        }
        open.end_run();
        open.pending.extend(encode(&Change::HandedOver(HandedOver { message: opening, stopped: true })));
        let _ = open.catch_up();
    }

    /// As [`Self::record_whole`], of what a workflow's run goes on from after a restart.
    pub(crate) fn run(&self, line: RunLine) -> Result<(), RecordFailure> {
        self.write_whole(&Change::Run(line))
    }

    /// Unless the file has `event` whole, nothing of it is recorded, now or later. Must be called inside a Tokio
    /// runtime.
    pub(crate) fn record_whole(&self, event: &ThreadEvent) -> Result<(), RecordFailure> {
        self.write_whole(&Change::Thread(event.clone()))
    }

    fn write_whole(&self, change: &Change) -> Result<(), RecordFailure> {
        let mut open = lock(&self.0);
        if open.closed {
            return Err(RecordFailure::Closed);
        }
        open.end_run();
        let line = encode(change);
        open.pending.extend(&line);
        let Err(why) = open.catch_up() else { return Ok(()) };
        // Still whole in what is pending, and last, since only lines that landed whole leave it.
        let unwritten = open.pending.len() - line.len();
        open.pending.truncate(unwritten);
        Err(RecordFailure::Failed(why))
    }

    pub(crate) fn closed(&self) -> bool {
        lock(&self.0).closed
    }

    /// The file's whole lines as they stand, to be read without the journal or anything holding it locked.
    pub(crate) fn whole_lines(&self) -> WholeLines {
        let open = lock(&self.0);
        WholeLines { path: open.path.clone(), length: open.whole }
    }

    /// Whether the file has every change recorded, none held back and none yet to be written.
    pub(crate) fn caught_up(&self) -> bool {
        let open = lock(&self.0);
        open.run.is_none() && open.pending.is_empty()
    }

    /// Waits for a write under way to end. Must be called only while the store is open.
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
    pub(super) fn is(&self, journal: &Journal) -> bool {
        Arc::ptr_eq(&self.0, &journal.0)
    }

    pub(super) fn end(&self) {
        lock(&self.0).closed = true;
    }

    /// Returns whether the disk has every change the journal recorded.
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

impl OpenJournal {
    fn end_run(&mut self) {
        if let Some(Run { item, text }) = self.run.take() {
            self.pending.extend(encode(&Change::Thread(ThreadEvent::TextAppended { item, text })));
        }
    }

    /// Cutting away a torn tail first means the file never has a gap, nor a broken line anywhere but its end. Every
    /// line that lands whole counts as written, even when the write then fails, so that no cut removes it.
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
            Err(PartialWrite { landed, error }) => (landed, Some(error)),
        };
        self.length += landed as u64;
        self.unsynced |= landed > 0;
        let whole_lines = self.pending[..landed].iter().rposition(|byte| *byte == b'\n').map_or(0, |end| end + 1);
        self.whole += whole_lines as u64;
        self.pending.drain(..whole_lines);
        failure.map_or(Ok(()), Err)
    }

    /// The error is in words for the user.
    fn catch_up(&mut self) -> Result<(), String> {
        self.write_pending().map_err(|error| {
            eprintln!("lithiumd: cannot write to {}: {error}", self.path.display());
            error.to_string()
        })
    }
}

fn later(journal: Weak<Mutex<OpenJournal>>, delay: Duration, then: impl FnOnce(&mut OpenJournal) + Send + 'static) {
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        if let Some(open) = journal.upgrade() {
            then(&mut lock(&open));
        }
    });
}

fn lock(open: &Mutex<OpenJournal>) -> MutexGuard<'_, OpenJournal> {
    // Nothing panics while the lock is held except on a bug that already broke the journal.
    open.lock().expect("the journal is consistent")
}

#[cfg(test)]
pub(super) mod tests {
    use super::{COMBINE_FOR, Journal, OnDisk, PartialWrite, Target, ThreadFile};
    use crate::store::tests::{TestDirectory, header};
    use crate::store::{Activity, LoadedThread, Origin, Store, StoredThread, VERSION};
    use crate::usage::Usage;
    use lithium_protocol::{ItemId, ItemKind, SendId, Thread, ThreadEvent, ThreadId};
    use std::collections::VecDeque;
    use std::io;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Clone, Copy)]
    pub(crate) enum Fault {
        Succeeds,
        Refused,
        CutShort(usize),
    }

    struct Failing {
        faults: Faults,
        synced: Arc<AtomicBool>,
    }

    pub(crate) type Faults = Arc<Mutex<VecDeque<Fault>>>;

    impl Target for Failing {
        fn cut(&self, path: &Path, length: u64) -> io::Result<()> {
            OnDisk.cut(path, length)
        }

        fn append(&self, path: &Path, bytes: &[u8]) -> Result<(), PartialWrite> {
            let full = || io::Error::other("no space left");
            let fault = self.faults.lock().unwrap().pop_front();
            match fault {
                None | Some(Fault::Succeeds) => OnDisk.append(path, bytes),
                Some(Fault::Refused) => Err(PartialWrite { landed: 0, error: full() }),
                Some(Fault::CutShort(landed)) => {
                    let landed = landed.min(bytes.len());
                    OnDisk.append(path, &bytes[..landed])?;
                    Err(PartialWrite { landed, error: full() })
                }
            }
        }

        fn sync(&self, path: &Path) -> io::Result<()> {
            OnDisk.sync(path)?;
            self.synced.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    fn failing_journal(
        directory: &TestDirectory,
        store: &Store,
        id: u64,
        faults: Vec<Fault>,
    ) -> (Journal, Arc<AtomicBool>) {
        let (stored, synced) = failing_file(directory, store, id, Arc::new(Mutex::new(faults.into())));
        (stored.journal, synced)
    }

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
        let (thread, kept) = (Thread::new(ThreadId(id), "test", "/"), Default::default());
        let file = ThreadFile { path, target, length: whole, whole };
        (
            store.resume(LoadedThread {
                thread,
                next_item: 0,
                kept,
                origin: Origin::default(),
                handed: None,
                activity: Activity::default(),
                usage: Usage::default(),
                cut: None,
                stopped: Default::default(),
                rested: None,
                file,
            }),
            synced,
        )
    }

    fn exchange(first: u64, prompt: &str, pieces: &[&str]) -> Vec<ThreadEvent> {
        let (message, reply) = (ItemId(first), ItemId(first + 1));
        let mut events = vec![
            ThreadEvent::MessageWaiting {
                agent: None,
                item: message,
                text: prompt.to_owned(),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
                scheduled_task: None,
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

    #[tokio::test]
    async fn a_hand_over_the_file_could_not_take_never_reaches_it() {
        for fault in [Fault::Refused, Fault::CutShort(10)] {
            for changed_after in [false, true] {
                let directory = TestDirectory::new();
                let store = Store::open(&directory.0).unwrap();
                let (journal, _) = failing_journal(&directory, &store, 1, vec![Fault::Succeeds, fault]);
                let waiting = ThreadEvent::MessageWaiting {
                    agent: None,
                    item: ItemId(0),
                    text: "One".to_owned(),
                    send_id: None,
                    selection: None,
                    attachments: Vec::new(),
                    held: false,
                    unattended: false,
                    scheduled_task: None,
                };
                journal.record(&waiting);

                let handed = journal.hand_over(ItemId(0)).is_ok();
                if changed_after {
                    journal.record(&ThreadEvent::MessageWaiting {
                        agent: None,
                        item: ItemId(1),
                        text: "Two".to_owned(),
                        send_id: None,
                        selection: None,
                        attachments: Vec::new(),
                        held: false,
                        unattended: false,
                        scheduled_task: None,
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

        // A piece every 300 milliseconds for three seconds, so that no piece falls due with a run's end.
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

    #[tokio::test(start_paused = true)]
    async fn what_a_deleted_thread_held_back_is_never_written() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let held_back = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        held_back.journal.record(&appended(0, "held back"));

        store.delete(held_back.thread.id, &held_back.journal, &mut Usage::default()).unwrap();
        tokio::time::sleep(Duration::from_secs(10)).await;

        assert!(!directory.thread_file(1).exists(), "the text held back was written after the deletion");
    }
}
