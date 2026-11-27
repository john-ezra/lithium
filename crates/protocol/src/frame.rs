use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::error::Category;

/// Encodes `message` as one line: its JSON and a newline. Compact JSON escapes every newline inside a string, so
/// the newline at the end is the only one.
pub fn encode(message: &impl Serialize) -> Vec<u8> {
    let mut line = serde_json::to_vec(message).expect("protocol messages have string keys and always encode");
    line.push(b'\n');
    line
}

/// How many bytes `text` takes as [`encode`] writes it in a message, but for the quotes around it: a quote or a
/// backslash takes two, a control character two or six, as JSON has it, and every other character its UTF-8.
pub fn written(text: &str) -> usize {
    text.bytes()
        .map(|byte| match byte {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
            0x00..=0x1f => 6,
            _ => 1,
        })
        .sum()
}

/// Decodes one line, with or without its newline.
pub fn decode<T: DeserializeOwned>(line: &str) -> Result<T, DecodeError> {
    serde_json::from_str(line).map_err(|error| DecodeError {
        failure: match error.classify() {
            Category::Syntax => Failure::NotJson,
            Category::Data => Failure::WrongShape,
            Category::Eof => Failure::CutShort,
            Category::Io => Failure::Unreadable,
        },
        // The parser gives no position for some failures, such as a wrong value inside a tagged message.
        column: Some(error.column()).filter(|column| *column > 0),
    })
}

/// A line that is not what it was decoded as: how it fails and where, and never what it held, which may be
/// conversation. It is described as what the line is, as in "line 3 is not JSON at column 12".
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

    /// What [`written`] counts of each character is what [`encode`] writes of it.
    #[test]
    fn what_is_counted_of_a_text_is_what_is_written_of_it() {
        let every: String = (0..=0x7f).map(char::from).chain(['é', '→', '\u{fffd}', '😀']).collect();
        for text in every.chars().map(String::from).chain([every.clone()]) {
            assert_eq!(written(&text), encode(&text).len() - 3, "{text:?}");
        }
    }
}
