//! What passes between a client and a thread's terminal, which runs on the daemon's machine.
//!
//! What a terminal's programs write and what is typed into them are bytes, not text: a program may write any byte,
//! and part of a character in one write and the rest in the next. A line of JSON carries a string of Unicode
//! characters, so the bytes travel as [`Bytes`], written in Base64, which takes four characters for every three bytes
//! whatever the bytes are. Written as a JSON string of characters, each control byte a terminal's output is full of
//! would take the six characters of its escape, and a byte that is not part of a whole UTF-8 character could not be
//! carried at all.

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};

/// Bytes, as a JSON string of their Base64, with padding, in the standard alphabet.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

/// A terminal, as its daemon names it. A daemon names the terminals it starts by a count that each of its runs begins
/// at a point of its own, chosen at random, so that two terminals of one daemon's state are named alike, whichever run
/// started them, only by a chance too small to matter, and a client that follows one again after the daemon has
/// restarted is not given another in its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalId(pub u64);

/// The columns and rows of a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

/// A change to a thread's terminal, as a connection that follows it is told.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalEvent {
    /// The terminal `terminal` as it stands, `size` columns and rows: written to a fresh terminal of that size,
    /// `screen` draws what it shows, where its cursor is, and the modes its programs set, as the keys they take. It
    /// replaces whatever the connection showed of the terminal, and the output after it goes on from it.
    Screen { terminal: TerminalId, size: TerminalSize, screen: Bytes },
    /// What the terminal's programs wrote, in the order they wrote it.
    Output { bytes: Bytes },
    /// The terminal is now `size` columns and rows, as the connection whose room it takes asked. The output after it
    /// is drawn at that size.
    Resized { size: TerminalSize },
    /// The terminal's shell exited, and what was left running in its session was ended; or, as the answer to a
    /// connection that asked to follow it, it had already. Nothing more comes of it. A connection that followed it as
    /// it ended was sent it as it stood then, just before. `session` says what the daemon knows of what ran in it.
    Ended { session: TerminalSession },
    /// No terminal could be opened for the thread, for `reason`, in words for the user.
    Failed { reason: String },
}

/// What the daemon knows, of a terminal that has ended, of the processes in its shell's session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalSession {
    /// Every one of them has ended.
    Emptied,
    /// The daemon gave up on some of them, as on one that outlived being killed, which may still be running.
    GivenUp,
    /// The daemon no longer knows: the terminal ended long enough before it was asked of that another has been opened
    /// in its place since, or under a run of the daemon before this one, which kept nothing of it.
    Unknown,
}

impl std::fmt::Debug for Bytes {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "b\"{}\"", self.0.escape_ascii())
    }
}

impl From<&[u8]> for Bytes {
    fn from(bytes: &[u8]) -> Self {
        Self(bytes.to_vec())
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `bytes` in Base64, with padding.
fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = chunk.iter().enumerate().fold(0u32, |group, (at, &byte)| group | u32::from(byte) << (16 - 8 * at));
        for at in 0..4 {
            let digit = if at <= chunk.len() { ALPHABET[(group >> (18 - 6 * at) & 0x3f) as usize] } else { b'=' };
            text.push(char::from(digit));
        }
    }
    text
}

/// The bytes `text` holds in Base64, with padding, or `None` if it holds anything else.
fn decode(text: &str) -> Option<Vec<u8>> {
    let text = text.as_bytes();
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let groups = text.len() / 4;
    for (index, quad) in text.chunks(4).enumerate() {
        // Padding ends the last group alone, and takes its last digit, or its last two.
        let padding = quad.iter().rev().take_while(|&&digit| digit == b'=').count();
        if padding > 2 || padding > 0 && index + 1 < groups {
            return None;
        }
        let mut group = 0u32;
        for (at, &digit) in quad[..4 - padding].iter().enumerate() {
            let value = ALPHABET.iter().position(|&letter| letter == digit)? as u32;
            group |= value << (18 - 6 * at);
        }
        bytes.extend_from_slice(&group.to_be_bytes()[1..4 - padding]);
    }
    Some(bytes)
}

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Base64;
        impl Visitor<'_> for Base64 {
            type Value = Bytes;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("bytes in Base64")
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<Bytes, E> {
                // Said without the string, which is a terminal's content.
                decode(text).map(Bytes).ok_or_else(|| E::custom("a string that is not Base64"))
            }
        }
        deserializer.deserialize_str(Base64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The examples RFC 4648 gives, and every byte there is, which go there and back unchanged.
    #[test]
    fn bytes_travel_as_base64_and_come_back_as_they_were() {
        let examples =
            [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE=")];
        for (bytes, written) in examples {
            assert_eq!(encode(bytes.as_bytes()), written);
            assert_eq!(decode(written).as_deref(), Some(bytes.as_bytes()), "{written}");
        }
        let every: Vec<u8> = (0..=255).chain((0..=255).rev()).collect();
        for length in 0..every.len() {
            assert_eq!(decode(&encode(&every[..length])).as_deref(), Some(&every[..length]));
        }
    }

    #[test]
    fn a_string_that_is_not_base64_is_refused() {
        for wrong in ["Zg", "Zg=", "Z===", "Zg==Zg==", "Zm9v!A==", "Zm 9v", "=Zm9"] {
            assert_eq!(decode(wrong), None, "{wrong} was taken");
        }
    }

    /// A terminal's bytes are content, so a line holding bytes that cannot be read is described without them.
    #[test]
    fn bytes_that_cannot_be_read_are_refused_without_saying_what_they_were() {
        let line = r#"{"type":"output","bytes":"MARKER-7Q"}"#;

        let error = crate::decode::<TerminalEvent>(line).unwrap_err();

        assert!(!format!("{error} {error:?}").contains("MARKER"), "{error}");
        assert_eq!(
            crate::decode::<TerminalEvent>(r#"{"type":"output","bytes":"G1sySg=="}"#),
            Ok(TerminalEvent::Output { bytes: Bytes(b"\x1b[2J".to_vec()) })
        );
    }
}
