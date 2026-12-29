use crate::RequestId;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::error::Category;
use std::collections::HashMap;

/// Compact JSON escapes every newline inside a string, so the newline at the end is the only one.
pub fn encode(message: &impl Serialize) -> Vec<u8> {
    let mut line = serde_json::to_vec(message).expect("protocol messages have string keys and always encode");
    line.push(b'\n');
    line
}

/// With or without its newline.
pub fn decode<T: DeserializeOwned>(line: &str) -> Result<T, DecodeError> {
    serde_json::from_str(line).map_err(|error| described(&error))
}

/// How much of a line goes at once to a client that offers [`crate::PARTS`].
pub const PART: usize = 16 * 1024;

/// An encoded line on its way to a client, whole or in parts. A part is a line of its own, so whatever passes lines on
/// passes parts on too: `+7 ` and a piece of the line that answers request 7, with more of it to come, or `=7 ` and the
/// last piece. No whole line begins so, since each is a JSON object.
pub struct Outgoing {
    request: RequestId,
    line: Vec<u8>,
    sent: usize,
}

impl Outgoing {
    pub fn new(request: RequestId, line: Vec<u8>) -> Self {
        Self { request, line, sent: 0 }
    }

    /// How much of the line is still to be written.
    pub fn left(&self) -> usize {
        self.line.len() - self.sent
    }

    /// What to write next, of at most `most` bytes of the line, and whether the line is then written.
    pub fn next(&mut self, most: usize) -> (Vec<u8>, bool) {
        if self.sent == 0 && self.line.len() <= most {
            return (std::mem::take(&mut self.line), true);
        }
        let rest = &self.line[self.sent..];
        let last = rest.len() <= most;
        let mut cut = rest.len().min(most);
        // Each part is UTF-8 by itself, as every line is.
        while !last && rest[cut] & 0xc0 == 0x80 {
            cut -= 1;
        }
        let mut part = format!("{}{} ", if last { '=' } else { '+' }, self.request.0).into_bytes();
        part.extend_from_slice(&rest[..cut]);
        if !last {
            part.push(b'\n');
        }
        self.sent += cut;
        (part, last)
    }
}

/// The lines under way in parts, by the request each answers.
#[derive(Default)]
pub struct Incoming(HashMap<RequestId, String>);

impl Incoming {
    /// The whole line, once `line`, without its newline, is all of it or the last part of it.
    pub fn take(&mut self, line: String) -> Option<String> {
        let more = line.starts_with('+');
        let part = line.strip_prefix(['+', '=']).and_then(|part| part.split_once(' '));
        let Some((request, piece)) = part.and_then(|(id, piece)| Some((RequestId(id.parse().ok()?), piece))) else {
            return Some(line);
        };
        self.0.entry(request).or_default().push_str(piece);
        if more { None } else { self.0.remove(&request) }
    }
}

pub(crate) fn described(error: &serde_json::Error) -> DecodeError {
    DecodeError {
        failure: match error.classify() {
            Category::Syntax => Failure::NotJson,
            Category::Data => Failure::WrongShape,
            Category::Eof => Failure::CutShort,
            Category::Io => Failure::Unreadable,
        },
        // The parser gives no position for some failures, such as a wrong value inside a tagged message.
        column: Some(error.column()).filter(|column| *column > 0),
    }
}

/// Never holds what the line held, which may be conversation. Its text completes a sentence about the line, as in "line
/// 3 is not JSON at column 12".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeError {
    failure: Failure,
    column: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    NotJson,
    WrongShape,
    CutShort,
    Unreadable,
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self.failure {
            Failure::NotJson => "not JSON",
            Failure::WrongShape => "not of the expected shape",
            Failure::CutShort => "cut short",
            Failure::Unreadable => "unreadable",
        })?;
        match self.column {
            Some(column) => write!(formatter, " at column {column}"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for DecodeError {}

impl From<DecodeError> for std::io::Error {
    fn from(error: DecodeError) -> Self {
        std::io::Error::new(std::io::ErrorKind::InvalidData, format!("a line is {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_cut_in_parts_anywhere_among_anothers_comes_back_as_it_was() {
        let lines = ["{\"a\":\"plain, é, €, 😀 = +7 \"}", "{\"b\":\"😀€é\"}"];
        for most in 4..=lines[0].len() + 1 {
            let mut outgoing = [7, 70]
                .map(RequestId)
                .into_iter()
                .zip(lines)
                .map(|(request, line)| Outgoing::new(request, format!("{line}\n").into_bytes()))
                .collect::<std::collections::VecDeque<_>>();
            let (mut incoming, mut whole) = (Incoming::default(), Vec::new());
            while let Some(mut line) = outgoing.pop_front() {
                let (piece, last) = line.next(most);
                let piece = String::from_utf8(piece).expect("a part is not UTF-8");
                whole.extend(incoming.take(piece.strip_suffix('\n').expect("a part is not a line").to_owned()));
                if !last {
                    outgoing.push_back(line);
                }
            }
            whole.sort();
            assert_eq!(whole, lines, "cut at most every {most} bytes");
        }
    }
}
