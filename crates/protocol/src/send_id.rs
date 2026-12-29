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
        getrandom::fill(&mut bytes)?;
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

/// Of the digits it is written as.
impl std::str::FromStr for SendId {
    type Err = &'static str;

    fn from_str(digits: &str) -> Result<Self, Self::Err> {
        hex::parse(digits).map(Self).ok_or("not 32 lowercase hexadecimal digits")
    }
}

impl Serialize for SendId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for SendId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?.parse().map_err(serde::de::Error::custom)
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
