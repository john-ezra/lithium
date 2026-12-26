//! A machine's proxy connections, as its interface manages them. A proxy is entered once, as a connection with a
//! name, an address and a management key, and its row says what the machine found there as soon as it has asked.
//!
//! The management key is typed in a [`crate::review::secret::SecretInput`], which [`ProxyAsk::masked`] asks for, and is
//! told to the connection's machine once, as it is saved. That machine never tells it back, so nothing here or in an
//! interface can show one.

use crate::data::{ProxyAddress, ProxyChange, ProxyConnection, SecretValue};
use crate::keys::Hint;
use crate::proxy::found;

/// What the page asks to be typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProxyAsk {
    /// Where the proxy of a new connection answers. `taken` are the addresses of the machine's connections.
    NewAddress {
        taken: Vec<String>,
    },
    /// The management key of the proxy at `address`, which a connection is then made to.
    NewKey {
        address: String,
    },
    /// Another address for the connection, which has `before`. `taken` are those of the machine's other connections.
    Address {
        before: String,
        taken: Vec<String>,
    },
    /// The management key of the proxy at `address`, which the connection then moves to. The key saved for the address
    /// before is never sent to another, so the new address comes with its own.
    AddressKey {
        address: String,
    },
    Key,
    Name,
}

impl ProxyAsk {
    /// What Enter does with what is typed, for the connection with the id `connection`, which is empty for a new one:
    /// a change to ask of the daemon, the next thing to ask, or nothing. The error says why it will not do.
    pub fn answer(&self, connection: String, typed: String) -> Result<Option<Action>, String> {
        let address = |taken: &[String]| {
            let address = String::from(ProxyAddress::parse(&typed)?);
            match taken.contains(&address) {
                true => Err("There is already a connection to that address.".to_owned()),
                false => Ok(address),
            }
        };
        let blank = typed.trim().is_empty();
        let no_key = || Err("Enter the proxy's management key.".to_owned());
        Ok(Some(match self {
            Self::NewAddress { taken } => {
                Action::Ask(Self::NewKey { address: address(taken)? }, connection, String::new())
            }
            Self::Address { before, taken } => {
                let address = address(taken)?;
                if address == *before {
                    return Ok(None);
                }
                Action::Ask(Self::AddressKey { address }, connection, String::new())
            }
            Self::NewKey { .. } | Self::AddressKey { .. } if blank => return no_key(),
            Self::NewKey { address } => {
                Action::Change(ProxyChange::Add { address: address.clone(), management_key: SecretValue(typed) })
            }
            Self::AddressKey { address } => Action::Change(ProxyChange::SetAddress {
                connection,
                address: address.clone(),
                management_key: SecretValue(typed),
            }),
            // Nothing typed leaves the saved key, or the name, as it is.
            Self::Key | Self::Name if blank => return Ok(None),
            Self::Key => {
                Action::Change(ProxyChange::SetManagementKey { connection, management_key: SecretValue(typed) })
            }
            Self::Name => Action::Change(ProxyChange::Rename { connection, name: typed }),
        }))
    }

    /// What Enter does, for the keys line. `blank` while nothing but spaces is typed.
    pub fn submit(&self, blank: bool) -> &'static str {
        match self {
            Self::NewAddress { .. } | Self::Address { .. } => "next",
            Self::NewKey { .. } | Self::AddressKey { .. } => "connect",
            Self::Key | Self::Name if blank => "keep",
            Self::Key | Self::Name => "save",
        }
    }

    /// Whether what is typed shows only as a mask, and so is typed in a [`crate::review::secret::SecretInput`] in
    /// place of a field.
    pub fn masked(&self) -> bool {
        matches!(self, Self::NewKey { .. } | Self::AddressKey { .. } | Self::Key)
    }

    /// `of` is the connection's name.
    pub fn question(&self, of: &str) -> String {
        match self {
            Self::NewAddress { .. } => "Address of the proxy: ".to_owned(),
            Self::Address { .. } => format!("New address for {of}: "),
            Self::NewKey { address } | Self::AddressKey { address } => format!("Management key for {address}: "),
            Self::Key => format!("New management key for {of}: "),
            Self::Name => format!("New name for {of}: "),
        }
    }

    /// What is asked for, in a sentence to show with the question.
    pub fn about(&self) -> &'static str {
        match self {
            Self::NewAddress { .. } | Self::Address { .. } => "Where the proxy answers, such as http://127.0.0.1:8317.",
            Self::NewKey { .. } | Self::AddressKey { .. } | Self::Key => KEY_IS_FOR,
            Self::Name => "What the connection and its accounts show by.",
        }
    }
}

const KEY_IS_FOR: &str = "The management key from the proxy's configuration. With it Lithium lists the accounts the \
                          proxy pools, reads their limits, and reads the API key that threads run through the proxy \
                          on. It is sent only to that address.";

/// The terminal keeps a row by the connection's id, the desktop by the connection's place in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row<I> {
    /// Enter connects another proxy.
    New,
    Connection(I),
    Name(I),
    Address(I),
    Key(I),
}

impl<I> Row<I> {
    pub fn connection(&self) -> Option<&I> {
        match self {
            Self::New => None,
            Self::Connection(id) | Self::Name(id) | Self::Address(id) | Self::Key(id) => Some(id),
        }
    }

    /// Whether the row is one of a connection's own fields, set in under it.
    pub fn field(&self) -> bool {
        matches!(self, Self::Name(_) | Self::Address(_) | Self::Key(_))
    }

    /// Enter on the row. `connection` is the row's own, and `all` the machine's.
    pub fn choose(&self, connection: Option<&ProxyConnection>, all: &[ProxyConnection]) -> Option<Action> {
        let taken = |except: Option<&str>| -> Vec<String> {
            let others = all.iter().filter(|other| Some(other.id.as_str()) != except);
            others.filter_map(|other| other.address.clone()).collect()
        };
        if matches!(self, Self::New) {
            let taken = taken(None);
            // Where the proxy listens on its own machine unless it is set up otherwise, to accept or type over.
            let usual = if taken.iter().any(|held| held == ProxyAddress::USUAL) { "" } else { ProxyAddress::USUAL };
            return Some(Action::Ask(ProxyAsk::NewAddress { taken }, String::new(), usual.to_owned()));
        }
        let connection = connection?;
        let id = connection.id.clone();
        Some(match self {
            Self::New => return None,
            Self::Connection(_) => {
                Action::Change(ProxyChange::SetEnabled { connection: id, enabled: !connection.enabled })
            }
            Self::Name(_) => Action::Ask(ProxyAsk::Name, id, connection.name.clone()),
            Self::Address(_) => {
                let before = connection.address.clone()?;
                let ask = ProxyAsk::Address { before: before.clone(), taken: taken(Some(&id)) };
                Action::Ask(ask, id, before)
            }
            Self::Key(_) => Action::Ask(ProxyAsk::Key, id, String::new()),
        })
    }

    /// What `d` on the row asks the daemon to remove, and the question that confirms it first.
    pub fn removal(&self, connection: &ProxyConnection) -> Option<(ProxyChange, String)> {
        let Self::Connection(_) = self else { return None };
        let question = format!(
            "Remove the connection {}? Its saved management key is deleted, and its accounts' limits no longer show. \
             Its threads go on only with another agent, even if it is connected again, and those left on it will be \
             unavailable after restart. To pause it instead, switch it off.",
            connection.name
        );
        Some((ProxyChange::Remove { connection: connection.id.clone() }, question))
    }

    pub fn hints(&self, connection: Option<&ProxyConnection>) -> Vec<Hint> {
        match self {
            Self::New => vec![Hint::own("enter", "connect")],
            Self::Connection(_) => {
                let turn = if connection.is_some_and(|connection| connection.enabled) { "turn off" } else { "turn on" };
                vec![Hint::own("enter", turn), Hint::own("d", "remove")]
            }
            Self::Name(_) => vec![Hint::own("enter", "rename")],
            Self::Address(_) | Self::Key(_) => vec![Hint::own("enter", "change")],
        }
    }
}

pub struct Line<I> {
    pub row: Row<I>,
    pub name: String,
    pub said: String,
    /// What failed at the row's connection, each in a sentence, to show under the row.
    pub failed: Vec<String>,
}

pub enum Action {
    /// What to ask, of the connection with this id, which is empty for a new one, and what stands typed as it opens.
    Ask(ProxyAsk, String, String),
    Change(ProxyChange),
}

/// What the page says under its first row while the machine has no connection.
pub const NONE_YET: &str = "A proxy pools several of your subscriptions behind one address. Lithium connects to \
                            CLIProxyAPI and to proxies built on it. Connect one here to start Claude and Codex \
                            threads through it, and to see each pooled account's limits in /usage.";

/// The row that connects another proxy, which is the page's first.
pub fn connect<I>() -> Line<I> {
    Line { row: Row::New, name: "Connect a proxy".to_owned(), said: String::new(), failed: Vec::new() }
}

/// The connection's own row, which says what the machine found at its proxy, and a row for each of its fields.
pub fn lines<I: Clone>(connection: &ProxyConnection, id: I) -> Vec<Line<I>> {
    let found = found(connection);
    let field = |row, name: &str, said: String| Line { row, name: name.to_owned(), said, failed: Vec::new() };
    // An interface that manages the machine is told the address. Nothing else reads this page.
    let address = connection.address.clone().unwrap_or_else(|| "Kept on its machine".to_owned());
    vec![
        Line {
            row: Row::Connection(id.clone()),
            name: connection.name.clone(),
            said: found.said,
            failed: found.failed,
        },
        field(Row::Name(id.clone()), "Name", connection.name.clone()),
        field(Row::Address(id.clone()), "Address", address),
        field(Row::Key(id), "Management key", "Saved · Reads its accounts, limits and API keys".to_owned()),
    ]
}

/// What the providers page says beside the row that opens this one.
pub fn summary(proxies: &[ProxyConnection]) -> String {
    match proxies {
        [] => "Connect a proxy that pools your accounts".to_owned(),
        [only] => found(only).said,
        several => format!("{} connections", several.len()),
    }
}
