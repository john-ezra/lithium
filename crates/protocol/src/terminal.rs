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

/// Names one of a thread's terminals: the client chooses it, from 1, and opening a number that does not run starts a
/// terminal of that number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalNumber(pub u32);

/// Last live reports for one instance of a shell. Program text is for display only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalActivity {
    pub shell: Foreground,
    pub records: Vec<ProgramReport>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Foreground {
    #[default]
    Unknown,
    Prompt,
    Running,
    Exited(Option<i32>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramReport {
    pub id: String,
    pub state: ProgramState,
    pub app: Option<String>,
    pub title: Option<String>,
    pub message: Option<String>,
    pub progress: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgramState {
    Idle,
    Working,
    Blocked(Option<ProgramKind>),
    Done,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgramKind {
    Permission,
    Question,
    Auth,
}

/// A thread list or agent can identify the terminal and the reason without receiving program-supplied text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalHint {
    pub number: TerminalNumber,
    pub shell: Foreground,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<ProgramState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
}

impl ProgramState {
    fn priority(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Done => 1,
            Self::Error => 2,
            Self::Working => 3,
            Self::Blocked(_) => 4,
        }
    }
}

impl TerminalHint {
    fn priority(self) -> u8 {
        self.program
            .or_else(|| (self.shell == Foreground::Running).then_some(ProgramState::Working))
            .map_or(0, ProgramState::priority)
    }

    pub fn unknown(self) -> bool {
        self.program.is_none() && self.shell == Foreground::Unknown
    }

    pub fn blocked(self) -> bool {
        matches!(self.program, Some(ProgramState::Blocked(_)))
    }

    pub fn working(self) -> bool {
        self.program == Some(ProgramState::Working) || (self.program.is_none() && self.shell == Foreground::Running)
    }
}

impl TerminalActivity {
    pub fn primary(&self) -> Option<&ProgramReport> {
        // Prefer the most recent of equally urgent reports, even when its parent is idle.
        self.records.iter().max_by_key(|record| record.state.priority())
    }

    pub fn app<'a>(&'a self, record: &'a ProgramReport) -> Option<&'a str> {
        if record.app.is_some() {
            return record.app.as_deref();
        }
        let mut id = record.id.as_str();
        while !id.is_empty() {
            id = id.rsplit_once('/').map_or("", |(parent, _)| parent);
            if let Some(name) = self.records.iter().find(|r| r.id == id).and_then(|r| r.app.as_deref()) {
                return Some(name);
            }
        }
        None
    }
}

impl crate::Thread {
    pub fn reports(&self, number: TerminalNumber) -> Option<&TerminalActivity> {
        self.terminal_activity.iter().find(|(n, _)| *n == number).map(|(_, activity)| activity)
    }

    pub fn terminal_hint(&self, number: TerminalNumber) -> TerminalHint {
        let activity = self.reports(number);
        let primary = activity.and_then(TerminalActivity::primary);
        TerminalHint {
            number,
            shell: activity.map(|a| a.shell).unwrap_or_default(),
            program: primary.map(|p| p.state),
            progress: primary.and_then(|p| p.progress),
        }
    }

    pub fn terminal_hints(&self) -> impl Iterator<Item = TerminalHint> + '_ {
        let ended = self.terminal_activity.iter().map(|(n, _)| n).filter(|n| self.terminals.binary_search(n).is_err());
        let mut hints: Vec<_> = self.terminals.iter().chain(ended).map(|&n| self.terminal_hint(n)).collect();
        hints.sort_by_key(|hint| (std::cmp::Reverse(hint.priority()), hint.number));
        hints.into_iter()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

/// An item of a terminal's stream, the first of them its screen. The stream completes once the terminal has ended,
/// its last screen sent just before.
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
const INVALID: u8 = 0xFF;

const DECODE: [u8; 256] = {
    let mut table = [INVALID; 256];
    let mut index = 0;
    while index < ALPHABET.len() {
        table[ALPHABET[index] as usize] = index as u8;
        index += 1;
    }
    table
};

fn encode(bytes: &[u8]) -> String {
    let (chunks, remainder) = bytes.as_chunks::<3>();
    let mut out = vec![0u8; bytes.len().div_ceil(3) * 4];
    let (out_chunks, _) = out.as_chunks_mut::<4>();
    let (body_out, tail_out) = out_chunks.split_at_mut(chunks.len());
    for (&[a, b, c], dst) in chunks.iter().zip(body_out) {
        *dst = [
            ALPHABET[(a >> 2) as usize],
            ALPHABET[(((a & 0x03) << 4) | (b >> 4)) as usize],
            ALPHABET[(((b & 0x0F) << 2) | (c >> 6)) as usize],
            ALPHABET[(c & 0x3F) as usize],
        ];
    }
    match *remainder {
        [a] => {
            tail_out[0] = [ALPHABET[(a >> 2) as usize], ALPHABET[((a & 0x03) << 4) as usize], b'=', b'='];
        }
        [a, b] => {
            tail_out[0] = [
                ALPHABET[(a >> 2) as usize],
                ALPHABET[(((a & 0x03) << 4) | (b >> 4)) as usize],
                ALPHABET[((b & 0x0F) << 2) as usize],
                b'=',
            ];
        }
        _ => {}
    }
    String::from_utf8(out).expect("Base64 digits are ASCII")
}

fn decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let (quads, _) = bytes.as_chunks::<4>();
    let Some((last, body)) = quads.split_last() else {
        return Some(Vec::new());
    };
    // Padding ends the last group alone, taking its last digit or its last two; unused low bits are ignored.
    let (tail, tail_len) = match *last {
        [c0, c1, b'=', b'='] => {
            let (a, b) = (DECODE[c0 as usize], DECODE[c1 as usize]);
            if (a | b) & 0x80 != 0 {
                return None;
            }
            ([(a << 2) | (b >> 4), 0, 0], 1)
        }
        [c0, c1, c2, b'='] => {
            let (a, b, c) = (DECODE[c0 as usize], DECODE[c1 as usize], DECODE[c2 as usize]);
            if (a | b | c) & 0x80 != 0 {
                return None;
            }
            ([(a << 2) | (b >> 4), (b << 4) | (c >> 2), 0], 2)
        }
        [c0, c1, c2, c3] => {
            let (a, b, c, d) = (DECODE[c0 as usize], DECODE[c1 as usize], DECODE[c2 as usize], DECODE[c3 as usize]);
            if (a | b | c | d) & 0x80 != 0 {
                return None;
            }
            ([(a << 2) | (b >> 4), (b << 4) | (c >> 2), (c << 6) | d], 3)
        }
    };
    let mut out = vec![0u8; body.len() * 3 + tail_len];
    let (body_out, tail_out) = out.split_at_mut(body.len() * 3);
    let (body_chunks, _) = body_out.as_chunks_mut::<3>();
    let mut bad = 0u8;
    for (&[c0, c1, c2, c3], dst) in body.iter().zip(body_chunks) {
        let (a, b, c, d) = (DECODE[c0 as usize], DECODE[c1 as usize], DECODE[c2 as usize], DECODE[c3 as usize]);
        bad |= a | b | c | d;
        *dst = [(a << 2) | (b >> 4), (b << 4) | (c >> 2), (c << 6) | d];
    }
    if bad & 0x80 != 0 {
        return None;
    }
    tail_out.copy_from_slice(&tail[..tail_len]);
    Some(out)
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
        for wrong in [
            "Zg", "Zg=", "Z===", "====", "Zm9vZ===", "Zm9v====", "Zg==Zg==", "Zm8=Zm9v", "Zm9v!A==", "Zm 9v", "Zm\n9",
            "=Zm9", "Z=m9", "Zm=9", "=m==", "-_==", "éé", "Zm9véé",
        ] {
            assert_eq!(decode(wrong), None, "{wrong} was taken");
        }
        // Unused low bits in a padded final quad are ignored, preserving wire compatibility.
        assert_eq!(decode("Zh==").as_deref(), Some(b"f".as_slice()));
        assert_eq!(decode("Zm9=").as_deref(), Some(b"fo".as_slice()));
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
