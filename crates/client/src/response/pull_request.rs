//! Answers to [`crate::commands::pull_request`].

use super::Response;
use lithium_protocol::DaemonMessage;

#[derive(Clone, Debug, PartialEq)]
pub enum PullRequestResponse {}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    Err(message)
}

impl PullRequestResponse {
    pub(super) fn last(&self) -> bool {
        match *self {}
    }
}
