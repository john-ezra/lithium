//! The read-only file viewer, as every app shows a file a thread names in a pane beside it: the file as read, how each
//! line shows, which files open in Preview and what of them is metadata, how find looks through the file, what each of
//! the viewer's keys does, and every word it says. A thread's daemon reads the whole file; an app draws it.
//!
//! Source shows the file's lines, numbered. A Markdown file opens in Preview unless a link names a line, which belongs
//! to Source, and the user switches between the two. Find searches the original text once per change, without keeping
//! a list of matches. An image opens as its picture, fitted to the pane, by its name alone, as
//! [`links::is_picture`](crate::conversation::links::is_picture) judges one.

use crate::data::folded;
use crate::find;
use crate::keys::{Hint, Key, Press};
use std::cell::OnceCell;
use std::ops::Range;
use std::sync::Arc;

/// Past this size the viewer has no find.
pub const SEARCHED_MOST: usize = 64 * 1024 * 1024;

/// As far as a diff is colored. Preview and syntax highlighting both hold a whole document in memory. Past this size
/// only the plain source view runs.
pub const FORMATTED_MOST: usize = 4 * 1024 * 1024;

/// Said where the file shows, while its daemon reads it.
pub const READING: &str = "Reading the file…";

/// Why a file named as an image does not show, where what it holds cannot be drawn.
pub const UNDRAWN: &str = "it does not hold an image that can be shown";

/// Said where the file would show, of a read that failed for `reason`, in the daemon's words or the link's.
pub fn refused(reason: &str) -> String {
    let reason = if reason.is_empty() { "the reason given shows as nothing" } else { reason };
    format!("Cannot show it: {reason}")
}

/// Whether the file at `path` opens in Preview: a Markdown file, by its extension.
pub fn is_markdown(path: &str) -> bool {
    let name = path.trim().rsplit(['/', '\\']).next().unwrap_or(path);
    let markdown = ["md", "markdown", "mdown", "mkd", "mdx"];
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| markdown.iter().any(|known| extension.eq_ignore_ascii_case(known)))
}

/// A Markdown file's metadata and its body. Only a closed block at the very start is front matter, which Preview shows
/// apart, above the rendered text. Its contents are literal, including nested keys and lists.
pub fn front_matter(text: &str) -> (Option<&str>, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Some((first, rest)) = text.split_once('\n')
        && first.trim_end() == "---"
    {
        let mut end = 0;
        for line in rest.split_inclusive('\n') {
            if matches!(line.trim_end(), "---" | "...") {
                let yaml = rest[..end].trim_end_matches(['\r', '\n']);
                return ((!yaml.is_empty()).then_some(yaml), &rest[end + line.len()..]);
            }
            end += line.len();
        }
    }
    (None, text)
}

/// A tab as four spaces, as Lithium shows one elsewhere; a carriage return, which ends a Windows line, as nothing; and
/// any other control character, which would reach a terminal as a command, as a `•`.
fn shows_as(character: char) -> Option<&'static str> {
    match character {
        '\t' => Some("    "),
        '\r' => Some(""),
        '\n' => None,
        character if character.is_control() => Some("•"),
        _ => None,
    }
}

/// Text of the file as it shows.
pub fn shown(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.chars() {
        match shows_as(character) {
            Some(written) => shown.push_str(written),
            None => shown.push(character),
        }
    }
    shown
}

/// Length of `slice` in bytes as it shows.
fn shown_len(slice: &str) -> usize {
    slice.chars().map(|character| shows_as(character).map_or(character.len_utf8(), str::len)).sum()
}

/// Where byte `at` of a line as read is in the line as it shows.
pub fn shown_at(line: &str, at: usize) -> usize {
    shown_len(&line[..at])
}

/// Where byte `at` of a line as it shows is in the line as read, so that what is copied is the file's own text: inside
/// a tab's spaces, the nearer side of the tab; at the end, before a carriage return.
pub fn read_at(line: &str, at: usize) -> usize {
    let mut shown = 0;
    for (byte, character) in line.char_indices() {
        if at <= shown {
            return byte;
        }
        let width = shows_as(character).map_or(character.len_utf8(), str::len);
        if at < shown + width {
            return byte + if at - shown > width / 2 { character.len_utf8() } else { 0 };
        }
        shown += width;
    }
    line.len()
}

/// The file as its daemon read it, with where each line starts.
pub struct FileText {
    text: Arc<str>,
    /// Where each line starts in `text`.
    starts: Vec<usize>,
    /// `text` with each character folded as find compares them, where that keeps its length, so that what is found in
    /// it is at the same bytes in `text`. Made when the file is first searched.
    folded: OnceCell<String>,
}

impl FileText {
    pub fn new(text: &str) -> Self {
        let breaks = text.match_indices('\n').map(|(at, _)| at + 1).filter(|at| *at < text.len());
        let starts = std::iter::once(0).chain(breaks).collect();
        Self { text: text.into(), starts, folded: OnceCell::new() }
    }

    pub fn text(&self) -> &Arc<str> {
        &self.text
    }

    /// How many lines it has: an empty file has one.
    pub fn count(&self) -> usize {
        self.starts.len()
    }

    /// The bytes of a line in the text, counted from nothing, without its line break.
    pub fn bytes(&self, number: usize) -> Range<usize> {
        let last = || self.text.strip_suffix('\n').unwrap_or(&self.text).len();
        self.starts[number]..self.starts.get(number + 1).map_or_else(last, |next| next - 1)
    }

    /// As it shows.
    pub fn line(&self, number: usize) -> String {
        shown(&self.text[self.bytes(number)])
    }

    /// The line, counted from nothing, that the byte is in.
    pub fn line_of(&self, byte: usize) -> usize {
        self.starts.partition_point(|start| *start <= byte).saturating_sub(1)
    }

    /// Whether find looks through it.
    pub fn searchable(&self) -> bool {
        self.text.len() <= SEARCHED_MOST
    }

    /// Whether it is small enough to color and to preview.
    pub fn formatted(&self) -> bool {
        self.text.len() <= FORMATTED_MOST
    }

    fn folded(&self) -> &str {
        self.folded.get_or_init(|| {
            let kept = |character: char| Some(folded(character)).filter(|to| to.len_utf8() == character.len_utf8());
            self.text.chars().map(|character| kept(character).unwrap_or(character)).collect()
        })
    }
}

/// Find in a file. Matches never overlap, each found after the one before it ends, as find finds them in a
/// conversation.
#[derive(Clone, Debug, Default)]
pub struct Finding {
    /// What was typed.
    pub query: String,
    /// `query` folded, as it is sought in the folded text.
    sought: String,
    total: usize,
    /// The match stepped to: the byte it starts at in the file, and how many come before it.
    at: Option<(usize, usize)>,
}

impl Finding {
    /// Looks for what is typed, stepping to the first match at or after line `from`, counted from nothing, or else
    /// to the first of all.
    pub fn search(&mut self, file: &FileText, from: usize) {
        self.sought = find::sought(&self.query).into_iter().collect();
        (self.total, self.at) = (0, None);
        if self.sought.is_empty() || !file.searchable() {
            return;
        }
        let from = file.starts[from.min(file.count() - 1)];
        let mut first = None;
        for (byte, _) in file.folded().match_indices(&self.sought) {
            first = first.or(Some((byte, 0)));
            if self.at.is_none() && byte >= from {
                self.at = Some((byte, self.total));
            }
            self.total += 1;
        }
        self.at = self.at.or(first);
    }

    /// To the next match, or the one before, round to the first from the last and to the last from the first.
    pub fn step(&mut self, file: &FileText, forward: bool) {
        let Some((byte, before)) = self.at else { return };
        let (folded, sought, total) = (file.folded(), self.sought.as_str(), self.total);
        self.at = if forward {
            let after = byte + sought.len();
            let next = folded[after..].find(sought).map(|found| (after + found, before + 1));
            next.or_else(|| Some((folded.find(sought)?, 0)))
        } else {
            let previous = folded[..byte].rfind(sought).map(|found| (found, before.saturating_sub(1)));
            previous.or_else(|| Some((folded.rfind(sought)?, total - 1)))
        };
    }

    /// The line, counted from nothing, of the match stepped to.
    pub fn line(&self, file: &FileText) -> Option<usize> {
        self.at.map(|(byte, _)| file.line_of(byte))
    }

    /// The matches in a line, as byte ranges of the line as it shows, and which of them is the one stepped to.
    pub fn in_line(&self, file: &FileText, number: usize) -> (Vec<Range<usize>>, Option<usize>) {
        if self.total == 0 {
            return (Vec::new(), None);
        }
        let bytes = file.bytes(number);
        let starts: Vec<usize> = file.folded()[bytes.clone()].match_indices(&self.sought).map(|(at, _)| at).collect();
        if starts.is_empty() {
            return (Vec::new(), None);
        }
        let (raw, length) = (&file.text[bytes.clone()], self.sought.len());
        let active =
            self.at.and_then(|(byte, _)| byte.checked_sub(bytes.start).and_then(|rel| starts.binary_search(&rel).ok()));
        let mut ranges = Vec::with_capacity(starts.len());
        // `shows_as` rewrites only ASCII control characters (< 0x20, 0x7f) and Unicode C1 controls (U+0080..=U+009F,
        // whose UTF-8 lead byte is always 0xc2).
        if !raw.bytes().any(|b| b < 0x20 || b == 0x7f || b == 0xc2) {
            for start in starts {
                ranges.push(start..start + length);
            }
        } else {
            let mut raw_at = 0;
            let mut shown_cursor = 0;
            for start in starts {
                shown_cursor += shown_len(&raw[raw_at..start]);
                let from = shown_cursor;
                shown_cursor += shown_len(&raw[start..start + length]);
                raw_at = start + length;
                ranges.push(from..shown_cursor);
            }
        }
        (ranges, active)
    }

    /// Where find stands, beside what was typed, as [`find::count`] says it.
    pub fn count(&self) -> Option<(String, bool)> {
        find::count((!self.sought.is_empty()).then(|| (self.at.map_or(0, |(_, before)| before), self.total)))
    }
}

/// How the viewer stands, for what its keys do and the words it says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    /// Find is open.
    pub finding: bool,
    /// The file is read, and shows as lines: a picture has none to scroll or to find in.
    pub read: bool,
    /// Find looks through it.
    pub searchable: bool,
    /// Preview is offered: a Markdown file small enough to render, read.
    pub previews: bool,
    /// Source shows, where Preview is offered.
    pub source: bool,
    /// Preview keeps to a readable line length.
    pub readable: bool,
    /// The user's editor here can open the file.
    pub edits: bool,
}

impl Standing {
    /// Preview shows.
    pub fn previewing(&self) -> bool {
        self.previews && !self.source
    }
}

/// What a key does in the viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Does {
    Close,
    ReadAgain,
    /// Between Preview and Source.
    Switch,
    /// Between full width and a readable line length, in Preview.
    Width,
    /// Opens the file in the user's editor, at the line in sight.
    Edit,
    Scroll(Scroll),
    EndFind,
    /// To the next match, or with `false` the one before.
    Step(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    /// A row up, or with `true` down.
    Row(bool),
    /// A page up, or with `true` down.
    Page(bool),
    Start,
    End,
}

/// What the key does as the viewer stands, where it does anything. While find is open, what it does not take is typed
/// into find.
pub fn does(press: &Press, standing: &Standing) -> Option<Does> {
    let is = |name: &str| Key::parse(name).is_some_and(|key| press.is(key));
    if standing.finding {
        return match () {
            () if is("escape") => Some(Does::EndFind),
            () if is("enter") => Some(Does::Step(true)),
            () if is("shift+enter") => Some(Does::Step(false)),
            // Space is typed.
            () if is("space") => None,
            () => scroll(&is),
        };
    }
    match () {
        () if is("w") && standing.previewing() => Some(Does::Width),
        () if is("escape") => Some(Does::Close),
        () if is("r") => Some(Does::ReadAgain),
        () if is("p") && standing.previews => Some(Does::Switch),
        // Any file opens in the editor, those the viewer will not show included.
        () if is("e") => Some(Does::Edit),
        () => scroll(&is),
    }
}

fn scroll(is: &impl Fn(&str) -> bool) -> Option<Does> {
    let scroll = match () {
        () if is("up") => Scroll::Row(false),
        () if is("down") => Scroll::Row(true),
        () if is("pageup") => Scroll::Page(false),
        () if is("pagedown") || is("space") => Scroll::Page(true),
        () if is("home") => Scroll::Start,
        () if is("end") => Scroll::End,
        () => return None,
    };
    Some(Does::Scroll(scroll))
}

/// The viewer's keys, the most useful first, with the table's `find`, `threads` and `next` pane keys where the app
/// has them.
pub fn hints(standing: &Standing, find: Option<Hint>, threads: Option<Hint>, next: Option<Hint>) -> Vec<Hint> {
    let read = standing.read;
    let hints = match standing.finding {
        true => vec![
            Some(Hint::own("esc", "end find")),
            Some(Hint::own("enter", "next")),
            Some(Hint::own("shift+enter", "previous")),
            read.then(|| Hint::own("↑↓", "scroll")),
        ],
        false => vec![
            Some(Hint::own("esc", "close")),
            standing.previews.then(|| Hint::own("p", if standing.source { "preview" } else { "source" })),
            standing
                .previewing()
                .then(|| Hint::own("w", if standing.readable { "full width" } else { "readable width" })),
            read.then(|| Hint::own("↑↓", "scroll")),
            find.filter(|_| read && standing.searchable),
            standing.edits.then(|| Hint::own("e", "editor")),
            Some(Hint::own("r", "read again")),
            threads,
            next,
        ],
    };
    hints.into_iter().flatten().collect()
}

/// How the read stands, for the status beside the file's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    Reading,
    Refused,
    /// Read, with this many lines.
    Lines(usize),
    /// Read, and shown as its picture, this many pixels wide and high.
    Picture(u32, u32),
}

/// What the pane's bar says of the file at its right: how its read stands, which view shows, how many lines it has, or
/// how large its picture is; and `on`, the machine it is on, where that is another than the thread shown's, as the
/// page's bar names a thread's. `down` stands in for what it says of the file, where its daemon cannot be reached.
pub fn status(read: Read, standing: &Standing, on: Option<&str>, down: Option<&str>) -> String {
    let status = match (down, read) {
        (Some(down), _) => down.to_owned(),
        (None, Read::Reading) => "reading".to_owned(),
        (None, Read::Refused) => String::new(),
        (None, Read::Lines(_)) if standing.previews => if standing.source { "Source" } else { "Preview" }.to_owned(),
        (None, Read::Lines(1)) => "1 line".to_owned(),
        (None, Read::Lines(count)) => format!("{count} lines"),
        (None, Read::Picture(wide, high)) => format!("{wide} × {high}"),
    };
    match on {
        Some(on) if status.is_empty() => format!("on {on}"),
        Some(on) => format!("on {on} · {status}"),
        None => status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A selection in Source is made over the line as it shows and copied from the file as read, so a tab, a carriage
    /// return or a control character between the two must not change what is copied.
    #[test]
    fn a_selection_copies_the_characters_it_covers() {
        let line = "\tfé\u{7}x\r";
        let copied = |from: usize, to: usize| &line[read_at(line, from)..read_at(line, to)];
        assert_eq!(shown(line), "    fé•x");
        assert_eq!(copied(0, shown(line).len()), "\tfé\u{7}x");
        assert_eq!(copied(4, 7), "fé");
        assert_eq!(copied(1, 5), "\tf");
        assert_eq!(copied(3, 5), "f");
        assert_eq!(copied(7, 10), "\u{7}");
    }

    #[test]
    fn finding_in_line_matches_shown_at_across_plain_and_control_lines() {
        for raw in ["alpha beta alpha gamma alpha", "\talpha\r\u{7}alpha\u{0085}éalpha"] {
            let file = FileText::new(raw);
            let mut finding = Finding { query: "alpha".into(), ..Finding::default() };
            finding.search(&file, 0);
            finding.step(&file, true);
            let (ranges, active) = finding.in_line(&file, 0);
            let expected: Vec<Range<usize>> =
                raw.match_indices("alpha").map(|(at, _)| shown_at(raw, at)..shown_at(raw, at + 5)).collect();
            assert_eq!(ranges, expected, "raw={raw:?}");
            assert_eq!(active, Some(1), "raw={raw:?}");
        }
    }
}
