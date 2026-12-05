//! The bridge, `lithiumd tools`, which a provider's program starts as one of its tool servers, reads past the daemon's
//! `Hello`, sends a [`ToolsHello`], and is answered with a [`ToolsAnswer`]. The daemon accepts only a hello of its own
//! version whose token it issued to a program that still runs. It refuses every other alike, saying no more than that,
//! and closes the connection having read nothing after the hello. Once accepted, each line either way is one Model
//! Context Protocol message over JSON-RPC 2.0, which the bridge passes on unchanged. A first line that is no kind of
//! [`crate::machines::ConnectionHello`] is not answered: the daemon closes the connection.

use crate::hex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::io;

/// Raised by any change a bridge of the previous version would misread.
pub const TOOLS_VERSION: u32 = 1;

/// `token` is none where the program was given none, which the daemon refuses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsHello {
    pub tools: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<ToolsToken>,
}

impl ToolsHello {
    pub fn current(token: Option<ToolsToken>) -> Self {
        Self { tools: TOOLS_VERSION, token }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsAnswer {
    pub tools: u32,
    pub accepted: bool,
}

impl ToolsAnswer {
    pub fn current(accepted: bool) -> Self {
        Self { tools: TOOLS_VERSION, accepted }
    }

    pub fn accepts(&self) -> bool {
        self.accepted && self.tools == TOOLS_VERSION
    }
}

/// Made new for each provider's program the daemon starts, tying a connection to the program and its thread. Written as
/// 64 lowercase hexadecimal digits, and read only in that form. A secret: it stays out of logs, files, and errors.
#[derive(Clone, PartialEq, Eq)]
pub struct ToolsToken([u8; 32]);

impl ToolsToken {
    pub fn new() -> io::Result<Self> {
        let mut bytes = [0; 32];
        // SAFETY: getentropy writes at most the length it is given, here the buffer's, which it fills whole or not at
        // all, and asks for no more than the 256 bytes it allows.
        if unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(bytes))
    }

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

#[derive(Debug, PartialEq, Eq)]
pub struct NotAToken;

/// What it is debugged into may reach a log.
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
