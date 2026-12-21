//! A file's change as Git writes it: its hunks read into lines, each numbered as its sides number it.

use crate::comments::{Point, QuotedLine, Side, Sign};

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
    hunks
        .split_inclusive('\n')
        .map(|line| line.strip_suffix('\n').unwrap_or(line))
        .map(|line| match line.as_bytes().first() {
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
        })
        .collect()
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
