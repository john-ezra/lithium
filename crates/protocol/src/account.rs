//! The user's accounts with the providers, which threads run on, as T3 Code's provider instances are: several of one
//! provider, each with a name, the environment variables and launch arguments its provider's program is started
//! with, and how that program signs in.

use crate::Limits;
use serde::{Deserialize, Serialize};

/// An account with a provider, as the daemon tells a client of it. A thread runs on one account, which it names as
/// its agent: the account's id is the name the daemon knows its agent by, and the first account of each provider is
/// named as the provider is, `claude`, `codex`, or `antigravity`, so that a thread kept before there were accounts
/// runs on it. The values of its variables, and its API key, are never sent: a client is told only which are set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    /// The provider whose program its threads run, by the name of its first account.
    pub provider: String,
    /// The user's name for it.
    pub name: String,
    /// The names of the environment variables its program is started with, over the daemon's own, in the order set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<String>,
    /// What is added to its program's command line, as the user wrote it, words split as a shell splits them; or
    /// `None` for a provider whose program takes none, as T3 Code offers Antigravity none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    /// How its program signs in; or `None` for a provider whose program signs in only as it is set up to, through its
    /// own login or the variables it reads, as T3 Code offers Claude and Codex no choice of method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<SignIn>,
    /// The user's usage limits on it, as its provider last said during a turn.
    pub limits: Limits,
}

impl Account {
    /// Whether it is the first account of its provider, which cannot be removed.
    pub fn is_first(&self) -> bool {
        self.id == self.provider
    }
}

/// How an account's program signs in, as T3 Code's sign-in method for a provider is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignIn {
    /// With the sign-in the provider's own program keeps, as the user made it with that program.
    Login,
    /// With an API key the user gave, which the daemon keeps and hands only to the program.
    ApiKey,
}

/// A change to the accounts, as [`ClientMessage::ChangeAccount`](crate::ClientMessage::ChangeAccount) asks for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AccountChange {
    /// Adds an account of the provider whose first account is `provider`, named `name`, whose id the daemon makes from
    /// the name, as T3 Code makes an instance's.
    Add {
        provider: String,
        name: String,
    },
    Rename {
        account: String,
        name: String,
    },
    /// Removes an account that is not the first of its provider. Its threads are left on disk, and run again once an
    /// account of the same id is added.
    Remove {
        account: String,
    },
    /// Starts the account's program with the variable `name` set to `value`, in place of any value it had.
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
    /// Has the account's program sign in with its own login.
    SignInWithLogin {
        account: String,
    },
    /// Has the account's program sign in with the API key `key`.
    SignInWithApiKey {
        account: String,
        key: String,
    },
}
