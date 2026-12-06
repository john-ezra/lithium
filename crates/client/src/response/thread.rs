//! Answers to [`crate::commands::thread`].

use super::Response;
use lithium_protocol::DaemonMessage;

#[derive(Clone, Debug, PartialEq)]
pub enum ThreadResponse {}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    Err(message)
}

impl ThreadResponse {
    pub(super) fn last(&self) -> bool {
        match *self {}
    }
}
