//! Never polled: one read at a time for each thread, and one more for all the asking that came while one was running.

use crate::daemon::ThreadTable;
use crate::git::Git;
use crate::thread::Thread;
use lithium_protocol::{Head, ThreadEvent};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio::sync::mpsc;

pub(crate) async fn refresh(thread: &Thread, git: &Git, threads: Option<&ThreadTable>) {
    let folder = PathBuf::from(thread.folder());
    let head = git.head(&folder).await;
    if let Some(at) = &head
        && let Some(table) = threads
        && thread.glance(|held| held.head != head) == Some(true)
        && let Some(top) = git.top(&folder).await
    {
        share(table, git, &folder, &top, at).await;
    } else {
        thread.set_head(head);
    }
}

pub(crate) async fn share(table: &ThreadTable, git: &Git, folder: &Path, top: &Path, head: &Head) {
    let mut sharing: HashMap<PathBuf, Vec<Arc<Thread>>> = HashMap::new();
    for served in table.lock().expect("the thread table is consistent").values() {
        served.thread.glance(|thread| {
            let path = Path::new(&thread.folder);
            if thread.head.as_ref() != Some(head) && (path == folder || path.starts_with(top)) {
                sharing.entry(path.to_owned()).or_default().push(served.thread.clone());
            }
        });
    }
    for (path, threads) in sharing {
        if path == top || path == folder || git.top(&path).await.as_deref() == Some(top) {
            for thread in threads {
                thread.set_head(Some(head.clone()));
            }
        }
    }
}

enum Read {
    One,
    List,
}

#[derive(Clone)]
pub(crate) struct Heads(mpsc::UnboundedSender<Read>);

impl Heads {
    /// Runs until the thread or this is gone. Must be called inside a Tokio runtime.
    pub(crate) fn follow(thread: &Arc<Thread>, git: Git, threads: Weak<ThreadTable>) -> Self {
        Self::follow_with(thread, move |thread, read| {
            let git = git.clone();
            let table = match read {
                Read::One => threads.upgrade(),
                // Every other thread already has its own read queued.
                Read::List => None,
            };
            async move { refresh(&thread, &git, table.as_deref()).await }
        })
    }

    fn follow_with<F: Future<Output = ()> + Send + 'static>(
        thread: &Arc<Thread>,
        head: impl Fn(Arc<Thread>, Read) -> F + Send + 'static,
    ) -> Self {
        let (asking, asked) = mpsc::unbounded_channel();
        let ended = asking.clone();
        thread.watch(move |event| {
            if let ThreadEvent::TurnCompleted { .. } = event {
                // The reader ends only with the thread.
                let _ = ended.send(Read::One);
            }
        });
        tokio::spawn(read(Arc::downgrade(thread), asked, head));
        Self(asking)
    }

    /// The thread is told once Git has said, and only if Git says otherwise than before.
    pub(crate) fn read(&self) {
        // The reader ends only with the thread, after which no one can ask.
        let _ = self.0.send(Read::One);
    }

    pub(crate) fn read_for_list(&self) {
        let _ = self.0.send(Read::List);
    }
}

async fn read<F: Future<Output = ()>>(
    thread: Weak<Thread>,
    mut asked: mpsc::UnboundedReceiver<Read>,
    head: impl Fn(Arc<Thread>, Read) -> F,
) {
    while let Some(mut read) = asked.recv().await {
        // One read answers every ask, and every turn's end, that came before it begins.
        while let Ok(also) = asked.try_recv() {
            if matches!(also, Read::One) {
                read = Read::One;
            }
        }
        let Some(thread) = thread.upgrade() else { return };
        // Boxed, since a task is as large as its largest wait, and every thread has this one from the daemon's start.
        Box::pin(head(thread, read)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::Account;
    use crate::store::tests::TestDirectory;
    use crate::store::{Origin, Store};
    use crate::test_agent::TestAgent;
    use crate::thread::SentMessage;
    use lithium_protocol::SendId;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::Semaphore;

    #[tokio::test(flavor = "multi_thread")]
    async fn every_ask_and_every_turns_end_during_a_read_are_answered_by_one_more_read() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let list = crate::thread::ListSender::new(16);
        let agent = Box::new(TestAgent::new(Duration::ZERO));
        let thread = Arc::new(Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            agent,
            list,
            Account::new(false),
        ));
        let (reads, gate) = (Arc::new(AtomicUsize::new(0)), Arc::new(Semaphore::new(0)));
        let counted = (reads.clone(), gate.clone());
        let heads = Heads::follow_with(&thread, move |_, _| {
            let (reads, gate) = counted.clone();
            async move {
                reads.fetch_add(1, Ordering::SeqCst);
                gate.acquire().await.unwrap().forget();
            }
        });
        let (_, mut events) = thread.subscribe().unwrap();
        heads.read();
        while reads.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }

        for text in ["One", "Two", "Three"] {
            thread.send(SentMessage::typed(text.to_owned())).unwrap();
            while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
            heads.read();
        }
        gate.add_permits(10);
        // Both reads are done once two permits are gone. A third would follow at once, so a moment more would show
        // it; a slow machine could only miss one, never make one.
        while gate.available_permits() > 8 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;

        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }
}
