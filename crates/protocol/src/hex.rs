//! Bytes written as lowercase hexadecimal digits, two to a byte, the one form the protocol writes them in.

/// Writes `bytes` as lowercase hexadecimal digits.
pub(crate) fn write(bytes: &[u8], formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    bytes.iter().try_for_each(|byte| write!(formatter, "{byte:02x}"))
}

/// The `N` bytes `text` writes in lowercase hexadecimal digits, if it is exactly that.
pub(crate) fn parse<const N: usize>(text: &str) -> Option<[u8; N]> {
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
