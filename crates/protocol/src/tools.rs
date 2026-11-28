//! The tools protocol: how the daemon's bridge, `nullcoded tools`, which a provider's program starts as one of its
//! tool servers, opens a connection to the daemon's socket for that program, so that the daemon serves the program
//! its tools there, by the Model Context Protocol.
//!
//! The daemon writes its own `Hello` first, as on every connection, which the bridge reads past. The bridge then sends
//! a [`ToolsHello`], with the [`ToolsToken`] the daemon gave the program, and the daemon answers with a
//! [`ToolsAnswer`]. The daemon accepts a hello of its own version whose token it issued to a program that still runs;
//! it refuses every other, a wrong, dead, or missing token alike, saying no more than that, and closes the connection
//! there, having read nothing after the hello. Once accepted, each line either way is one message of the Model
//! Context Protocol over JSON-RPC 2.0, which the bridge passes on unchanged between the connection and the program,
//! until either side closes.
//!
//! A first line that is neither a `Hello` nor a `ToolsHello` is not answered: the daemon closes the connection.

use crate::frame::DecodeError;
use crate::hex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::io;

/// The version of the tools protocol's opening. Any change a bridge of the previous version would misread raises it.
pub const TOOLS_VERSION: u32 = 1;

/// The line a bridge sends first to open a tools connection, with the token the program it serves was given, or none
/// if it was given none, which the daemon refuses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsHello {
    pub tools: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<ToolsToken>,
}

impl ToolsHello {
    /// The hello this build's bridge sends with `token`.
    pub fn current(token: Option<ToolsToken>) -> Self {
        Self { tools: TOOLS_VERSION, token }
    }
}

/// The daemon's answer to a [`ToolsHello`]: its own version, and whether it accepted the connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsAnswer {
    pub tools: u32,
    pub accepted: bool,
}

impl ToolsAnswer {
    /// This build's answer, accepting or refusing.
    pub fn current(accepted: bool) -> Self {
        Self { tools: TOOLS_VERSION, accepted }
    }

    /// Whether the daemon accepted the connection, speaking this build's tools protocol.
    pub fn accepts(&self) -> bool {
        self.accepted && self.tools == TOOLS_VERSION
    }
}

/// A client's first line, which says which protocol its connection speaks for good.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Opening {
    Threads(crate::Hello),
    Tools(ToolsHello),
}

impl Opening {
    /// The opening `line` holds, described if it holds none by how and where it fails, never by what it holds.
    pub fn read(line: &str) -> Result<Self, DecodeError> {
        crate::decode(line)
    }
}

/// What the daemon gives a provider's program each time it starts one, for the program's tool servers to open tools
/// connections with: 256 bits from the system's source of randomness, which tie a connection to the program and its
/// thread, and are made new for each program. It is written as 64 lowercase hexadecimal digits, and read only in that
/// form.
///
/// It is a secret: it stays out of logs, files, and errors, and its `Debug` says only that it is a token.
#[derive(Clone, PartialEq, Eq)]
pub struct ToolsToken([u8; 32]);

impl ToolsToken {
    /// A new token, from the system's source of randomness, or why the system gave none.
    pub fn new() -> io::Result<Self> {
        let mut bytes = [0; 32];
        // SAFETY: getentropy writes at most the length it is given, here the buffer's, which it fills whole or not at
        // all, and asks for no more than the 256 bytes it allows.
        if unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(bytes))
    }

    /// Its bytes.
    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl std::fmt::Display for ToolsToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        hex::write(&self.0, formatter)
    }
}

impl std::str::FromStr for ToolsToken {
    type Err = NotAToken;

    fn from_str(text: &str) -> Result<Self, NotAToken> {
        hex::parse(text).map(Self).ok_or(NotAToken)
    }
}

/// Text that is not a token's 64 lowercase hexadecimal digits.
#[derive(Debug, PartialEq, Eq)]
pub struct NotAToken;

/// Says only that it is a token, as what it is debugged into may reach a log.
impl std::fmt::Debug for ToolsToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ToolsToken").finish_non_exhaustive()
    }
}

impl Serialize for ToolsToken {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ToolsToken {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(|NotAToken| serde::de::Error::custom("not 64 lowercase hexadecimal digits"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode, encode};

    /// A token is written as 64 lowercase hexadecimal digits and read back only in that form, and two are never alike.
    #[test]
    fn a_token_is_written_and_read_as_64_lowercase_hexadecimal_digits() {
        let (one, other) = (ToolsToken::new().unwrap(), ToolsToken::new().unwrap());
        let written = one.to_string();

        assert_eq!(written.len(), 64);
        assert!(written.bytes().all(|digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f')), "{written}");
        assert_eq!(written.parse(), Ok(one.clone()));
        assert_ne!(one, other);
        for unread in [written.to_uppercase(), written[1..].to_owned(), format!("{written}0"), String::new()] {
            assert_eq!(unread.parse::<ToolsToken>(), Err(NotAToken), "{unread}");
        }
    }

    /// A token debugged, alone or in a hello, says that it is one and nothing of its value.
    #[test]
    fn a_token_debugged_says_it_is_one_and_nothing_of_its_value() {
        let token = ToolsToken::new().unwrap();
        let debugged = format!("{:?}", ToolsHello::current(Some(token.clone())));

        assert!(debugged.contains("ToolsToken"), "{debugged}");
        assert!(!debugged.contains(&token.to_string()), "{debugged}");
        assert_eq!(format!("{token:?}"), format!("{:?}", ToolsToken::new().unwrap()));
    }

    /// The opening and the answer have the shapes the module's documentation gives, a hello without a token among
    /// them.
    #[test]
    fn the_opening_and_its_answer_are_lines_of_the_documented_shape() {
        let token = ToolsToken::new().unwrap();
        let line = String::from_utf8(encode(&ToolsHello::current(Some(token.clone())))).unwrap();

        assert_eq!(line, format!("{{\"tools\":1,\"token\":\"{token}\"}}\n"));
        assert_eq!(decode::<ToolsHello>(r#"{"tools":1}"#), Ok(ToolsHello { tools: 1, token: None }));
        assert!(decode::<ToolsHello>(r#"{"tools":1,"token":"not a token"}"#).is_err());
        assert_eq!(encode(&ToolsAnswer::current(false)), b"{\"tools\":1,\"accepted\":false}\n");
        assert!(ToolsAnswer::current(true).accepts());
        assert!(!ToolsAnswer::current(false).accepts());
        assert!(!ToolsAnswer { tools: 2, accepted: true }.accepts());
    }

    /// A first line opens the thread protocol with a `Hello`, or the tools protocol with a `ToolsHello`, and
    /// nothing else.
    #[test]
    fn a_first_line_opens_one_protocol_or_none() {
        assert_eq!(Opening::read(r#"{"protocol":11}"#), Ok(Opening::Threads(crate::Hello { protocol: 11 })));
        assert_eq!(Opening::read(r#"{"tools":1}"#), Ok(Opening::Tools(ToolsHello { tools: 1, token: None })));
        for none in [r#"{"type":"list"}"#, r#"{"tools":"one"}"#, r#"{"tools":1,"token":7}"#, "tools"] {
            assert!(Opening::read(none).is_err(), "{none}");
        }
    }
}
