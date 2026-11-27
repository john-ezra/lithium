use crate::hex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::io;

/// What a client names a message or a start it sends by, so that the daemon takes it once however often it comes:
/// 128 bits from the system's source of randomness, made new for each, which mean nothing and say nothing of the
/// machine, the user, the time, the text, or how many came before. It is written as 32 lowercase hexadecimal digits,
/// on the wire and in a thread's file alike, and read only in that form.
///
/// One can be had only from [`SendId::new`] or read back from a line, never made from a value a caller chose, so a
/// client cannot name two messages alike by mistake. It is no secret and no conversation content, and still stays
/// out of logs, which hold fixed phrases only.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SendId([u8; 16]);

impl SendId {
    /// A new identifier, from the system's source of randomness, or why the system gave none.
    pub fn new() -> io::Result<Self> {
        let mut bytes = [0; 16];
        // SAFETY: getentropy writes at most the length it is given, here the buffer's, which it fills whole or not at
        // all, and asks for no more than the 256 bytes it allows.
        if unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(bytes))
    }
}

impl std::fmt::Display for SendId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        hex::write(&self.0, formatter)
    }
}

/// Says only that it is an identifier, as what it is debugged into may reach a log.
impl std::fmt::Debug for SendId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SendId").finish_non_exhaustive()
    }
}

impl Serialize for SendId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for SendId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        hex::parse(&text).map(Self).ok_or_else(|| serde::de::Error::custom("not 32 lowercase hexadecimal digits"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An identifier written for a developer says that it is one and nothing of its value, so that one is never a
    /// `{:?}` away from a log.
    #[test]
    fn an_identifier_debugged_says_it_is_one_and_nothing_of_its_value() {
        let (one, other) = (SendId::new().unwrap(), SendId::new().unwrap());
        let debugged = format!("{one:?}");

        assert!(debugged.starts_with("SendId"), "{debugged}");
        assert_eq!(debugged, format!("{other:?}"), "two identifiers are debugged unalike");
    }
}
