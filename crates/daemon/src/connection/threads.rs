use super::streams::Source;
use crate::daemon::{Daemon, no_such_thread};
use crate::thread::{Changes, ForkAt, Thread};
use lithium_protocol::{
    Ended, Failure, NewWorktree, Replier, SendId, Streamed, Streamer, Thread as Snapshot, ThreadId, ThreadUpdate,
};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

#[derive(Clone)]
pub(super) struct Start {
    pub(super) send_id: SendId,
    pub(super) making: StartKind,
}

/// A fork is carried out as a start is.
#[derive(Clone)]
pub(super) enum StartKind {
    Thread { agent: Option<String>, folder: String, worktree: Option<NewWorktree>, first: Option<String> },
    Fork { thread: ThreadId, at: ForkAt },
}

impl Start {
    pub(super) async fn carried_out(self, daemon: Arc<Daemon>) -> Result<Arc<Thread>, Failure> {
        let Start { send_id, making } = self;
        let carried = match making {
            StartKind::Thread { agent, folder, worktree, first } => {
                daemon.start(send_id, agent.as_deref(), &folder, worktree.as_ref(), first.as_deref()).await
            }
            StartKind::Fork { thread, at } => daemon.fork(send_id, thread, at).await,
        };
        carried.map_err(Failure::refused)
    }
}

/// A start, until the stream of the thread it makes is open.
pub(super) struct Starting {
    pub(super) reply: Replier<()>,
    pub(super) streamer: Streamer<ThreadUpdate, ()>,
    pub(super) start: Start,
}

/// What a thread's stream says: the thread as it stands, then each of its events, numbered by the thread's count.
pub(super) struct ThreadFeed {
    thread: Arc<Thread>,
    first: Option<Snapshot>,
    events: Changes,
}

impl ThreadFeed {
    pub(super) fn of(thread: Arc<Thread>) -> Result<Self, Failure> {
        let (snapshot, events) = thread.subscribe().ok_or_else(|| Failure::not_found(no_such_thread(thread.id())))?;
        Ok(Self { thread, first: Some(snapshot), events })
    }
}

impl Source<(u64, ThreadUpdate), ()> for ThreadFeed {
    async fn next(&mut self) -> Streamed<(u64, ThreadUpdate), ()> {
        if let Some(thread) = self.first.take() {
            return Streamed::Item((self.events.count(), ThreadUpdate::Snapshot { thread: Box::new(thread) }));
        }
        match self.events.numbered().await {
            Ok((number, event)) => Streamed::Item((number, ThreadUpdate::Event { event })),
            Err(RecvError::Lagged(_)) => match self.thread.subscribe() {
                Some((thread, events)) => {
                    self.events = events;
                    Streamed::Item((self.events.count(), ThreadUpdate::Snapshot { thread: Box::new(thread) }))
                }
                None => Streamed::End(Ended::Deleted),
            },
            // A thread's events end only once it is deleted.
            Err(RecvError::Closed) => Streamed::End(Ended::Deleted),
        }
    }
}
