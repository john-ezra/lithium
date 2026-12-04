//! A terminal's bytes travel as [`Bytes`], in Base64, because a program may write any byte, and part of a character in
//! one write and the rest in the next. A JSON string could not carry a byte that is not part of a whole UTF-8
//! character, and would take six characters for each control byte.

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};

/// Base64 in the standard alphabet, with padding.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

/// Each run of a daemon starts its count at a random point, so that a client that follows a terminal again after a
/// restart is not given another in its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalId(pub u64);

/// Names one of a thread's terminals, as T3 Code numbers them: the client chooses it, from 1, and opening a number that
/// does not run starts a terminal of that number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalNumber(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalEvent {
    /// Written to a fresh terminal of `size`, `screen` puts what the daemon keeps of the terminal's history in its
    /// history, and draws what it shows, where its cursor is, and the modes its programs set. It replaces whatever the
    /// connection showed of the terminal, and the output after it goes on from it.
    Screen {
        terminal: TerminalId,
        size: TerminalSize,
        screen: Bytes,
    },
    Output {
        bytes: Bytes,
    },
    /// The output after it is drawn at that size.
    Resized {
        size: TerminalSize,
    },
    /// Also the answer to a connection that asks to follow a terminal already ended. A connection that followed it as
    /// it ended was sent its screen just before.
    Ended,
    /// `reason` is in words for the user.
    Failed {
        reason: String,
    },
}

impl std::fmt::Debug for Bytes {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "b\"{}\"", self.0.escape_ascii())
    }
}

impl Bytes {
    pub fn base64(&self) -> String {
        encode(&self.0)
    }
}

impl From<&[u8]> for Bytes {
    fn from(bytes: &[u8]) -> Self {
        Self(bytes.to_vec())
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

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
