use super::streams::Source;
use crate::daemon::{Start, no_such_thread};
use crate::machines::Machines;
use crate::thread::{Changes, Thread};
use lithium_protocol::{Ended, Failure, Replier, Streamed, Streamer, Thread as Snapshot, ThreadEvent, ThreadUpdate};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

/// A start, until the stream of the thread it makes is open.
pub(super) struct Starting {
    pub(super) reply: Replier<()>,
    pub(super) streamer: Streamer<ThreadUpdate, ()>,
    pub(super) start: Start,
}

/// What a thread's stream says: the thread as it stands, then each of its events, numbered by the thread's count.
pub(super) struct ThreadFeed {
    linked: Option<Arc<Machines>>,
    thread: Arc<Thread>,
    first: Option<Snapshot>,
    events: Changes,
}

impl ThreadFeed {
    pub(super) fn of(thread: Arc<Thread>, linked: Option<Arc<Machines>>) -> Result<Self, Failure> {
        let (snapshot, events) = thread.subscribe().ok_or_else(|| Failure::not_found(no_such_thread(thread.id())))?;
        Ok(Self { thread, linked, first: Some(snapshot), events })
    }

    fn snapshot(&self, mut thread: Snapshot) -> Streamed<(u64, ThreadUpdate), ()> {
        if let Some(machines) = &self.linked {
            for task in &mut thread.tasks {
                machines.linked_task(task);
            }
        }
        Streamed::Item((self.events.count(), ThreadUpdate::Snapshot { thread: Box::new(thread) }))
    }
}

impl Source<(u64, ThreadUpdate), ()> for ThreadFeed {
    async fn next(&mut self) -> Streamed<(u64, ThreadUpdate), ()> {
        if let Some(thread) = self.first.take() {
            return self.snapshot(thread);
        }
        match self.events.numbered().await {
            Ok((number, mut event)) => {
                if let Some(machines) = &self.linked
                    && let ThreadEvent::TaskStarted { task } = &mut event
                {
                    machines.linked_task(task);
                }
                Streamed::Item((number, ThreadUpdate::Event { event }))
            }
            Err(RecvError::Lagged(_)) => match self.thread.subscribe() {
                Some((thread, events)) => {
                    self.events = events;
                    self.snapshot(thread)
                }
                None => Streamed::End(Ended::Deleted),
            },
            // A thread's events end only once it is deleted.
            Err(RecvError::Closed) => Streamed::End(Ended::Deleted),
        }
    }
}
