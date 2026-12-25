use crate::Limits;
use serde::{Deserialize, Serialize};

/// Returned only to the interface that asked. A launch preset and the workspace listing never hold a login.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignIn {
    Email(String),
    SignedIn,
    SignedOut,
    ApiKey,
    AmazonBedrock,
    GoogleCloud,
    CloudProvider,
    NotRequired,
    Unavailable,
}

/// A thread names its account by `id` as its agent; a provider's first account has the provider's name, `claude`,
/// `codex`, or `antigravity`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    /// The provider, by the name of its first account.
    pub provider: String,
    /// The machine's choice for the whole provider. A missing program never changes that choice.
    pub enabled: bool,
    /// Uses its own local CLI folder. The path stays on the machine that runs it.
    #[serde(default)]
    pub isolated: bool,
    /// Names only, from the daemon's PATH. No sign-in is checked.
    pub missing_programs: Vec<String>,
    pub name: String,
    /// Words split as a shell splits them; `None` for a provider whose program takes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    pub limits: Limits,
}

impl Account {
    pub fn active(&self) -> bool {
        self.enabled && self.missing_programs.is_empty()
    }

    /// The first account cannot be removed.
    pub fn is_first(&self) -> bool {
        self.id == self.provider
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AccountChange {
    SetProviderEnabled {
        provider: String,
        enabled: bool,
    },
    /// The daemon makes the id from `name`.
    Add {
        provider: String,
        name: String,
    },
    /// Create an account with a fresh CLI folder and a permanent id.
    AddProfile {
        provider: String,
        name: String,
    },
    Rename {
        account: String,
        name: String,
    },
    /// Only for an account that is not its provider's first. Its threads and CLI folder stay on disk.
    Remove {
        account: String,
    },
    SetArguments {
        account: String,
        arguments: String,
    },
}
