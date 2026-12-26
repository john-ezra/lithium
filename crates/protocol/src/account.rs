use crate::{Limits, SendId};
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
    /// The id of the proxy connection it runs through, on its machine. Such an entry is the connection's own:
    /// it has no sign-in, folder or launch options of its own, and is named, switched and removed with the connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
    pub limits: Limits,
    /// The account a proxy connection of the machine pools that is the same subscription, by its
    /// [`crate::PooledAccount::id`]. `limits` is then what is known of the subscription by either, as the pooled
    /// account's are, and a view of all limits shows it once, under the connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pooled: Option<SendId>,
}

impl Account {
    /// What a saved agent ID still identifies without the machine's account list. Only separate logins and
    /// proxy connections have permanent IDs. A named launch preset can reuse a former preset's ID.
    pub fn label_from_id(id: &str) -> Option<&'static str> {
        let (provider, rest) = id.split_once('-')?;
        // Connections carried over from the original integration keep their first prefix.
        let connection = rest.strip_prefix("proxy-").or_else(|| rest.strip_prefix("cliproxyapi-"));
        crate::hex::parse::<16>(connection.unwrap_or(rest))?;
        match (provider, connection.is_some()) {
            ("claude", false) => Some("Claude account"),
            ("codex", false) => Some("Codex account"),
            ("claude", true) => Some("Claude proxy connection"),
            ("codex", true) => Some("Codex proxy connection"),
            _ => None,
        }
    }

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
