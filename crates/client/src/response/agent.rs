//! Answers to [`crate::commands::agent`].

use super::Response;
use lithium_protocol::DaemonMessage;

#[derive(Clone, Debug, PartialEq)]
pub enum AgentResponse {}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    Err(message)
}

impl AgentResponse {
    pub(super) fn last(&self) -> bool {
        match *self {}
    }
}
