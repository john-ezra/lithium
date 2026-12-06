//! Answers to [`crate::commands::terminal`].

use super::Response;
use lithium_protocol::DaemonMessage;

#[derive(Clone, Debug, PartialEq)]
pub enum TerminalResponse {}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    Err(message)
}

impl TerminalResponse {
    pub(super) fn last(&self) -> bool {
        match *self {}
    }
}
