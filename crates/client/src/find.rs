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
    vec![Hint::own("enter", "next"), Hint::own("shift+enter", "previous"), Hint::own("esc", "close")]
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
    if text.is_ascii() {
        return ascii_occurrences(text.as_bytes(), sought);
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

fn ascii_occurrences(bytes: &[u8], sought: &[char]) -> Vec<Range<usize>> {
    let len = sought.len();
    // `folded` maps every ASCII byte to its lowercase ASCII equivalent, never producing non-ASCII or uppercase.
    if len > bytes.len() || sought.iter().any(|ch| !ch.is_ascii() || ch.is_ascii_uppercase()) {
        return Vec::new();
    }
    let mut stack = [0u8; 256];
    let heap;
    let needle: &[u8] = if len <= stack.len() {
        for (dst, &ch) in stack[..len].iter_mut().zip(sought) {
            *dst = ch as u8;
        }
        &stack[..len]
    } else {
        heap = sought.iter().map(|&ch| ch as u8).collect::<Vec<u8>>();
        &heap
    };
    let first = needle[0];
    let first_is_alpha = first.is_ascii_lowercase();
    let tail = &needle[1..];
    let last_start = bytes.len() - len;
    let mut ranges = Vec::new();
    let mut index = 0;
    while index <= last_start {
        let found = if first_is_alpha {
            bytes[index..=last_start].iter().position(|&b| (b | 0x20) == first)
        } else {
            bytes[index..=last_start].iter().position(|&b| b == first)
        };
        let Some(offset) = found else { break };
        let start = index + offset;
        if bytes[start + 1..start + len].iter().zip(tail).all(|(&b, &n)| b.to_ascii_lowercase() == n) {
            ranges.push(start..start + len);
            index = start + len;
        } else {
            index = start + 1;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_fast_path_matches_folded_non_overlapping_semantics() {
        assert_eq!(occurrences("aaaa", &sought("aa")), vec![0..2, 2..4]);
        assert_eq!(occurrences("Foo bar FOO_foo", &sought("foo")), vec![0..3, 8..11, 12..15]);
        assert_eq!(occurrences("a_b A_B", &sought("_b")), vec![1..3, 5..7]);
        // Non-ASCII or unfolded uppercase needle never matches ASCII text.
        assert_eq!(occurrences("hello world", &sought("café")), Vec::<Range<usize>>::new());
        assert_eq!(occurrences("HELLO", &['H']), Vec::<Range<usize>>::new());
        // Unicode text keeps curly apostrophe and final-sigma folding.
        assert_eq!(occurrences("it\u{2019}s \u{03c2}", &sought("it's")), vec![0..6]);
        // Query longer than the 256-byte stack buffer exercises heap fallback.
        let long = "Ab".repeat(150);
        assert_eq!(occurrences(&format!("xx{long}yy"), &sought(&long)), vec![2..302]);
    }
}
