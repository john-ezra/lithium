//! Answers to [`crate::commands::thread`].

use super::Response;
use lithium_protocol::{DaemonMessage, RemovableWorktree, RetitleOutcome, ThreadId};

#[derive(Clone, Debug, PartialEq)]
pub enum ThreadResponse {
    /// The worktree that deleting the thread may remove; none where it could remove none.
    Worktree(Option<RemovableWorktree>),
    /// The thread's file holds the change.
    Organized,
    /// The thread is deleted, with, where its worktree was to be removed and was not, why.
    Deleted(Option<String>),
    /// The thread asked for, a fork, or a side chat, now held and followed.
    Opened(ThreadId),
    /// The daemon did not rewind the thread, for this reason, and nothing of it changed.
    NotRewound(String),
    Retitled(RetitleOutcome),
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    match *message {
        DaemonMessage::Worktree { removable, .. } => Ok(Response::Thread(ThreadResponse::Worktree(removable))),
        DaemonMessage::Organized { .. } => Ok(Response::Thread(ThreadResponse::Organized)),
        DaemonMessage::Deleted { not_removed, .. } => Ok(Response::Thread(ThreadResponse::Deleted(not_removed))),
        DaemonMessage::Opened { thread } => Ok(Response::Thread(ThreadResponse::Opened(thread.id))),
        DaemonMessage::NotRewound { reason, .. } => Ok(Response::Thread(ThreadResponse::NotRewound(reason))),
        DaemonMessage::Retitled { retitled, .. } => Ok(Response::Thread(ThreadResponse::Retitled(retitled))),
        _ => Err(message),
    }
}

impl ThreadResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Worktree(_)
            | Self::Organized
            | Self::Deleted(_)
            | Self::Opened(_)
            | Self::NotRewound(_)
            | Self::Retitled(_) => true,
        }
    }
}
