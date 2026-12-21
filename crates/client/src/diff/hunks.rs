//! A file's change as Git writes it: its hunks read into lines, each numbered as its sides number it.

use crate::comments::{Point, QuotedLine, Side, Sign};
use std::ops::Range;

/// A header's number is read as no more than `u32::MAX`, and a hunk holds fewer lines than a `usize` counts, so no
/// count overflows.
pub type Number = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Context,
    Added,
    Removed,
    /// Git's note that the line before it has no line break at its end.
    Note,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HunkLine<'a> {
    Header { old: Number, new: Number, text: &'a str },
    Line(Kind, &'a str),
}

/// A line of a file's change, numbered as its sides number it. Git's notes are none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NumberedLine<'a> {
    pub kind: Kind,
    pub old: Option<Number>,
    pub new: Option<Number>,
    pub text: &'a str,
}

pub fn hunked(hunks: &str) -> Vec<HunkLine<'_>> {
    lines(hunks).map(|(_, line)| line).collect()
}

/// Each line, with the bytes of `hunks` its text is at: without the mark Git starts it with, or its line break.
pub fn lines(hunks: &str) -> impl Iterator<Item = (Range<usize>, HunkLine<'_>)> {
    let mut next = 0;
    hunks.split_inclusive('\n').map(move |whole| {
        let start = next;
        next += whole.len();
        let line = whole.strip_suffix('\n').unwrap_or(whole);
        let read = match line.as_bytes().first() {
            Some(b'@') => {
                let number = |mark: char| {
                    let from = line.find(mark)? + 1;
                    let digits = line[from..].split(|char: char| !char.is_ascii_digit()).next()?;
                    digits.parse::<u32>().ok().map(Number::from)
                };
                HunkLine::Header { old: number('-').unwrap_or(0), new: number('+').unwrap_or(0), text: line }
            }
            // Each mark Git starts a line with is one byte.
            Some(b'+') => HunkLine::Line(Kind::Added, &line[1..]),
            Some(b'-') => HunkLine::Line(Kind::Removed, &line[1..]),
            Some(b' ') => HunkLine::Line(Kind::Context, &line[1..]),
            Some(b'\\') => HunkLine::Line(Kind::Note, line),
            // A line Git would not write, shown whole.
            _ => HunkLine::Line(Kind::Context, line),
        };
        let (HunkLine::Header { text, .. } | HunkLine::Line(_, text)) = read;
        let end = start + line.len();
        (end - text.len()..end, read)
    })
}

/// What a selection of the bytes `chosen` of `hunks` copies: the lines' own text, with the line break between two lines
/// and no mark, header or note of Git's. In one column `side` is none, and the lines removed and added both count, in
/// the order shown; side by side it is the side the selection is in, whose lines alone do.
pub fn selected(hunks: &str, side: Option<Side>, chosen: &Range<usize>) -> String {
    let mut copied = String::new();
    for (bytes, line) in lines(hunks) {
        let shows = match line {
            HunkLine::Header { .. } | HunkLine::Line(Kind::Note, _) => false,
            HunkLine::Line(Kind::Context, _) => true,
            HunkLine::Line(Kind::Removed, _) => side != Some(Side::New),
            HunkLine::Line(Kind::Added, _) => side != Some(Side::Old),
        };
        if !shows || bytes.end < chosen.start || chosen.end < bytes.start {
            continue;
        }
        copied.push_str(&hunks[bytes.start.max(chosen.start)..bytes.end.min(chosen.end)]);
        if chosen.end > bytes.end {
            copied.push('\n');
        }
    }
    copied
}

pub fn numbered<'a>(hunked: &[HunkLine<'a>]) -> Vec<NumberedLine<'a>> {
    let (mut old, mut new, mut lines) = (0, 0, Vec::new());
    for line in hunked {
        match *line {
            HunkLine::Header { old: from, new: to, .. } => (old, new) = (from, to),
            HunkLine::Line(Kind::Note, _) => {}
            HunkLine::Line(kind, text) => {
                let (on_old, on_new) = (kind != Kind::Added, kind != Kind::Removed);
                lines.push(NumberedLine { kind, old: on_old.then_some(old), new: on_new.then_some(new), text });
                old += Number::from(on_old);
                new += Number::from(on_new);
            }
        }
    }
    lines
}

/// How many digits the widest number of either side takes.
pub fn digits(hunked: &[HunkLine]) -> usize {
    let (mut most, mut old, mut new) = (1, 0, 0);
    for line in hunked {
        let numbered = match line {
            HunkLine::Header { old: from, new: to, .. } => {
                (old, new) = (*from, *to);
                continue;
            }
            HunkLine::Line(Kind::Context, _) => (Some(&mut old), Some(&mut new)),
            HunkLine::Line(Kind::Removed, _) => (Some(&mut old), None),
            HunkLine::Line(Kind::Added, _) => (None, Some(&mut new)),
            HunkLine::Line(Kind::Note, _) => (None, None),
        };
        for number in [numbered.0, numbered.1].into_iter().flatten() {
            most = most.max(*number);
            *number += 1;
        }
    }
    most.to_string().len()
}

/// The lines of one side of the change, the side before it where `old`, each by its place among `hunked`, so that the
/// side can be read as one text, as the file reads before the change or after it, and a line inside a comment or a
/// string that began lines before is colored as one.
pub fn side<'a>(hunked: &[HunkLine<'a>], old: bool) -> impl Iterator<Item = (usize, &'a str)> {
    let on = move |kind: Kind| kind == Kind::Context || kind == if old { Kind::Removed } else { Kind::Added };
    hunked.iter().enumerate().filter_map(move |(at, line)| match line {
        HunkLine::Line(kind, text) if on(*kind) => Some((at, *text)),
        _ => None,
    })
}

/// Where a line is among `lines`, by its number on its side, or else on the other side, as T3 Code finds one.
pub fn place(lines: &[NumberedLine], point: Point) -> Option<usize> {
    let on = |side: Side| {
        lines.iter().position(|line| match side {
            Side::Old => line.old == Some(point.number),
            Side::New => line.new == Some(point.number),
        })
    };
    let other = match point.side {
        Side::Old => Side::New,
        Side::New => Side::Old,
    };
    on(point.side).or_else(|| on(other))
}

pub fn quoted(line: &NumberedLine) -> QuotedLine {
    let sign = match line.kind {
        Kind::Added => Sign::Added,
        Kind::Removed => Sign::Removed,
        Kind::Context | Kind::Note => Sign::Unchanged,
    };
    QuotedLine { sign, old: line.old, new: line.new, text: line.text.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy that took a number, a mark or the other side's text would look right until it was used.
    #[test]
    fn a_selection_copies_the_lines_own_text_of_the_side_it_is_in() {
        let hunks = "@@ -1,3 +1,4 @@ fn main\n one\n-\ttwo\n-three\n+\t2\n+\n+3\n@@ -9 +10,2 @@\n nine\n+ten\n\\ No newline at end of file\n";
        let at = |text: &str| hunks.find(text).unwrap();
        let whole = at("one")..at("ten") + 3;

        assert_eq!(selected(hunks, None, &whole), "one\n\ttwo\nthree\n\t2\n\n3\nnine\nten");
        assert_eq!(selected(hunks, Some(Side::Old), &(whole.start..at("nine") + 4)), "one\n\ttwo\nthree\nnine");
        assert_eq!(selected(hunks, Some(Side::New), &whole), "one\n\t2\n\n3\nnine\nten");
        assert_eq!(selected(hunks, None, &(at("ne\n")..at("wo\n"))), "ne\n\tt");
        assert_eq!(selected(hunks, None, &(at("\ttwo")..at("three"))), "\ttwo\n");
    }
}
