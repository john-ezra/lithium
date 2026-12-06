//! Answers to [`crate::commands::thread`].

use super::Response;
use lithium_protocol::DaemonMessage;

#[derive(Clone, Debug, PartialEq)]
pub enum ThreadResponse {
    /// The thread's file holds the change.
    Organized,
    /// The thread is deleted, with, where its worktree was to be removed and was not, why.
    Deleted(Option<String>),
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    match *message {
        DaemonMessage::Organized { .. } => Ok(Response::Thread(ThreadResponse::Organized)),
        DaemonMessage::Deleted { not_removed, .. } => Ok(Response::Thread(ThreadResponse::Deleted(not_removed))),
        _ => Err(message),
    }
}

impl ThreadResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Organized | Self::Deleted(_) => true,
        }
    }
}
