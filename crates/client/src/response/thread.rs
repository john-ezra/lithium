//! Answers to [`crate::commands::thread`].

use super::Response;
use lithium_protocol::{DaemonMessage, RemovableWorktree};

#[derive(Clone, Debug, PartialEq)]
pub enum ThreadResponse {
    /// The worktree that deleting the thread may remove; none where it could remove none.
    Worktree(Option<RemovableWorktree>),
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    match *message {
        DaemonMessage::Worktree { removable, .. } => Ok(Response::Thread(ThreadResponse::Worktree(removable))),
        _ => Err(message),
    }
}

impl ThreadResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Worktree(_) => true,
        }
    }
}
