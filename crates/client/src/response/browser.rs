//! Answers to [`crate::commands::browser`].

use lithium_protocol::BrowserEvent;

#[derive(Clone, Debug, PartialEq)]
pub enum BrowserResponse {
    Event(BrowserEvent),
    Ended,
    Failed(String),
}
