//! Threads whose title, branch, or project match come first, best first, then threads whose messages match, each with
//! the best of its messages.

use crate::{ItemId, ThreadId};
use serde::{Deserialize, Serialize};

/// `threads` matched by title, branch, or project, best first, at most 20; `messages` holds at most 10 others whose
/// messages matched, best first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub threads: Vec<FoundThread>,
    pub messages: Vec<FoundMessage>,
}

/// Both ends fold alike, so that the interface finds in a thread what the daemon found in it. A curly apostrophe folds
/// straight, as a keyboard that types curly ones has them typed. A character that folds to more than one stays as it
/// is, so that a text and its fold have the same characters.
#[inline]
pub fn folded(character: char) -> char {
    if character.is_ascii() {
        return character.to_ascii_lowercase();
    }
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

/// Counting characters, not bytes, from 0, with `end` excluded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkedSpan {
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundThread {
    pub thread: ThreadId,
    /// Set only where its title holds no match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<Hint>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hint {
    pub field: HintField,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<MarkedSpan>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HintField {
    Branch,
    Project,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundMessage {
    pub thread: ThreadId,
    pub item: ItemId,
    pub user: bool,
    /// On one line, at most 240 characters, with an ellipsis where it was cut.
    pub snippet: String,
    /// In the snippet, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<MarkedSpan>,
    /// The words searched for as they stand together in the snippet, or else the longest of them.
    pub find: String,
}
