use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::error::Category;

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
