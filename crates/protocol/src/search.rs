//! What a [`ClientMessage::Search`](crate::ClientMessage::Search) finds among the daemon's threads, as T3 Code's
//! command palette finds them: the threads whose title, branch, or project match, best first, and then the threads
//! whose messages match, each with the best of its messages.

use crate::{ItemId, ThreadId};
use serde::{Deserialize, Serialize};

/// `character` as searching compares it, on both ends, so that the interface finds in a thread what the daemon found
/// in it: its case folded, and a curly apostrophe straight, as a keyboard that types curly ones has them typed. One
/// that folds to more than one character stays as it is, so that a text and its fold have the same characters.
pub fn folded(character: char) -> char {
    match character {
        'ς' => 'σ',
        '\u{2018}' | '\u{2019}' => '\'',
        character => {
            let mut lower = character.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(lower), None) => lower,
                _ => character,
            }
        }
    }
}

/// A stretch of a text, from the character numbered `start` to the one before `end`, counting characters, not bytes,
/// from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marked {
    pub start: u32,
    pub end: u32,
}

/// A thread whose title, branch, or project matched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundThread {
    pub thread: ThreadId,
    /// Why it matched where its title holds no match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<Hint>,
}

/// What matched of a thread found where its title holds no match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hint {
    pub field: HintField,
    /// The field as it was matched, which [`Self::marks`] mark.
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<Marked>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HintField {
    /// The branch its folder is on.
    Branch,
    /// The title of its project.
    Project,
}

/// A thread whose messages matched, by the best of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundMessage {
    pub thread: ThreadId,
    /// The message, an item of the thread's conversation.
    pub item: ItemId,
    /// Whether it is the user's message, rather than the agent's reply.
    pub user: bool,
    /// The message where it matched, on one line: a few words before the match and what follows, at most 240
    /// characters, with an ellipsis where it was cut.
    pub snippet: String,
    /// Where the snippet holds what was searched for, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<Marked>,
    /// What to find in the thread to come to the match, as the snippet writes it: the words searched for, as they
    /// stand together in it, or else the longest of them.
    pub find: String,
}
