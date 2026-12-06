//! Answers to [`crate::commands::files`].

use super::Response;
use lithium_protocol::DaemonMessage;

#[derive(Clone, Debug, PartialEq)]
pub enum FilesResponse {}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    Err(message)
}

impl FilesResponse {
    pub(super) fn last(&self) -> bool {
        match *self {}
    }
}
