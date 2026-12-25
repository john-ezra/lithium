//! What an interface says of a CLIProxyAPI connection: what the machine found at its proxy, what its pooled accounts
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
            return Found { said: "Not connected".to_owned(), failed: vec![proxy_failure(*why)] };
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
    let failed = accounts
        .iter()
        .filter_map(|account| Some(format!("{}: {}", pooled_name(accounts, account), pooled_failure(account.failed?))));
    Found { said: counted.collect::<Vec<_>>().join(", "), failed: failed.collect() }
}

pub const NONE_POOLED: &str = "No accounts of a provider that is on here";

/// What an account a proxy pools is called: its provider, and its number where the proxy pools several of that
/// provider's. `among` are the proxy's accounts.
pub fn pooled_name(among: &[PooledAccount], account: &PooledAccount) -> String {
    let name = provider_name(&account.provider);
    match among.iter().filter(|other| other.provider == account.provider).count() {
        0 | 1 => name.to_owned(),
        _ => format!("{name} {}", account.number),
    }
}

/// Why nothing could be read from a proxy, in a sentence.
pub fn proxy_failure(why: ProxyFailure) -> String {
    match why {
        ProxyFailure::KeyLost => {
            "The saved management key cannot be read. Enter it again in Settings > Providers > CLIProxyAPI.".to_owned()
        }
        ProxyFailure::TimedOut => "The proxy did not answer within 15 seconds.".to_owned(),
        ProxyFailure::Unreachable => "The proxy could not be reached at its address.".to_owned(),
        ProxyFailure::Status { status: 401 } => "The proxy refused the management key (HTTP 401).".to_owned(),
        ProxyFailure::Status { status: 404 } => {
            "Nothing at that address answers as CLIProxyAPI's management API (HTTP 404).".to_owned()
        }
        ProxyFailure::Status { status: status @ 300..=399 } => {
            format!("The proxy answered with a redirect (HTTP {status}), which Lithium does not follow.")
        }
        ProxyFailure::Status { status } => format!("The proxy answered with HTTP {status}."),
        ProxyFailure::Unreadable => "The proxy's answer could not be read as CLIProxyAPI's.".to_owned(),
    }
}

/// Why one pooled account's limits could not be read, in a sentence.
pub fn pooled_failure(why: PooledFailure) -> String {
    match why {
        PooledFailure::Proxy { why } => proxy_failure(why),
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
