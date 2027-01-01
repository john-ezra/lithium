//! Lowercase only, the one form the protocol writes bytes in.

use std::fmt::Write;

pub fn write(bytes: &[u8], formatter: &mut impl Write) -> std::fmt::Result {
    bytes.iter().try_for_each(|byte| write!(formatter, "{byte:02x}"))
}

pub fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    let _ = write(bytes, &mut text);
    text
}

pub fn parse<const N: usize>(text: &str) -> Option<[u8; N]> {
    let nibble = |digit: u8| match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    };
    if text.len() != N * 2 {
        return None;
    }
    let mut bytes = [0; N];
    for (byte, &[high, low]) in bytes.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
        *byte = nibble(high).zip(nibble(low)).map(|(high, low)| high << 4 | low)?;
    }
    Some(bytes)
}
