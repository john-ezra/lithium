use crate::{Limits, SecretValue};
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
    /// The machine's choice for the whole provider. A missing program never changes that choice. An entry that runs
    /// [`through`](Self::through) a connection is on only while its connection takes work too.
    pub enabled: bool,
    /// Uses its own local CLI folder. The path stays on the machine that runs it.
    #[serde(default)]
    pub isolated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preferences: Vec<AccountPreference>,
    /// Names only, from the daemon's PATH. No sign-in is checked.
    pub missing_programs: Vec<String>,
    pub name: String,
    /// Words split as a shell splits them; `None` for a provider whose program takes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    /// Told only on a workspace stream opened with [`crate::request::Workspace::variables`], which an interface that
    /// shows the machine's launch options does; every other reader is told none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<AccountVariable>,
    /// The id of the CLIProxyAPI connection it runs through, on its machine. Such an entry is the connection's own:
    /// it has no sign-in, folder or launch options of its own, and is named, switched and removed with the connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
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

/// An environment variable of every program Lithium starts for the account's provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountVariable {
    pub name: String,
    pub sensitive: bool,
    /// `None` for a sensitive one, whose value stays on the machine that runs the account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

impl AccountVariable {
    pub const LONGEST_NAME: usize = 128;

    pub const NAMED: &str = "A variable's name starts with a letter or an underscore and holds only letters, digits \
                             and underscores, 128 at most.";

    /// A name every shell and program takes: a letter or an underscore, then letters, digits and underscores.
    pub fn named(name: &str) -> bool {
        let mut bytes = name.bytes();
        name.len() <= Self::LONGEST_NAME
            && bytes.next().is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
            && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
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
    /// Edit shared defaults on the first account, or the named account's own override.
    /// Clearing an override returns that key to inheritance.
    SetPreference {
        account: String,
        before: AccountPreference,
        edit: PreferenceEdit,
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
    /// Adds the variable, or replaces the one of that name. Only of a daemon that offers
    /// [`crate::ACCOUNT_VARIABLES`]. A sensitive value is kept apart from the accounts and never told again.
    SetVariable {
        account: String,
        name: String,
        sensitive: bool,
        value: SecretValue,
    },
    /// Deletes the variable with its value. Only of a daemon that offers [`crate::ACCOUNT_VARIABLES`].
    RemoveVariable {
        account: String,
        name: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderSetting {
    Model,
    Effort,
    Theme,
    Attribution,
}

impl ProviderSetting {
    pub const ALL: [Self; 4] = [Self::Model, Self::Effort, Self::Theme, Self::Attribution];

    pub fn label(self) -> &'static str {
        match self {
            Self::Model => "Model",
            Self::Effort => "Effort",
            Self::Theme => "Theme",
            Self::Attribution => "Attribution",
        }
    }

    pub fn efforts(provider: &str) -> &'static [&'static str] {
        if provider == "claude" {
            &["low", "medium", "high", "xhigh", "max"]
        } else {
            &["none", "minimal", "low", "medium", "high", "xhigh"]
        }
    }

    /// Only portable identifiers, never arbitrary attribution text, paths or environment substitutions.
    pub fn accepts(self, provider: &str, value: &str) -> bool {
        if value.is_empty() || value.len() > 100 {
            return false;
        }
        match self {
            Self::Model | Self::Theme => {
                value.starts_with(|c: char| c.is_ascii_alphanumeric())
                    && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-[]".contains(&b))
            }
            Self::Effort => Self::efforts(provider).contains(&value),
            Self::Attribution => value == "off",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreferenceSource {
    /// The default shared by accounts of this provider on this machine.
    Shared,
    /// Still using this machine's value. Editing publishes the first group default.
    Unpublished,
    /// The default published by the group's hub.
    Group,
    Inherited,
    Override,
    /// An unsupported or private value, which stays out of the listing.
    LocalOnly,
    Unavailable,
}

impl PreferenceSource {
    pub fn shared(self) -> bool {
        matches!(self, Self::Shared | Self::Group | Self::Unpublished)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreferenceEdit {
    Inherit,
    /// None selects the CLI's built-in behavior, even if a different default was shared.
    Set(Option<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountPreference {
    pub key: ProviderSetting,
    pub value: Option<String>,
    pub source: PreferenceSource,
    pub default: Option<String>,
}
