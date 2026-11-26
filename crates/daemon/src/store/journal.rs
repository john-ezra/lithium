use super::Change;
use nullcode_protocol::{ItemId, ThreadEvent, encode};
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

/// How long appended text waits to be joined by the appends after it before it is written. A reply streams as
/// many small appends, and a line for each would keep many times more framing than text; a crash loses at most
/// this much of a reply that it cut off anyway.
pub(crate) const COMBINE_FOR: Duration = Duration::from_secs(1);

/// A thread's file, open for appending the thread's changes.
pub(crate) struct Journal(Arc<Mutex<Open>>);

/// The store's hold on a journal, so it can close the journal without keeping its thread alive.
pub(super) struct Shared(Weak<Mutex<Open>>);

struct Open {
    path: PathBuf,
    /// `None` once the store has closed, or a write has failed: nothing more is written.
    file: Option<Arc<File>>,
    /// Where the file's whole lines end, while a line cut short by a crash follows them.
    torn_after: Option<u64>,
    /// Text appended to one item and not yet written.
    run: Option<Run>,
    /// How many runs have begun, so a run's timer can tell whether its run is still the one held back.
    runs: u64,
}

struct Run {
    item: ItemId,
    text: String,
}

impl Journal {
    pub(super) fn new(path: PathBuf, file: File, torn_after: Option<u64>) -> (Self, Shared) {
        let open = Arc::new(Mutex::new(Open { path, file: Some(Arc::new(file)), torn_after, run: None, runs: 0 }));
        let shared = Shared(Arc::downgrade(&open));
        (Self(open), shared)
    }

    /// Records `event` in the file. Consecutive appends to one item are held back and written as one change: when
    /// any other change is recorded, once [`COMBINE_FOR`] has passed since the first of them, or when the store
    /// closes. The end of a turn is then synced to disk, off this caller's thread. Must be called inside a Tokio
    /// runtime.
    pub(crate) fn record(&self, event: &ThreadEvent) {
        let mut open = lock(&self.0);
        if let ThreadEvent::TextAppended { item, text } = event {
            if let Some(run) = open.run.as_mut().filter(|run| run.item == *item) {
                run.text.push_str(text);
                return;
            }
            let lines = open.take_run();
            open.write(&lines);
            open.run = Some(Run { item: *item, text: text.clone() });
            open.runs += 1;
            self.end_run_later(open.runs);
            return;
        }
        let mut lines = open.take_run();
        lines.extend(encode(&Change::Thread(event.clone())));
        open.write(&lines);
        if *event == ThreadEvent::TurnCompleted {
            open.sync_later();
        }
    }

    fn end_run_later(&self, run: u64) {
        let journal = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            tokio::time::sleep(COMBINE_FOR).await;
            let Some(journal) = journal.upgrade() else {
                return;
            };
            let mut open = lock(&journal);
            if open.runs == run {
                let lines = open.take_run();
                open.write(&lines);
            }
        });
    }
}

impl Shared {
    pub(super) fn is_live(&self) -> bool {
        self.0.strong_count() > 0
    }

    /// Writes what the journal holds back, syncs its file to disk, and ends its recording.
    pub(super) fn close(&self) {
        let Some(journal) = self.0.upgrade() else {
            return;
        };
        let mut open = lock(&journal);
        let lines = open.take_run();
        open.write(&lines);
        if let Some(file) = open.file.take()
            && let Err(error) = file.sync_data()
        {
            eprintln!("nullcoded: cannot sync {} to disk: {error}", open.path.display());
        }
    }
}

impl Open {
    /// The held-back run as a line to write, or nothing.
    fn take_run(&mut self) -> Vec<u8> {
        self.run.take().map_or_else(Vec::new, |Run { item, text }| {
            encode(&Change::Thread(ThreadEvent::TextAppended { item, text }))
        })
    }

    fn write(&mut self, lines: &[u8]) {
        let Some(file) = self.file.as_deref().filter(|_| !lines.is_empty()) else {
            return;
        };
        let written = match self.torn_after.take() {
            Some(whole) => file.set_len(whole).and_then(|()| (&*file).write_all(lines)),
            None => (&*file).write_all(lines),
        };
        if let Err(error) = written {
            // Writing on after a failure could leave a broken line inside the file, where it cannot be told from
            // damage; stopping leaves it at the end, where loading drops it.
            eprintln!("nullcoded: cannot write to {}, so this thread is no longer saved: {error}", self.path.display());
            self.file = None;
        }
    }

    fn sync_later(&self) {
        let Some(file) = self.file.clone() else {
            return;
        };
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(error) = file.sync_data() {
                eprintln!("nullcoded: cannot sync {} to disk: {error}", path.display());
            }
        });
    }
}

fn lock(open: &Mutex<Open>) -> MutexGuard<'_, Open> {
    // Nothing panics while the lock is held except on a bug that already broke the journal.
    open.lock().expect("the journal is consistent")
}

#[cfg(test)]
mod tests {
    use super::COMBINE_FOR;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use nullcode_protocol::{ItemId, ItemKind, ThreadEvent};
    use std::time::Duration;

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
        let journal = store.create("Test agent").unwrap().journal;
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
        let journal = store.create("Test agent").unwrap().journal;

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
        let journal = store.create("Test agent").unwrap().journal;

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
        let journal = store.create("Test agent").unwrap().journal;
        journal.record(&appended(0, "held back"));

        store.close();
        journal.record(&ThreadEvent::TurnCompleted);
        tokio::time::sleep(Duration::from_secs(2)).await;

        assert_eq!(directory.changes(1), [appended_line(0, "held back")]);
    }
}
