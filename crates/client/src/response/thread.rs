//! Answers to [`crate::commands::thread`].

use super::Response;
use lithium_protocol::{DaemonMessage, RemovableWorktree};

#[derive(Clone, Debug, PartialEq)]
pub enum ThreadResponse {
    /// The worktree that deleting the thread may remove; none where it could remove none.
    Worktree(Option<RemovableWorktree>),
    /// The thread's file holds the change.
    Organized,
    /// The thread is deleted, with, where its worktree was to be removed and was not, why.
    Deleted(Option<String>),
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    match *message {
        DaemonMessage::Worktree { removable, .. } => Ok(Response::Thread(ThreadResponse::Worktree(removable))),
        DaemonMessage::Organized { .. } => Ok(Response::Thread(ThreadResponse::Organized)),
        DaemonMessage::Deleted { not_removed, .. } => Ok(Response::Thread(ThreadResponse::Deleted(not_removed))),
        _ => Err(message),
    }
}

impl ThreadResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Worktree(_) | Self::Organized | Self::Deleted(_) => true,
        }
    }
}
