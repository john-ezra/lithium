//! Where each thread's folder stands in Git, kept in the thread as Git last said. It is read when asked, as when a
//! client opens the thread or lists the daemon's threads, and whenever one of the thread's turns ends, and never by
//! polling: one read at a time for each thread, and one for all the asking that came while one was running.

use crate::git::Git;
use crate::thread::Thread;
use nullcode_protocol::ThreadEvent;
use std::path::Path;
use std::sync::{Arc, Weak};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::mpsc;

/// What asks for one thread's folder to be read.
pub(crate) struct Heads(mpsc::UnboundedSender<()>);

impl Heads {
    /// Starts reading where `thread`'s folder stands with `git` whenever asked and whenever a turn of the thread ends,
    /// until the thread or this is gone. Must be called inside a Tokio runtime.
    pub(crate) fn follow(thread: &Arc<Thread>, git: Git) -> Self {
        let (asking, asked) = mpsc::unbounded_channel();
        tokio::spawn(read(Arc::downgrade(thread), thread.events(), git, asked));
        Self(asking)
    }

    /// Asks where the folder stands now. The thread is told once Git has said, if Git says otherwise than before.
    pub(crate) fn read(&self) {
        // The reader ends only with the thread, after which no one can ask.
        let _ = self.0.send(());
    }
}

async fn read(
    thread: Weak<Thread>,
    mut events: broadcast::Receiver<ThreadEvent>,
    git: Git,
    mut asked: mpsc::UnboundedReceiver<()>,
) {
    loop {
        tokio::select! {
            asking = asked.recv() => if asking.is_none() {
                return;
            },
            event = events.recv() => match event {
                // A reader that fell behind may have missed the end of a turn.
                Ok(ThreadEvent::TurnCompleted) | Err(RecvError::Lagged(_)) => {}
                Ok(_) => continue,
                Err(RecvError::Closed) => return,
            },
        }
        while asked.try_recv().is_ok() {}
        let Some(thread) = thread.upgrade() else { return };
        let head = git.head(Path::new(&thread.folder())).await;
        thread.set_head(head);
    }
}
