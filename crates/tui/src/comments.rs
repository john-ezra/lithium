//! A comment the user writes on lines of a thread's changes waits on the composer until the next message is sent, and
//! goes to the agent inside that message's text, so that every provider receives it the same way. The text is T3
//! Code's: a marker where the comment's chip stands in the message, and after the message an envelope holding each
//! comment's file, lines, words, and the lines it is about.

use serde::{Deserialize, Serialize};

const ENVELOPE: &str = "lithium_context";

const ENTRY: &str = "context";

const KIND: &str = "review-comment";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Old,
    New,
}

/// A line as its side of the change numbers it: a removed line by the old file, any other by the new.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    pub side: Side,
    pub number: u64,
}

/// A line of a file's change, as a comment quotes it.
pub struct Quoted<'a> {
    pub sign: char,
    pub old: Option<u64>,
    pub new: Option<u64>,
    pub text: &'a str,
}

impl Quoted<'_> {
    pub fn point(&self) -> Option<Point> {
        match (self.sign, self.old, self.new) {
            ('-', Some(number), _) | (_, Some(number), None) => Some(Point { side: Side::Old, number }),
            (_, _, Some(number)) => Some(Point { side: Side::New, number }),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub path: String,
    /// What the changes were of, as the pane named them.
    pub section: String,
    /// Where the comment sits among the file's lines, found again by number as the change is read again.
    pub first: Point,
    pub last: Point,
    /// The places of its first and last line among the file's changed and unchanged lines, counted from 0.
    pub rows: (usize, usize),
    /// As `+12 to +15`: a sign where every line is added, or every line removed.
    pub range: String,
    pub text: String,
    /// The lines it is about, under a hunk header of their own.
    pub diff: String,
}

impl Comment {
    /// `None` where no line is quoted. `rows` are the places of the first and last of `lines`.
    pub fn new(path: &str, section: &str, rows: (usize, usize), lines: &[Quoted], text: &str) -> Option<Self> {
        let (first, last) = (lines.first()?.point()?, lines.last()?.point()?);
        let side = |number: fn(&Quoted) -> Option<u64>| {
            let numbered: Vec<u64> = lines.iter().filter_map(number).collect();
            (numbered.first().copied().unwrap_or(0), numbered.len())
        };
        let ((old, olds), (new, news)) = (side(|line| line.old), side(|line| line.new));
        let quoted = lines.iter().map(|line| format!("{}{}", line.sign, line.text));
        let diff = std::iter::once(format!("@@ -{old},{olds} +{new},{news} @@")).chain(quoted).collect::<Vec<_>>();
        Some(Self {
            path: path.to_owned(),
            section: section.to_owned(),
            first,
            last,
            rows,
            range: range(lines),
            text: text.trim().to_owned(),
            diff: diff.join("\n"),
        })
    }

    /// As its chip shows it and the marker in the message names it: the file's name and its lines.
    pub fn label(&self) -> String {
        let name = self.path.rsplit(['/', '\\']).next().unwrap_or(&self.path);
        format!("{name} {}", self.lines())
    }

    /// As `L12 to L15`.
    pub fn lines(&self) -> String {
        lines_said(&self.range)
    }

    fn payload(&self) -> String {
        let mut lines = vec![
            format!("file: {}", self.path),
            format!("range: {} ({}-{})", self.range, self.rows.0, self.rows.1),
            format!("section: {}", self.section),
        ];
        if !self.text.trim().is_empty() {
            lines.extend(["comment:".to_owned(), indent(self.text.trim())]);
        }
        if !self.diff.trim().is_empty() {
            lines.extend(["diff:".to_owned(), indent(self.diff.trim_end_matches('\n'))]);
        }
        lines.join("\n")
    }
}

/// T3 Code's `rangeLabel`: the first and last line by the new file's number where they have one.
fn range(lines: &[Quoted]) -> String {
    let number = |line: &Quoted| line.new.or(line.old);
    let (Some(first), Some(last)) = (lines.first().and_then(number), lines.last().and_then(number)) else {
        return "line".to_owned();
    };
    if first > last {
        return if lines.len() == 1 { "line".to_owned() } else { format!("{} lines", lines.len()) };
    }
    let sign = lines[0].sign;
    let mark = if sign != ' ' && lines.iter().all(|line| line.sign == sign) { sign.to_string() } else { String::new() };
    if first == last { format!("{mark}{first}") } else { format!("{mark}{first} to {mark}{last}") }
}

/// `+12 to +15` as `L12 to L15`, and a removed line's as of the file before.
fn lines_said(range: &str) -> String {
    let signed = |part: &str| {
        let sign = part.chars().next().filter(|sign| matches!(sign, '+' | '-'))?;
        let digits = &part[1..];
        (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())).then(|| (sign, digits.to_owned()))
    };
    let parts: Vec<&str> = range.split(" to ").collect();
    let said = match parts[..] {
        [one] => signed(one).map(|(sign, start)| (sign, start, None)),
        [from, to] => match (signed(from), signed(to)) {
            (Some((sign, start)), Some((other, end))) if sign == other => Some((sign, start, Some(end))),
            _ => None,
        },
        _ => None,
    };
    match said {
        None => range.to_owned(),
        Some((sign, start, end)) => {
            let lines = end.map_or_else(|| format!("L{start}"), |end| format!("L{start} to L{end}"));
            if sign == '-' { format!("{lines} (before)") } else { lines }
        }
    }
}

fn indent(text: &str) -> String {
    text.split('\n').map(|line| format!("  {line}")).collect::<Vec<_>>().join("\n")
}

/// So that nothing quoted can close the envelope or open an entry of its own.
fn escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        escaped.push_str(&rest[..at]);
        let after = rest[at + 1..].strip_prefix('/').unwrap_or(&rest[at + 1..]);
        let tag = [ENVELOPE, ENTRY].into_iter().any(|tag| {
            after.get(..tag.len()).is_some_and(|name| name.eq_ignore_ascii_case(tag))
                && !after[tag.len()..].starts_with(|next: char| next.is_alphanumeric() || next == '_')
        });
        escaped.push_str(if tag { "&lt;" } else { "<" });
        rest = &rest[at + 1..];
    }
    escaped.push_str(rest);
    escaped
}

/// The message's text as the agent receives it: what was typed, a marker for each comment, and the envelope.
pub fn sent(typed: &str, comments: &[Comment]) -> String {
    if comments.is_empty() {
        return typed.to_owned();
    }
    let id = |number: usize| format!("{KIND}-{}", number + 1);
    let markers = comments.iter().enumerate().map(|(number, comment)| {
        let label = comment.label().replace(['\r', '\n', ';', ']'], " ");
        let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        format!("[Review comment: {}; ref={}]", escaped(&label), id(number))
    });
    let markers = markers.collect::<Vec<_>>().join(" ");
    let space = if typed.is_empty() || typed.ends_with(char::is_whitespace) { "" } else { " " };
    let entries = comments.iter().enumerate().map(|(number, comment)| {
        format!("<{ENTRY} kind=\"{KIND}\" id=\"{}\">\n{}\n</{ENTRY}>", id(number), escaped(&comment.payload()))
    });
    let entries = entries.collect::<Vec<_>>().join("\n");
    format!("{typed}{space}{markers}\n\n<{ENVELOPE} version=\"1\">\n{entries}\n</{ENVELOPE}>")
}

/// Where a message's comments' envelope begins, if it has one.
fn envelope(text: &str) -> Option<usize> {
    let opening = format!("\n\n<{ENVELOPE} version=\"1\">\n");
    text.rfind(&opening).filter(|_| text.ends_with(&format!("</{ENVELOPE}>")))
}

/// What shows of a message: all but its comments' envelope.
pub fn shown(text: &str) -> &str {
    envelope(text).map_or(text, |at| &text[..at])
}

/// A message's text split into what was typed and what its comments add to it, its markers and envelope, so that a
/// message given back to edit is what was typed, as T3 Code gives one back without its review comments.
pub fn split(text: &str) -> (&str, &str) {
    let Some(at) = envelope(text) else { return (text, "") };
    let mut typed = &text[..at];
    // A marker's label holds no `;` or `]`, so the last opening and `; ref=` before a marker's end are its own.
    while let Some(rest) = typed.strip_suffix(']')
        && let Some(opened) = rest.rfind("[Review comment: ")
        && rest[opened..].rsplit_once("; ref=").is_some_and(|(_, id)| id.starts_with(KIND))
    {
        typed = rest[..opened].trim_end();
    }
    text.split_at(typed.len())
}

/// What was typed of a message, which is what a message given back to edit puts in the box.
pub fn typed(text: &str) -> &str {
    split(text).0
}
