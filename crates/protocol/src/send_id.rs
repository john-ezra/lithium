use crate::hex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::io;

/// Lets the daemon take a message or a start once however often it comes. Its 128 random bits say nothing of the
/// machine, the user, the time, the text, or how many came before. Written as 32 lowercase hexadecimal digits, on the
/// wire and in a thread's file alike, and read only in that form.
///
/// Made only by [`SendId::new`] or read back from a line, so that a client cannot name two messages alike by mistake.
/// Kept out of logs, which hold fixed phrases only.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SendId([u8; 16]);

impl SendId {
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

/// What it is debugged into may reach a log.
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

    #[test]
    fn an_identifier_debugged_says_it_is_one_and_nothing_of_its_value() {
        let (one, other) = (SendId::new().unwrap(), SendId::new().unwrap());
        let debugged = format!("{one:?}");

        assert!(debugged.starts_with("SendId"), "{debugged}");
        assert_eq!(debugged, format!("{other:?}"), "two identifiers are debugged unalike");
    }
}
