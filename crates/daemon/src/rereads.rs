//! What the daemon reads of each thread from somewhere else, such as Git, and reads again when it may have changed.
//! Never polled: one read at a time for each thread, and one more for all the asking that came while one was running.

use crate::thread::Thread;
use lithium_protocol::ThreadEvent;
use std::sync::{Arc, Weak};
use tokio::sync::mpsc;

#[derive(Clone)]
pub(crate) struct Rereads(mpsc::UnboundedSender<()>);

impl Rereads {
    /// Reads after each change of the thread's own that `after` picks out, until the thread or this is gone. Must be
    /// called inside a Tokio runtime.
    pub(crate) fn follow<F: Future<Output = ()> + Send + 'static>(
        thread: &Arc<Thread>,
        after: fn(&ThreadEvent) -> bool,
        read: impl Fn(Arc<Thread>) -> F + Send + 'static,
    ) -> Self {
        let (asking, asked) = mpsc::unbounded_channel();
        let changed = asking.clone();
        thread.watch(move |_, event| {
            if after(event) {
                // The reader ends only with the thread.
                let _ = changed.send(());
            }
        });
        tokio::spawn(answer(Arc::downgrade(thread), asked, read));
        Self(asking)
    }

    pub(crate) fn read(&self) {
        // The reader ends only with the thread, after which no one can ask.
        let _ = self.0.send(());
    }
}

async fn answer<F: Future<Output = ()>>(
    thread: Weak<Thread>,
    mut asked: mpsc::UnboundedReceiver<()>,
    read: impl Fn(Arc<Thread>) -> F,
) {
    while asked.recv().await.is_some() {
        // One read answers every ask, and every change, that came before it begins.
        while asked.try_recv().is_ok() {}
        let Some(thread) = thread.upgrade() else { return };
        // Boxed, since a task is as large as its largest wait, and every thread has this one from the daemon's start.
        Box::pin(read(thread)).await;
    }
}
