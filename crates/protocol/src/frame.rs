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

/// How many bytes [`encode`] writes of `message`, but for the newline at its end, as a part of a message is written
/// within it: counted as they are written, and kept nowhere.
pub fn written(message: &impl Serialize) -> usize {
    let mut counted = Counted(0);
    serde_json::to_writer(&mut counted, message).expect("protocol messages have string keys and always encode");
    counted.0
}

/// A writer that keeps only how many bytes it was given.
struct Counted(usize);

impl std::io::Write for Counted {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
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

    /// What [`written`] counts of a message is what [`encode`] writes of it, every character escaped as it is.
    #[test]
    fn what_is_counted_of_a_message_is_what_is_written_of_it() {
        let every: String = (0..=0x7f).map(char::from).chain(['é', '→', '\u{fffd}', '😀']).collect();
        for text in every.chars().map(String::from).chain([every.clone()]) {
            assert_eq!(written(&text), encode(&text).len() - 1, "{text:?}");
        }
    }
}
