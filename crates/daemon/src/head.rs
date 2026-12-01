//! Where each thread's folder stands in Git, kept in the thread as Git last said. It is read when asked, as when a
//! client opens the thread or lists the daemon's threads, and whenever one of the thread's turns ends, and never by
//! polling: one read at a time for each thread, and one for all the asking that came while one was running.

use crate::git::Git;
use crate::thread::Thread;
use lithium_protocol::{Head, ThreadEvent};
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use tokio::sync::broadcast::{self, error::RecvError, error::TryRecvError};
use tokio::sync::mpsc;

/// What asks for one thread's folder to be read.
#[derive(Clone)]
pub(crate) struct Heads(mpsc::UnboundedSender<()>);

impl Heads {
    /// Starts reading where `thread`'s folder stands with `git` whenever asked and whenever a turn of the thread ends,
    /// until the thread or this is gone. Must be called inside a Tokio runtime.
    pub(crate) fn follow(thread: &Arc<Thread>, git: Git) -> Self {
        Self::follow_with(thread, move |folder| {
            let git = git.clone();
            async move { git.head(&folder).await }
        })
    }

    /// Starts reading as [`Self::follow`] does, with `head`, which says where a folder stands.
    fn follow_with<F: Future<Output = Option<Head>> + Send + 'static>(
        thread: &Arc<Thread>,
        head: impl Fn(PathBuf) -> F + Send + 'static,
    ) -> Self {
        let (asking, asked) = mpsc::unbounded_channel();
        if let Some(events) = thread.events() {
            tokio::spawn(read(Arc::downgrade(thread), events, asked, head));
        }
        Self(asking)
    }

    /// Asks where the folder stands now. The thread is told once Git has said, if Git says otherwise than before.
    pub(crate) fn read(&self) {
        // The reader ends only with the thread, after which no one can ask.
        let _ = self.0.send(());
    }
}

async fn read<F: Future<Output = Option<Head>>>(
    thread: Weak<Thread>,
    mut events: broadcast::Receiver<ThreadEvent>,
    mut asked: mpsc::UnboundedReceiver<()>,
    head: impl Fn(PathBuf) -> F,
) {
    loop {
        tokio::select! {
            asking = asked.recv() => if asking.is_none() {
                return;
            },
            event = events.recv() => match event {
                // A reader that fell behind may have missed the end of a turn.
                Ok(ThreadEvent::TurnCompleted { .. }) | Err(RecvError::Lagged(_)) => {}
                Ok(_) => continue,
                Err(RecvError::Closed) => return,
            },
        }
        // One read answers every ask, and every turn's end, that came before it begins.
        while asked.try_recv().is_ok() {}
        loop {
            match events.try_recv() {
                Ok(_) | Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Closed) => return,
            }
        }
        let Some(thread) = thread.upgrade() else { return };
        let at = head(PathBuf::from(thread.folder())).await;
        thread.set_head(at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::Account;
    use crate::store::tests::TestDirectory;
    use crate::store::{Origin, Store};
    use crate::test_agent::TestAgent;
    use crate::thread::Sent;
    use lithium_protocol::SendId;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::Semaphore;

    /// However many turns end, and however often a read is asked for, while a read is running, one more read is
    /// enough to say where the folder stands after all of them.
    #[tokio::test(flavor = "multi_thread")]
    async fn every_ask_and_every_turns_end_during_a_read_are_answered_by_one_more_read() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (list, _) = broadcast::channel(16);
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
        let heads = Heads::follow_with(&thread, move |_| {
            let (reads, gate) = counted.clone();
            async move {
                reads.fetch_add(1, Ordering::SeqCst);
                gate.acquire().await.unwrap().forget();
                None
            }
        });
        let (_, mut events) = thread.subscribe().unwrap();
        heads.read();
        while reads.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }

        for text in ["One", "Two", "Three"] {
            thread.send(Sent::typed(text.to_owned())).unwrap();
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
