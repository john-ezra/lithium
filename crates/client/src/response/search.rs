//! Replies to [`crate::commands::search`].

use lithium_protocol::{FoundMessage, FoundThread};

#[derive(Clone, Debug, PartialEq)]
pub enum SearchResponse {
    /// `threads` matched by title, branch, or project, best first, at most 20; `messages` holds at most 10 others
    /// whose messages matched, best first.
    Found { threads: Vec<FoundThread>, messages: Vec<FoundMessage> },
}
