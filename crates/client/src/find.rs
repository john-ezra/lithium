//! Find in a conversation, or in a file: what it looks for in what is typed, where in a text it finds it, which match
//! comes next, how it says where it stands, and when what is typed is to be looked for. An app marks the matches in
//! what it draws and moves to the one stepped to.

use crate::data::folded;
use crate::keys::Hint;
use std::ops::Range;
use std::time::Duration;

/// How long typing pauses before find looks.
pub const PAUSE: Duration = Duration::from_millis(100);

/// The most characters find takes.
pub const QUERY_MOST: usize = 200;

/// What its empty field asks for.
pub const ASKS: &str = "Find in thread";

pub fn hints() -> Vec<Hint> {
    vec![Hint::control("enter", "next"), Hint::control("shift+enter", "previous"), Hint::control("esc", "close")]
}

/// What is looked for: the text typed, trimmed and folded as the text it is looked for in is.
pub fn sought(query: &str) -> Vec<char> {
    query.trim().chars().map(folded).collect()
}

/// Byte ranges of `text`, from its start, never overlapping.
pub fn occurrences(text: &str, sought: &[char]) -> Vec<Range<usize>> {
    if sought.is_empty() {
        return Vec::new();
    }
    let characters: Vec<(usize, char)> = text.char_indices().map(|(at, character)| (at, folded(character))).collect();
    let end_of = |index: usize| characters.get(index).map_or(text.len(), |(at, _)| *at);
    let mut ranges = Vec::new();
    let mut index = 0;
    while index + sought.len() <= characters.len() {
        if characters[index..index + sought.len()].iter().map(|(_, character)| character).eq(sought.iter()) {
            ranges.push(characters[index].0..end_of(index + sought.len()));
            index += sought.len();
        } else {
            index += 1;
        }
    }
    ranges
}

/// The match after `at` of `total`, or before it, going round at either end. `total` is not nothing.
pub fn step(at: usize, total: usize, forward: bool) -> usize {
    if forward { (at + 1) % total } else { (at + total - 1) % total }
}

/// Where find stands, said beside what was typed: which match of how many, counted from one, and whether none was
/// found. Nothing where nothing is looked for.
pub fn count(found: Option<(usize, usize)>) -> Option<(String, bool)> {
    match found? {
        (_, 0) => Some(("0/0".to_owned(), true)),
        (at, total) => Some((format!("{}/{total}", at + 1), false)),
    }
}

/// Whether find is open, and whether it has looked for the last change typed in it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Typing {
    open: bool,
    /// Numbers each change typed; `ran` is the last that find has looked for.
    typed: u64,
    ran: u64,
}

impl Typing {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    /// Numbers a change typed.
    pub fn changed(&mut self) -> u64 {
        self.typed += 1;
        self.typed
    }

    /// Whether find is open and has yet to look for the change numbered `typed`, the latest.
    pub fn due(&self, typed: u64) -> bool {
        typed == self.typed && self.ran != typed && self.open
    }

    /// Whether find has looked for what was last typed.
    pub fn looked(&self) -> bool {
        self.ran == self.typed
    }

    /// Find has looked for what was last typed.
    pub fn ran(&mut self) {
        self.ran = self.typed;
    }
}
