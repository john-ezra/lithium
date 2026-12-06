//! Answers to [`crate::commands::search`].

use super::Response;
use lithium_protocol::{DaemonMessage, FoundMessage, FoundThread};

#[derive(Clone, Debug, PartialEq)]
pub enum SearchResponse {
    /// `threads` matched by title, branch, or project, best first, at most 20; `messages` holds at most 10 others
    /// whose messages matched, best first.
    Found { threads: Vec<FoundThread>, messages: Vec<FoundMessage> },
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    match *message {
        DaemonMessage::Found { threads, messages } => Ok(Response::Search(SearchResponse::Found { threads, messages })),
        _ => Err(message),
    }
}

impl SearchResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Found { .. } => true,
        }
    }
}
