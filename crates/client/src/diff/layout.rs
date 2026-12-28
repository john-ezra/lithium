//! A file's change laid out in rows, in one column or side by side, with the comments on its lines under them. A row is
//! a whole line here: an app that shows a long line in more than one row of its own breaks it as it draws, and
//! numbers only its first piece.

use super::hunks::{HunkLine, Kind, Number, hunked, numbered, place};
use crate::comments::Comment;
use crate::data::{Change, Contents, FileDiff};
use std::collections::BTreeMap;

pub struct Layout {
    /// How many digits the widest number of either side takes.
    pub digits: usize,
    pub rows: Vec<Row>,
}

/// The text of a line is as Git sent it, which the app cleans as it draws. `at` is the line's place among the hunk's
/// lines, by which the app finds its colors; `line` is its place among the file's lines that can be marked, which a
/// note of Git's has none of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// A hunk's header, as Git wrote it.
    Hunk(String),
    /// What is said of a file whose lines do not show.
    Said(String),
    Line {
        old: Option<Number>,
        new: Option<Number>,
        kind: Kind,
        text: String,
        at: usize,
        line: Option<usize>,
    },
    /// Side by side: the line before the change on the left, after it on the right, either missing where the other
    /// side has none to pair with it.
    Pair(Option<Half>, Option<Half>),
    /// A comment, under the row that shows its last line.
    Comment(Comment),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Half {
    pub number: Option<Number>,
    pub kind: Kind,
    pub text: String,
    pub at: usize,
    pub line: Option<usize>,
}

impl Row {
    /// The places of the lines it shows, among the file's lines that can be marked.
    pub fn lines(&self) -> impl Iterator<Item = usize> {
        let (one, other) = match self {
            Row::Hunk(_) | Row::Said(_) | Row::Comment(_) => (None, None),
            Row::Line { line, .. } => (*line, None),
            Row::Pair(left, right) => {
                (left.as_ref().and_then(|half| half.line), right.as_ref().and_then(|half| half.line))
            }
        };
        one.into_iter().chain(other)
    }
}

/// What is said of a file in place of its lines, where none show.
pub fn said(file: &FileDiff) -> Option<String> {
    Some(match &file.contents {
        Contents::Hunks(hunks) if !hunks.is_empty() => return None,
        Contents::Hunks(_) => match (&file.from, file.change) {
            (Some(from), Change::Renamed) => format!("Renamed from {from}, with no line changed."),
            (Some(from), _) => format!("Copied from {from}, with no line changed."),
            (None, Change::Added | Change::Untracked) => "An empty file.".to_owned(),
            (None, Change::Deleted) => "An empty file, deleted.".to_owned(),
            (None, _) => "No line changed: only how Git keeps the file did.".to_owned(),
        },
        Contents::Binary => "A binary file, whose contents do not show.".to_owned(),
        Contents::TooLarge => "Its change is longer than the daemon shows of one file.".to_owned(),
        Contents::Repository => "A repository of its own, whose files do not show.".to_owned(),
        Contents::Unread => "Not read, as a note above says.".to_owned(),
        Contents::Unreadable => "The daemon could not read it.".to_owned(),
        Contents::Withheld => match file.lines {
            Some(_) => "GitHub lists this file without its lines, as its change is too long.".to_owned(),
            None => "GitHub lists this file without lines: it is binary, or none of its lines changed.".to_owned(),
        },
    })
}

/// The file's change, with those of `comments` on its lines under them.
pub fn lay_out(file: &FileDiff, side_by_side: bool, comments: &[Comment]) -> Layout {
    if let Some(said) = said(file) {
        return Layout { digits: 1, rows: vec![Row::Said(said)] };
    }
    let Contents::Hunks(hunks) = &file.contents else { unreachable!("only hunks have nothing said of them") };
    let hunked = hunked(hunks);
    let mut rows = if side_by_side { paired(&hunked) } else { one_column(&hunked) };
    set_comments(&hunked, comments.iter().filter(|comment| comment.path == file.path), &mut rows);
    Layout { digits: super::hunks::digits(&hunked), rows }
}

fn one_column(hunked: &[HunkLine]) -> Vec<Row> {
    let (mut old, mut new, mut line, mut rows) = (0, 0, 0, Vec::new());
    for (at, hunk_line) in hunked.iter().enumerate() {
        match *hunk_line {
            HunkLine::Header { old: from, new: to, text } => {
                (old, new) = (from, to);
                rows.push(Row::Hunk(text.to_owned()));
            }
            HunkLine::Line(kind, text) => {
                let numbers = match kind {
                    Kind::Context => (Some(old), Some(new)),
                    Kind::Added => (None, Some(new)),
                    Kind::Removed => (Some(old), None),
                    Kind::Note => (None, None),
                };
                old += Number::from(matches!(kind, Kind::Context | Kind::Removed));
                new += Number::from(matches!(kind, Kind::Context | Kind::Added));
                let marked = (kind != Kind::Note).then_some(line);
                line += usize::from(marked.is_some());
                let (old, new) = numbers;
                rows.push(Row::Line { old, new, kind, text: text.to_owned(), at, line: marked });
            }
        }
    }
    rows
}

/// The lines removed and added since the last line on both sides pair up, each removed beside the added in its place,
/// once the next line on both sides or the next hunk comes.
fn paired(hunked: &[HunkLine]) -> Vec<Row> {
    let (mut old, mut new, mut line, mut rows) = (0, 0, 0, Vec::new());
    let (mut removed, mut added): (Vec<Half>, Vec<Half>) = (Vec::new(), Vec::new());
    let flush = |removed: &mut Vec<Half>, added: &mut Vec<Half>, rows: &mut Vec<Row>| {
        let (mut left, mut right) = (removed.drain(..), added.drain(..));
        loop {
            match (left.next(), right.next()) {
                (None, None) => break,
                (one, other) => rows.push(Row::Pair(one, other)),
            }
        }
    };
    let half = |number, kind, text: &str, at, line| Half { number, kind, text: text.to_owned(), at, line };
    for (at, hunk_line) in hunked.iter().enumerate() {
        match *hunk_line {
            HunkLine::Header { old: from, new: to, text } => {
                flush(&mut removed, &mut added, &mut rows);
                (old, new) = (from, to);
                rows.push(Row::Hunk(text.to_owned()));
            }
            HunkLine::Line(Kind::Removed, text) => {
                if !added.is_empty() {
                    flush(&mut removed, &mut added, &mut rows);
                }
                removed.push(half(Some(old), Kind::Removed, text, at, Some(line)));
                (old, line) = (old + 1, line + 1);
            }
            HunkLine::Line(Kind::Added, text) => {
                added.push(half(Some(new), Kind::Added, text, at, Some(line)));
                (new, line) = (new + 1, line + 1);
            }
            // Belongs to the line before it: on its side, or on both after a line on both.
            HunkLine::Line(Kind::Note, text) => {
                let note = half(None, Kind::Note, text, at, None);
                match (removed.is_empty(), added.is_empty()) {
                    (_, false) => added.push(note),
                    (false, true) => removed.push(note),
                    (true, true) => rows.push(Row::Pair(Some(note.clone()), Some(note))),
                }
            }
            HunkLine::Line(Kind::Context, text) => {
                flush(&mut removed, &mut added, &mut rows);
                let left = half(Some(old), Kind::Context, text, at, Some(line));
                let right = half(Some(new), Kind::Context, text, at, Some(line));
                rows.push(Row::Pair(Some(left), Some(right)));
                (old, new, line) = (old + 1, new + 1, line + 1);
            }
        }
    }
    flush(&mut removed, &mut added, &mut rows);
    rows
}

fn set_comments<'a>(hunked: &[HunkLine], comments: impl Iterator<Item = &'a Comment>, rows: &mut Vec<Row>) {
    let mut comments = comments.peekable();
    if comments.peek().is_none() {
        return;
    }
    let lines = numbered(hunked);
    let mut under: BTreeMap<usize, Vec<Row>> = BTreeMap::new();
    for comment in comments {
        let Some(last) = place(&lines, comment.last) else { continue };
        let Some(row) = rows.iter().rposition(|row| row.lines().any(|line| line == last)) else { continue };
        under.entry(row).or_default().push(Row::Comment(comment.clone()));
    }
    if under.is_empty() {
        return;
    }
    for (at, row) in std::mem::take(rows).into_iter().enumerate() {
        rows.push(row);
        rows.extend(under.remove(&at).into_iter().flatten());
    }
}

/// What a comment's row says: the lines it is on, and its words.
pub fn comment_said(comment: &Comment) -> String {
    format!("{}: {}", comment.lines(), comment.text)
}
