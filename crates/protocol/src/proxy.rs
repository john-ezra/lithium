//! A proxy connection: a proxy the user runs, which pools several of their subscriptions behind one address.
//! The machine that reaches the proxy keeps the connection, and everything Lithium does with that proxy hangs off it.
//! A machine can prefer a connection for new threads or require it for every supported model request.

use crate::{Account, Limits, SecretValue, SendId};
use serde::{Deserialize, Serialize};
use std::net::Ipv6Addr;

/// The one connection a machine prefers or requires must be enabled. All others are optional.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyRouting {
    #[default]
    Optional,
    Preferred,
    Required,
}

/// As a machine lists it. Its management key is told to nobody.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyConnection {
    /// Made by the machine that keeps it, and never another connection's, so that what names it keeps naming it.
    pub id: String,
    /// The user's name for it, or the one it was given as it was added. No other connection of the machine has it.
    pub name: String,
    /// Whether the machine contacts the proxy at all.
    pub enabled: bool,
    #[serde(default)]
    pub routing: ProxyRouting,
    /// Told only on a workspace stream opened with [`crate::request::Workspace::proxy_addresses`], which an interface
    /// that manages the machine does; every other reader is told none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub reading: ProxyReading,
}

impl ProxyConnection {
    /// For an implicit new conversation only. Keep its provider and model, and switch to the preferred
    /// connection's account if the machine offers one. Once started, a thread never repeats this choice.
    pub fn preferred_agent(connections: &[Self], accounts: &[Account], agent: String) -> String {
        let Some(proxy) = connections.iter().find(|c| c.routing == ProxyRouting::Preferred) else {
            return agent;
        };
        let Some(source) = accounts.iter().find(|account| account.id == agent) else {
            return agent;
        };
        let matching = accounts.iter().find(|account| {
            account.provider == source.provider && account.through.as_ref() == Some(&proxy.id) && account.active()
        });
        matching.map_or(agent, |account| account.id.clone())
    }
}

/// What the machine last read of the accounts a proxy pools. Held in memory alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProxyReading {
    /// Not since the daemon started, or since the connection last changed.
    NotYetRead,
    /// The proxy itself failed, which leaves nothing of its accounts to show.
    Failed { why: ProxyFailure },
    /// In the order the accounts are numbered.
    Read { accounts: Vec<PooledAccount> },
}

/// One account a proxy pools. It is told by the name the user gave it at the proxy, and by its provider and a number of
/// Lithium's own, which stand in for a name it lacks. The address it is signed in with names its owner, so that is told
/// only to [`crate::request::PooledAccounts`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PooledAccount {
    /// Made by the machine as it first lists the account, and never another account's: not one of another proxy the
    /// connection comes to point at, and not one listed after the daemon starts again. So what is known of an account
    /// by its id is never shown of another, as its number could be.
    pub id: SendId,
    /// By the name of the provider's first account, as [`crate::Account::provider`].
    pub provider: String,
    /// Among the proxy's accounts of the provider, from 1.
    pub number: u32,
    /// The user's own name for it, which is a label and never tells two accounts apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The latest heard of each window, from the proxy or from an account of the machine's that is the same
    /// subscription, as [`Account::pooled`] says. [`Limits::Unavailable`] where nothing has been.
    pub limits: Limits,
    /// Why the proxy's latest reading failed, where it did. What `limits` holds is then not from that one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<PooledFailure>,
}

/// Why nothing could be read from a proxy. It names what failed and holds nothing the proxy sent, since a reply's body
/// or headers can hold credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProxyFailure {
    /// The machine cannot read the management key it saved, so nothing was asked.
    KeyLost,
    /// It did not answer within the time allowed.
    TimedOut,
    /// No request reached it.
    Unreachable,
    /// It answered with this HTTP status, which for a refused key is 401. A redirect is one of these, never followed.
    Status { status: u16 },
    /// It answered with something other than what was asked for.
    Unreadable,
}

impl ProxyFailure {
    /// In a sentence for the user, the same wherever it is said: beside the connection, and of a thread that could
    /// not start through it.
    pub fn said(self) -> String {
        match self {
            Self::KeyLost => {
                "The saved management key cannot be read. Choose the machine in Settings and reenter the key under Proxies."
                    .to_owned()
            }
            Self::TimedOut => "The proxy did not answer within 15 seconds.".to_owned(),
            Self::Unreachable => "The proxy could not be reached at its address.".to_owned(),
            Self::Status { status: 401 } => "The proxy refused the management key (HTTP 401).".to_owned(),
            Self::Status { status: 404 } => {
                "Nothing at that address answers as CLIProxyAPI's management API (HTTP 404).".to_owned()
            }
            Self::Status { status: status @ 300..=399 } => {
                format!("The proxy answered with a redirect (HTTP {status}), which Lithium does not follow.")
            }
            Self::Status { status } => format!("The proxy answered with HTTP {status}."),
            Self::Unreadable => "The proxy's answer could not be read as CLIProxyAPI's.".to_owned(),
        }
    }
}

/// Why one pooled account's limits could not be read, while the proxy answered for others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PooledFailure {
    /// The proxy failed to relay the request.
    Proxy { why: ProxyFailure },
    /// The provider answered the relayed request with this HTTP status.
    Refused { status: u16 },
    /// The provider is limiting how often the account's usage may be asked.
    RateLimited,
    /// The provider's answer says nothing of the account's limits that could be read.
    Unreadable,
}

/// The address a proxy has for an account it pools, as [`crate::request::PooledAccounts`] is answered.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PooledName {
    /// The account's [`PooledAccount::id`].
    pub id: SendId,
    /// `None` where the proxy gave no address for it.
    pub email: Option<String>,
}

impl std::fmt::Debug for PooledName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PooledName").finish_non_exhaustive()
    }
}

/// A change to the proxy connections a machine keeps. Only of a daemon that offers [`crate::PROXIES`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProxyChange {
    /// The machine names it for the proxy until the user renames it.
    Add {
        address: String,
        management_key: SecretValue,
    },
    /// The key saved for the address before is deleted with it, so that it is never sent to an address it was not
    /// typed for. `management_key` is the one typed for the new address.
    SetAddress {
        connection: String,
        address: String,
        management_key: SecretValue,
    },
    SetManagementKey {
        connection: String,
        management_key: SecretValue,
    },
    Rename {
        connection: String,
        name: String,
    },
    SetEnabled {
        connection: String,
        enabled: bool,
    },
    /// Only of a daemon that offers [`crate::PROXY_ROUTING`].
    SetRouting {
        connection: String,
        routing: ProxyRouting,
    },
    /// Deletes its saved key with it.
    Remove {
        connection: String,
    },
}

/// The address of a proxy as it is kept: `http` or `https`, a host, any port, and any path before the proxy's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyAddress(String);

const FORM: &str =
    "Enter the proxy's address as http:// or https://, a host and any port, such as http://127.0.0.1:8317.";

impl ProxyAddress {
    pub const LONGEST: usize = 2048;

    /// Where CLIProxyAPI listens on the machine it runs on, unless it is set up otherwise.
    pub const USUAL: &str = "http://127.0.0.1:8317";

    /// A user often pastes the address of the proxy's management page, so that page's name and a closing slash are
    /// dropped. The error says, for the user, why the address will not do.
    pub fn parse(typed: &str) -> Result<Self, &'static str> {
        let typed = typed.trim();
        if typed.len() > Self::LONGEST {
            return Err("That address is too long.");
        }
        let (scheme, rest) = typed.split_once("://").ok_or(FORM)?;
        let scheme = scheme.to_ascii_lowercase();
        if !matches!(scheme.as_str(), "http" | "https") {
            return Err(FORM);
        }
        if rest.contains(['?', '#']) || rest.chars().any(|char| char.is_whitespace() || char.is_control()) {
            return Err("Enter the proxy's address without a query, a fragment or spaces.");
        }
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        if authority.contains('@') {
            return Err("Enter the proxy's address without a user name or password. Its management key is asked next.");
        }
        let host = host_and_port(authority)?;
        let mut path = path.trim_end_matches('/');
        const PAGE: &str = "management.html";
        if path.len() >= PAGE.len()
            && path.is_char_boundary(path.len() - PAGE.len())
            && path[path.len() - PAGE.len()..].eq_ignore_ascii_case(PAGE)
            && (path.len() == PAGE.len() || path[..path.len() - PAGE.len()].ends_with('/'))
        {
            path = path[..path.len() - PAGE.len()].trim_end_matches('/');
        }
        Ok(Self(if path.is_empty() { format!("{scheme}://{host}") } else { format!("{scheme}://{host}/{path}") }))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Where the proxy answers `path` of its own.
    pub fn at(&self, path: &str) -> String {
        format!("{}/{path}", self.0)
    }
}

/// The host and any port, as they are kept. Only what every reader of an address takes alike is let through: a
/// library that reads the port otherwise than it was typed sends the request, and the management key with it, to the
/// scheme's own port. So a host is a name or an IPv4 address of letters, digits, dots, hyphens and underscores, or an
/// IPv6 address in brackets, and a port is a number from 1 to 65535.
fn host_and_port(typed: &str) -> Result<String, &'static str> {
    let (host, port) = match typed.strip_prefix('[') {
        Some(rest) => {
            let (address, after) = rest.split_once(']').ok_or(FORM)?;
            let address: Ipv6Addr = address.parse().map_err(|_| FORM)?;
            let port = if after.is_empty() { None } else { Some(after.strip_prefix(':').ok_or(FORM)?) };
            (format!("[{address}]"), port)
        }
        None => {
            let (host, port) = typed.rsplit_once(':').map_or((typed, None), |(host, port)| (host, Some(port)));
            let named = |char: char| char.is_ascii_alphanumeric() || matches!(char, '.' | '-' | '_');
            if host.is_empty() || !host.chars().all(named) {
                return Err(FORM);
            }
            (host.to_ascii_lowercase(), port)
        }
    };
    let Some(port) = port else { return Ok(host) };
    let number =
        port.parse::<u16>().ok().filter(|number| *number != 0 && port.bytes().all(|byte| byte.is_ascii_digit()));
    match number {
        Some(number) => Ok(format!("{host}:{number}")),
        None => Err("Enter the proxy's port as a number from 1 to 65535, such as http://127.0.0.1:8317."),
    }
}

impl From<ProxyAddress> for String {
    fn from(address: ProxyAddress) -> Self {
        address.0
    }
}
