use super::streams::Source;
use crate::daemon::{Start, no_such_thread};
use crate::machines::Machines;
use crate::thread::{Changes, Thread};
use lithium_protocol::{
    Ended, Failure, Held, Replier, Streamed, Streamer, Thread as Snapshot, ThreadEvent, ThreadUpdate, Todo, TodoState,
};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

/// A start, until the stream of the thread it makes is open.
pub(super) struct Starting {
    pub(super) reply: Replier<()>,
    pub(super) streamer: Streamer<ThreadUpdate, ()>,
    pub(super) start: Start,
}

/// What a thread's stream says: the thread as it stands, but for what the client holds of it, then each of its events,
/// numbered by the thread's count.
pub(super) struct ThreadFeed {
    linked: Option<Arc<Machines>>,
    thread: Arc<Thread>,
    /// The thread as it is first sent, and what the client said it holds of it.
    first: Option<(Snapshot, Option<Held>)>,
    events: Changes,
    /// Whether the client knows [`TodoState::Failed`].
    knows_failed: bool,
}

impl ThreadFeed {
    pub(super) fn of(
        thread: Arc<Thread>,
        linked: Option<Arc<Machines>>,
        held: Option<Held>,
        knows_failed: bool,
    ) -> Result<Self, Failure> {
        let (snapshot, events) = thread.subscribe().ok_or_else(|| Failure::not_found(no_such_thread(thread.id())))?;
        Ok(Self { thread, linked, first: Some((snapshot, held)), events, knows_failed })
    }

    fn told<'a>(&self, todos: impl Iterator<Item = &'a mut Todo>) {
        for todo in todos.filter(|todo| !self.knows_failed && todo.state == TodoState::Failed) {
            todo.state = TodoState::Pending;
        }
    }

    fn snapshot(&self, thread: Snapshot, held: Option<Held>) -> Streamed<(u64, ThreadUpdate), ()> {
        let mut thread = Box::new(thread);
        if let Some(machines) = &self.linked {
            for task in &mut thread.tasks {
                machines.linked_task(task);
            }
        }
        for item in &mut thread.items {
            // Only then, as an item shared with the thread is copied to change it.
            if !self.knows_failed && item.todos.iter().any(|todo| todo.state == TodoState::Failed) {
                self.told(item.todos.iter_mut());
            }
        }
        // Compared as it would be sent.
        let update = match held.and_then(|held| held.leave_out(&mut thread)) {
            Some(left_out) => ThreadUpdate::Resumed { thread, left_out },
            None => ThreadUpdate::Snapshot { thread },
        };
        Streamed::Item((self.events.count(), update))
    }
}

impl Source<(u64, ThreadUpdate), ()> for ThreadFeed {
    async fn next(&mut self) -> Streamed<(u64, ThreadUpdate), ()> {
        if let Some((thread, held)) = self.first.take() {
            return self.snapshot(thread, held);
        }
        match self.events.numbered().await {
            Ok((number, mut event)) => {
                if let Some(machines) = &self.linked
                    && let ThreadEvent::TaskStarted { task } = &mut event
                {
                    machines.linked_task(task);
                }
                if let ThreadEvent::TodosChanged { changed, .. } = &mut event {
                    self.told(changed.iter_mut().map(|(_, todo)| todo));
                }
                Streamed::Item((number, ThreadUpdate::Event { event }))
            }
            Err(RecvError::Lagged(_)) => match self.thread.subscribe() {
                Some((thread, events)) => {
                    self.events = events;
                    self.snapshot(thread, None)
                }
                None => Streamed::End(Ended::Deleted),
            },
            // A thread's events end only once it is deleted.
            Err(RecvError::Closed) => Streamed::End(Ended::Deleted),
        }
    }
}
