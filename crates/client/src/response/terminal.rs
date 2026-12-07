//! Answers to [`crate::commands::terminal`].

use lithium_protocol::TerminalEvent;

/// Of the terminal opened or followed: its screen and then each change, until it ends or fails.
#[derive(Clone, Debug, PartialEq)]
pub enum TerminalResponse {
    Event(TerminalEvent),
    /// Also of a terminal followed that had already ended. One followed as it ended was sent its last screen just
    /// before.
    Ended,
    /// In words for the user.
    Failed(String),
}
