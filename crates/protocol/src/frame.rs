use serde::Serialize;
use serde::de::DeserializeOwned;

/// Encodes `message` as one line: its JSON and a newline. Compact JSON escapes every newline inside a string, so
/// the newline at the end is the only one.
pub fn encode(message: &impl Serialize) -> Vec<u8> {
    let mut line = serde_json::to_vec(message).expect("protocol messages have string keys and always encode");
    line.push(b'\n');
    line
}

/// Decodes one line, with or without its newline.
pub fn decode<T: DeserializeOwned>(line: &str) -> Result<T, DecodeError> {
    serde_json::from_str(line).map_err(DecodeError)
}

/// A line that is not a message of the expected type.
#[derive(Debug)]
pub struct DecodeError(serde_json::Error);

impl std::fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "not a protocol message: {}", self.0)
    }
}

impl std::error::Error for DecodeError {}

impl From<DecodeError> for std::io::Error {
    fn from(error: DecodeError) -> Self {
        std::io::Error::new(std::io::ErrorKind::InvalidData, error)
    }
}
