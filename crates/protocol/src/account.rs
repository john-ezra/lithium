use crate::Limits;
use serde::{Deserialize, Serialize};

/// A thread names its account by `id` as its agent; a provider's first account has the provider's name, `claude`,
/// `codex`, or `antigravity`. Variable values and the API key are never sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    /// The provider, by the name of its first account.
    pub provider: String,
    pub name: String,
    /// Names only, over the daemon's own environment, in the order set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<String>,
    /// Words split as a shell splits them; `None` for a provider whose program takes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    /// `None` for a provider whose program signs in only through its own login or the variables it reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<SignIn>,
    pub limits: Limits,
}

impl Account {
    /// The first account cannot be removed.
    pub fn is_first(&self) -> bool {
        self.id == self.provider
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignIn {
    Login,
    /// The daemon keeps the key and hands it only to the program.
    ApiKey,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AccountChange {
    /// The daemon makes the id from `name`.
    Add {
        provider: String,
        name: String,
    },
    Rename {
        account: String,
        name: String,
    },
    /// Only for an account that is not its provider's first. Its threads stay on disk, and run again once an account of
    /// the same id is added.
    Remove {
        account: String,
    },
    SetVariable {
        account: String,
        name: String,
        value: String,
    },
    UnsetVariable {
        account: String,
        name: String,
    },
    SetArguments {
        account: String,
        arguments: String,
    },
    SignInWithLogin {
        account: String,
    },
    SignInWithApiKey {
        account: String,
        key: String,
    },
}
