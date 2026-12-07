//! Answers to [`crate::commands::agent`].

use super::Response;
use lithium_protocol::DaemonMessage;

#[derive(Clone, Debug, PartialEq)]
pub enum AgentResponse {
    /// The daemon's file of accounts holds the change, which the offers tell.
    AccountChanged,
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    match *message {
        DaemonMessage::AccountChanged { .. } => Ok(Response::Agent(AgentResponse::AccountChanged)),
        _ => Err(message),
    }
}

impl AgentResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::AccountChanged => true,
        }
    }
}
