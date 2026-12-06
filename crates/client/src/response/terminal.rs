//! Answers to [`crate::commands::terminal`].

use super::Response;
use lithium_protocol::{DaemonMessage, TerminalEvent};

#[derive(Clone, Debug, PartialEq)]
pub enum TerminalResponse {
    /// Of the terminal opened or followed: its screen and then each change, until it ends or fails.
    Event(TerminalEvent),
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    match *message {
        DaemonMessage::Terminal { event, .. } => Ok(Response::Terminal(TerminalResponse::Event(event))),
        _ => Err(message),
    }
}

impl TerminalResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Event(TerminalEvent::Ended | TerminalEvent::Failed { .. }) => true,
            Self::Event(
                TerminalEvent::Screen { .. } | TerminalEvent::Output { .. } | TerminalEvent::Resized { .. },
            ) => false,
        }
    }
}
