//! What an interface says of a proxy connection: what the machine found at its proxy, what its pooled accounts
//! are called, and why a reading failed. The machine tells a failure as what failed, never as what the proxy or a
//! provider answered, and these are the words for each.

use crate::data::{PooledAccount, PooledFailure, ProxyConnection, ProxyFailure, ProxyReading};
use crate::models::provider_name;

/// What the machine last found at a connection's proxy, as Settings says beside the connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// In a few words: the accounts it pools by provider, that it is being checked, or that it failed.
    pub said: String,
    /// Each thing that failed, in a sentence: the proxy, or an account by its name.
    pub failed: Vec<String>,
}

pub fn found(connection: &ProxyConnection) -> Found {
    let said = |said: &str| Found { said: said.to_owned(), failed: Vec::new() };
    if !connection.enabled {
        return said("Off");
    }
    let accounts = match &connection.reading {
        ProxyReading::NotYetRead => return said("Checking…"),
        ProxyReading::Failed { why } => {
            return Found { said: "Not connected".to_owned(), failed: vec![why.said()] };
        }
        ProxyReading::Read { accounts } if accounts.is_empty() => return said(NONE_POOLED),
        ProxyReading::Read { accounts } => accounts,
    };
    let mut providers: Vec<(&str, usize)> = Vec::new();
    for account in accounts {
        match providers.iter_mut().find(|(provider, _)| *provider == account.provider) {
            Some((_, count)) => *count += 1,
            None => providers.push((&account.provider, 1)),
        }
    }
    let counted = providers.iter().map(|(provider, count)| {
        format!("{count} {} account{}", provider_name(provider), if *count == 1 { "" } else { "s" })
    });
    let failed = accounts.iter().filter_map(|account| {
        Some(format!("{}: {}", pooled_title(accounts, account), pooled_failure(account.failed?)))
    });
    Found { said: counted.collect::<Vec<_>>().join(", "), failed: failed.collect() }
}

pub const NONE_POOLED: &str = "No accounts of a provider that is on here";

/// Why a connection shows no account its proxy pools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoAccounts {
    Off,
    NotYetRead,
    Failed(ProxyFailure),
    NonePooled,
    /// None of this provider, as it is named, though it pools another's.
    NoneOf(String),
}

impl NoAccounts {
    /// In a sentence, under the connection's name.
    pub fn said(&self) -> String {
        match self {
            Self::Off => "Switched off. Open Proxies in the machine’s settings.".to_owned(),
            Self::NotYetRead => "Not yet read. Its accounts show once the proxy has answered.".to_owned(),
            Self::Failed(why) => why.said(),
            Self::NonePooled => format!("{NONE_POOLED}."),
            Self::NoneOf(provider) => format!("No {provider} accounts."),
        }
    }

    /// In a few words, where a sentence has no room.
    pub fn brief(&self) -> String {
        match self {
            Self::Off => "proxy switched off".to_owned(),
            Self::NotYetRead => "proxy not yet read".to_owned(),
            Self::Failed(_) => "proxy not connected".to_owned(),
            Self::NonePooled => "no accounts in the proxy".to_owned(),
            Self::NoneOf(provider) => format!("no {provider} accounts in the proxy"),
        }
    }
}

/// The accounts the connection's proxy pools, as it was last read, of which there is at least one.
pub fn accounts(connection: &ProxyConnection) -> Result<&[PooledAccount], NoAccounts> {
    if !connection.enabled {
        return Err(NoAccounts::Off);
    }
    match &connection.reading {
        ProxyReading::NotYetRead => Err(NoAccounts::NotYetRead),
        ProxyReading::Failed { why } => Err(NoAccounts::Failed(*why)),
        ProxyReading::Read { accounts } if accounts.is_empty() => Err(NoAccounts::NonePooled),
        ProxyReading::Read { accounts } => Ok(accounts),
    }
}

/// What an account a proxy pools is called among others of its provider: the user's own name for it, or else its
/// provider, and its number where the proxy pools several of that provider's. `among` are the proxy's accounts.
pub fn pooled_name(among: &[PooledAccount], account: &PooledAccount) -> String {
    if let Some(name) = &account.name {
        return name.clone();
    }
    let name = provider_name(&account.provider);
    match among.iter().filter(|other| other.provider == account.provider).count() {
        0 | 1 => name.to_owned(),
        _ => format!("{name} {}", account.number),
    }
}

/// The same where accounts of every provider stand together, since the user can name one of each alike.
pub fn pooled_title(among: &[PooledAccount], account: &PooledAccount) -> String {
    match &account.name {
        Some(name) => format!("{} · {name}", provider_name(&account.provider)),
        None => pooled_name(among, account),
    }
}

/// Why one pooled account's limits could not be read, in a sentence.
pub fn pooled_failure(why: PooledFailure) -> String {
    match why {
        PooledFailure::Proxy { why } => why.said(),
        PooledFailure::Refused { status } => {
            format!("The provider refused this account's usage check (HTTP {status}).")
        }
        PooledFailure::RateLimited => {
            "The provider is rate limiting this account's usage check. Lithium asks again on the next refresh."
                .to_owned()
        }
        PooledFailure::Unreadable => "This account's usage could not be read.".to_owned(),
    }
}
