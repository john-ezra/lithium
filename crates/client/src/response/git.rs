//! Answers to [`crate::commands::git`].

use super::Response;
use lithium_protocol::DaemonMessage;

#[derive(Clone, Debug, PartialEq)]
pub enum GitResponse {}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    Err(message)
}

impl GitResponse {
    pub(super) fn last(&self) -> bool {
        match *self {}
    }
}
