use super::Connection;
use crate::daemon::{Daemon, no_such_thread};
use crate::thread::{Changes, ForkAt, Thread};
use lithium_protocol::{DaemonMessage, NewWorktree, SendId, ThreadId};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinHandle};

#[derive(Clone)]
pub(super) struct Start {
    pub(super) send_id: SendId,
    pub(super) making: StartKind,
}

/// A fork is answered as a start is.
#[derive(Clone)]
pub(super) enum StartKind {
    Thread { agent: Option<String>, folder: String, worktree: Option<NewWorktree>, first: Option<String> },
    Fork { thread: ThreadId, at: ForkAt },
}

pub(super) struct StartTask {
    pub(super) start: Start,
    pub(super) task: JoinHandle<Result<Arc<Thread>, String>>,
}

impl StartTask {
    pub(super) fn carried_out(daemon: &Arc<Daemon>, start: Start) -> Self {
        let daemon = daemon.clone();
        let Start { send_id, making } = start.clone();
        let task = tokio::spawn(async move {
            match making {
                StartKind::Thread { agent, folder, worktree, first } => {
                    daemon.start(send_id, agent.as_deref(), &folder, worktree.as_ref(), first.as_deref()).await
                }
                StartKind::Fork { thread, at } => daemon.fork(send_id, thread, at).await,
            }
        });
        Self { start, task }
    }
}

/// A start that found its thread, until it is answered. Dropped unanswered, because the thread was gone or its follower
/// ended before reading it, it goes back to the connection, which carries the start out afresh.
pub(super) struct UnansweredStart {
    pub(super) start: Option<Start>,
    pub(super) back: mpsc::UnboundedSender<Start>,
}

impl UnansweredStart {
    fn answered(mut self) {
        self.start = None;
    }
}

impl Drop for UnansweredStart {
    fn drop(&mut self) {
        if let Some(start) = self.start.take() {
            // Fails only once the connection has ended, when no one waits for the answer.
            let _ = self.back.send(start);
        }
    }
}

pub(super) enum ThreadRequest {
    Start(Start),
    Open,
}

pub(super) enum Answer {
    Now(Box<DaemonMessage>),
    /// To come from the thread's follower among the thread's events, or from the start carried out afresh.
    Handed(ThreadId),
}

impl Answer {
    fn now(message: DaemonMessage) -> Self {
        Self::Now(Box::new(message))
    }
}

/// A thread the connection follows.
pub(super) struct Follower {
    /// Hands the follower a start sent again.
    again: mpsc::UnboundedSender<UnansweredStart>,
    pub(super) task: AbortHandle,
}

impl<W> Connection<'_, W> {
    /// A connection follows a thread once. A start sent again of a followed thread is answered by the thread's
    /// follower, since the client's copy then begins again.
    pub(super) fn opened_answer(&mut self, asked: ThreadRequest, opened: Result<Arc<Thread>, String>) -> Answer {
        let thread = match opened {
            Ok(thread) => thread,
            Err(reason) => return Answer::now(DaemonMessage::Refused { reason }),
        };
        let id = thread.id();
        match asked {
            ThreadRequest::Open if self.following.contains_key(&id) => Answer::now(DaemonMessage::Refused {
                reason: format!("this connection already follows thread {}", id.0),
            }),
            ThreadRequest::Open => match self.follow_thread(thread) {
                Some(snapshot) => Answer::now(DaemonMessage::Opened { thread: snapshot }),
                None => Answer::now(DaemonMessage::Refused { reason: no_such_thread(id) }),
            },
            ThreadRequest::Start(start) => {
                let unanswered = UnansweredStart { start: Some(start), back: self.back.clone() };
                if let Some(follower) = self.following.get(&id) {
                    if follower.again.send(unanswered).is_err() {
                        self.following.remove(&id);
                    }
                } else if let Some(snapshot) = self.follow_thread(thread) {
                    unanswered.answered();
                    return Answer::now(DaemonMessage::Opened { thread: snapshot });
                }
                Answer::Handed(id)
            }
        }
    }

    /// None when the thread has been deleted.
    fn follow_thread(&mut self, thread: Arc<Thread>) -> Option<lithium_protocol::Thread> {
        let (snapshot, events) = thread.subscribe()?;
        let (again, asked_again) = mpsc::unbounded_channel();
        let id = thread.id();
        let task = self.follow(follow(thread, events, asked_again, self.outbox.clone()));
        self.following.insert(id, Follower { again, task });
        Some(snapshot)
    }
}

pub(super) fn answers_again(message: &DaemonMessage, thread: ThreadId) -> bool {
    matches!(message, DaemonMessage::Opened { thread: whole } if whole.id == thread)
}

/// Returns the thread once it is deleted, as the connection then no longer follows it.
pub(super) async fn follow(
    thread: Arc<Thread>,
    mut events: Changes,
    mut asked_again: mpsc::UnboundedReceiver<UnansweredStart>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    let id = thread.id();
    loop {
        let message = tokio::select! {
            Some(unanswered) = asked_again.recv() => match thread.subscribe() {
                Some((snapshot, resubscribed)) => {
                    events = resubscribed;
                    unanswered.answered();
                    DaemonMessage::Opened { thread: snapshot }
                }
                None => continue,
            },
            event = events.recv() => match event {
                Ok(event) => DaemonMessage::Event { thread: id, event },
                Err(RecvError::Lagged(_)) => match thread.subscribe() {
                    Some((snapshot, resubscribed)) => {
                        events = resubscribed;
                        DaemonMessage::Snapshot { thread: snapshot }
                    }
                    None => DaemonMessage::Gone { thread: id },
                },
                // A thread's events end only once it is deleted.
                Err(RecvError::Closed) => DaemonMessage::Gone { thread: id },
            },
        };
        let gone = matches!(message, DaemonMessage::Gone { .. });
        if outbox.send(message).await.is_err() {
            return None;
        }
        if gone {
            return Some(id);
        }
    }
}
