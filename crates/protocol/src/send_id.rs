use crate::hex;

/// Lets the daemon take a message or a start once however often it comes. Its 128 random bits say nothing of the
/// machine, the user, the time, the text, or how many came before. Written as 32 lowercase hexadecimal digits, on the
/// wire and in a thread's file alike, and read only in that form.
///
/// Made only by [`SendId::new`] or read back from a line, so that a client cannot name two messages alike by mistake.
/// Kept out of logs, which hold fixed phrases only.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SendId([u8; 16]);

hex::hex_bytes!(SendId, secret 16, "not 32 lowercase hexadecimal digits");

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
