//! Answers to [`crate::commands::terminal`].

use lithium_protocol::TerminalEvent;

#[derive(Clone, Debug, PartialEq)]
pub enum TerminalResponse {
    /// Of the terminal opened or followed: its screen and then each change, until it ends or fails.
    Event(TerminalEvent),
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
