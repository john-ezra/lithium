//! The bridge, `lithiumd tools`, which a provider's program starts as one of its tool servers, reads past the daemon's
//! `Hello`, sends a [`ToolsHello`], and is answered with a [`ToolsAnswer`]. The daemon accepts only a hello of its own
//! version whose token it issued to a program that still runs. It refuses every other alike, saying no more than that,
//! and closes the connection having read nothing after the hello. Once accepted, each line either way is one Model
//! Context Protocol message over JSON-RPC 2.0, which the bridge passes on unchanged. A first line that is no kind of
//! [`crate::machines::ConnectionHello`] is not answered: the daemon closes the connection.

use crate::hex;
use serde::{Deserialize, Serialize};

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
    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

hex::hex_bytes!(ToolsToken, secret 32, "not 64 lowercase hexadecimal digits");

impl std::str::FromStr for ToolsToken {
    type Err = NotAToken;

    fn from_str(text: &str) -> Result<Self, NotAToken> {
        hex::parse(text).map(Self).ok_or(NotAToken)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct NotAToken;
