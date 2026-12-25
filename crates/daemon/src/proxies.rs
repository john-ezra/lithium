//! The CLIProxyAPI connections this machine keeps: each a proxy the user runs, which pools several of their
//! subscriptions behind one address. Everything the daemon does with a proxy hangs off its connection. So far that is
//! reading the usage limits of each account the proxy pools, since a thread that runs through it has none of its own.
//!
//! The file, `cliproxyapi.json` in the state directory, holds each connection's id, name, address and switch. Its
//! management key is in the daemon's secrets, under an id the file records, and is read only to be sent to the
//! connection's own address. Changing the address deletes the key, so that none is ever sent to an address it was not
//! typed for.
//!
//! A proxy is read on the rhythm the accounts' limits are asked for, only while a client follows the daemon's list,
//! and at once when its connection is added or changed or the providers are refreshed. Each reading runs apart from
//! every other and from the accounts' own, so a proxy that is slow or gone holds nothing up. What is read is held in
//! memory alone. The list is told each pooled account's provider, a number, and its limits, under an id that is never
//! another account's; what the proxy calls the account names its owner, and is told only to an interface that asks
//! for it.

mod api;

use crate::daemon::Daemon;
use crate::limits::LimitsPoller;
use crate::secrets::Secrets;
use crate::store::replace;
use crate::thread::{ListChange, ListSender};
use api::{Listed, Provider, Proxy};
use lithium_protocol::{
    Limit, LimitReading, Limits, PooledAccount, PooledFailure, PooledName, ProxyAddress, ProxyChange, ProxyConnection,
    ProxyFailure, ProxyReading, SendId,
};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::Instant;

/// A daemon refuses a file of another version, which it would misread.
const VERSION: u32 = 1;

/// What a connection is named until the user renames it.
const NAME: &str = "CLIProxyAPI";

const LONGEST_NAME: usize = 64;

const LONGEST_KEY: usize = 4096;

/// How many of a proxy's accounts are asked about at a time.
const AT_ONCE: usize = 16;

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    connections: Vec<Stored>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    /// Random, so never one a removed connection had: what named that one cannot come to name another.
    id: String,
    name: String,
    address: String,
    /// The id the key is kept under in the daemon's secrets, which is all the file holds of it.
    management_key: SendId,
    enabled: bool,
}

struct Held {
    stored: Stored,
    read: Read,
    /// Every account the proxy has listed since the daemon started or the address changed, in the order first seen.
    /// An account's number is its place among those of its provider, so it keeps it while others come and go.
    seen: Vec<Seen>,
}

struct Seen {
    provider: Provider,
    file: String,
    /// Random, so no account of another proxy, and none listed after the daemon starts again, ever has it.
    id: SendId,
}

enum Read {
    NotYet,
    Failed(ProxyFailure),
    Accounts(Vec<Pooled>),
}

struct Pooled {
    file: String,
    provider: Provider,
    id: SendId,
    number: u32,
    email: Option<String>,
    /// As last read whole. `None` where no reading has succeeded.
    windows: Option<Vec<LimitReading>>,
    failed: Option<PooledFailure>,
}

/// Each account a proxy listed, with its limits or why they could not be read.
type Answered = Vec<(Listed, Result<Vec<Limit>, PooledFailure>)>;

impl Held {
    fn new(stored: Stored) -> Self {
        Self { stored, read: Read::NotYet, seen: Vec::new() }
    }

    /// The account's id and number, which it is given as it is first seen.
    fn known(&mut self, provider: Provider, file: &str) -> io::Result<(SendId, u32)> {
        let id = match self.seen.iter().find(|seen| seen.provider == provider && seen.file == file) {
            Some(seen) => seen.id,
            None => {
                let id = SendId::new()?;
                self.seen.push(Seen { provider, file: file.to_owned(), id });
                id
            }
        };
        let among = self.seen.iter().filter(|seen| seen.provider == provider);
        let before = among.take_while(|seen| seen.id != id).count();
        Ok((id, u32::try_from(before + 1).unwrap_or(u32::MAX)))
    }

    /// A failed proxy leaves only its failure. An account that failed alone keeps what was last read of it.
    fn hear(&mut self, said: Result<Answered, ProxyFailure>) {
        let said = match said {
            Ok(said) => said,
            Err(why) => return self.read = Read::Failed(why),
        };
        let mut before = match std::mem::replace(&mut self.read, Read::NotYet) {
            Read::Accounts(accounts) => accounts,
            Read::NotYet | Read::Failed(_) => Vec::new(),
        };
        let heard = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
        let mut accounts: Vec<Pooled> = said
            .into_iter()
            .filter_map(|(listed, said)| {
                let same = |pooled: &Pooled| pooled.provider == listed.provider && pooled.file == listed.file;
                let earlier = before.iter().position(same);
                let earlier = earlier.and_then(|at| before.swap_remove(at).windows);
                let (windows, failed) = match said {
                    Ok(limits) => (Some(limits.into_iter().map(|limit| LimitReading { limit, heard }).collect()), None),
                    Err(why) => (earlier, Some(why)),
                };
                // An account that cannot be given an id is left out, and is seen again at the next reading.
                let (id, number) = self.known(listed.provider, &listed.file).ok()?;
                let (file, provider, email) = (listed.file, listed.provider, listed.email);
                Some(Pooled { file, provider, id, number, email, windows, failed })
            })
            .collect();
        accounts.sort_by_key(|pooled| (pooled.provider, pooled.number));
        self.read = Read::Accounts(accounts);
    }

    fn listed(&self, setup: bool) -> ProxyConnection {
        let stored = &self.stored;
        let reading = match &self.read {
            Read::NotYet => ProxyReading::NotYetRead,
            Read::Failed(why) => ProxyReading::Failed { why: *why },
            Read::Accounts(accounts) => ProxyReading::Read {
                accounts: accounts
                    .iter()
                    .map(|pooled| PooledAccount {
                        id: pooled.id,
                        provider: pooled.provider.name().to_owned(),
                        number: pooled.number,
                        limits: match &pooled.windows {
                            Some(windows) => Limits::Heard { windows: windows.clone() },
                            None => Limits::Unavailable,
                        },
                        failed: pooled.failed,
                    })
                    .collect(),
            },
        };
        ProxyConnection {
            id: stored.id.clone(),
            name: stored.name.clone(),
            enabled: stored.enabled,
            address: setup.then(|| stored.address.clone()),
            reading,
        }
    }
}

pub(crate) struct Proxies {
    path: PathBuf,
    secrets: Secrets,
    agent: ureq::Agent,
    held: Mutex<Vec<Held>>,
    asking: LimitsPoller,
    list: ListSender,
}

impl Proxies {
    /// A file that is there but cannot be read is left as it is, since writing over it would lose every connection it
    /// holds.
    pub(crate) fn open(path: PathBuf, secrets: Secrets, list: ListSender) -> io::Result<Self> {
        let unreadable =
            |why: String| io::Error::new(io::ErrorKind::InvalidData, format!("cliproxyapi.json cannot be read: {why}"));
        let connections = match std::fs::read(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
            Ok(bytes) => {
                let file: File = serde_json::from_slice(&bytes).map_err(|error| unreadable(error.to_string()))?;
                if file.version != VERSION {
                    return Err(unreadable(format!("unsupported version {}", file.version)));
                }
                file.connections
            }
        };
        let held = Mutex::new(connections.into_iter().map(Held::new).collect());
        Ok(Self { path, secrets, agent: api::agent(), held, asking: LimitsPoller::default(), list })
    }

    /// Reads those that are due, as soon as it can.
    pub(crate) fn look(&self) {
        self.asking.look();
    }

    /// Reads every proxy again, as soon as it can. What was last read shows until the new reading comes.
    pub(crate) fn refresh(&self) {
        let ids: Vec<String> = self.lock().iter().map(|held| held.stored.id.clone()).collect();
        for id in ids {
            self.asking.afresh(&id, || {});
        }
    }

    /// With each connection's address only where `setup`. Never its key.
    pub(crate) fn listed_to(&self, setup: bool) -> Vec<ProxyConnection> {
        self.lock().iter().map(|held| held.listed(setup)).collect()
    }

    /// What the connection's proxy calls each account it last listed. The error says, for the user, why there is
    /// nothing to tell.
    pub(crate) fn names(&self, connection: &str) -> Result<Vec<PooledName>, String> {
        let held = self.lock();
        let held = held.iter().find(|held| held.stored.id == connection).ok_or(NO_SUCH)?;
        let Read::Accounts(accounts) = &held.read else { return Ok(Vec::new()) };
        Ok(accounts.iter().map(|pooled| PooledName { id: pooled.id, email: pooled.email.clone() }).collect())
    }

    /// The file keeps `change` before it takes effect, and the list is told of it. A change to what the proxy is asked
    /// with has it asked at once, so that the user learns there and then whether the connection works. The list's
    /// number that holds the change; the error says, for the user, why nothing changed.
    pub(crate) fn change(&self, change: ProxyChange) -> Result<u64, String> {
        let renames = matches!(change, ProxyChange::Rename { .. });
        let id = self.keep(change)?;
        if !renames {
            // What was read of it was read as it stood before.
            self.asking.afresh(&id, || {
                if let Some(held) = self.lock().iter_mut().find(|held| held.stored.id == id) {
                    held.read = Read::NotYet;
                }
            });
        }
        Ok(self.list.send(ListChange::Accounts))
    }

    fn keep(&self, change: ProxyChange) -> Result<String, String> {
        let mut held = self.lock();
        let mut stored: Vec<Stored> = held.iter().map(|held| held.stored.clone()).collect();
        let at = |connection: &str| {
            held.iter().position(|held| held.stored.id == connection).ok_or_else(|| NO_SUCH.to_owned())
        };
        let taken = |address: &ProxyAddress, except: Option<usize>| {
            let same =
                |(place, other): (usize, &Held)| Some(place) != except && other.stored.address == address.as_str();
            match held.iter().enumerate().any(same) {
                true => Err("There is already a connection to that address.".to_owned()),
                false => Ok(()),
            }
        };
        // The secret to delete once the file no longer names it, and the one to delete should the file not be kept.
        let (mut old, mut new) = (None, None);
        let mut new_address = false;
        let id = match change {
            ProxyChange::Add { address, management_key } => {
                let address = ProxyAddress::parse(&address)?;
                taken(&address, None)?;
                let key = self.kept_key(&management_key.0)?;
                new = Some(key);
                let Ok(id) = SendId::new() else {
                    let _ = self.secrets.forget(key);
                    return Err("The daemon could not make an id for the connection.".to_owned());
                };
                let name = unused_name(&stored);
                let address = address.into();
                stored.push(Stored { id: id.to_string(), name, address, management_key: key, enabled: true });
                id.to_string()
            }
            ProxyChange::SetAddress { connection, address, management_key } => {
                let at = at(&connection)?;
                let address = ProxyAddress::parse(&address)?;
                taken(&address, Some(at))?;
                if stored[at].address == address.as_str() {
                    return Err("That is the address it already has.".to_owned());
                }
                let key = self.kept_key(&management_key.0)?;
                new = Some(key);
                old = Some(std::mem::replace(&mut stored[at].management_key, key));
                stored[at].address = address.into();
                new_address = true;
                connection
            }
            ProxyChange::SetManagementKey { connection, management_key } => {
                let at = at(&connection)?;
                let key = self.kept_key(&management_key.0)?;
                new = Some(key);
                old = Some(std::mem::replace(&mut stored[at].management_key, key));
                connection
            }
            ProxyChange::Rename { connection, name } => {
                let at = at(&connection)?;
                let name = name.trim();
                let long = name.chars().count() > LONGEST_NAME;
                if name.is_empty() || long || name.chars().any(char::is_control) {
                    return Err(format!("A connection's name is one line of 1 to {LONGEST_NAME} characters."));
                }
                if stored[at].name == name {
                    return Err("That is the name it already has.".to_owned());
                }
                if stored.iter().any(|other| other.name == name) {
                    return Err("Another connection has that name.".to_owned());
                }
                stored[at].name = name.to_owned();
                connection
            }
            ProxyChange::SetEnabled { connection, enabled } => {
                let at = at(&connection)?;
                if stored[at].enabled == enabled {
                    return Err(format!("It is already {}.", if enabled { "on" } else { "off" }));
                }
                stored[at].enabled = enabled;
                connection
            }
            ProxyChange::Remove { connection } => {
                old = Some(stored.remove(at(&connection)?).management_key);
                connection
            }
        };
        let file = File { version: VERSION, connections: stored };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|error| error.to_string());
        if let Err(error) = bytes.and_then(|bytes| replace(&self.path, &bytes).map_err(|error| error.to_string())) {
            if let Some(new) = new {
                let _ = self.secrets.forget(new);
            }
            return Err(format!("the daemon cannot keep the change: {error}"));
        }
        // A key left behind is one no file names, readable by the user alone.
        if let Some(old) = old {
            let _ = self.secrets.forget(old);
        }
        let mut before = std::mem::take(&mut *held);
        *held = file
            .connections
            .into_iter()
            .map(|stored| match before.iter().position(|held| held.stored.id == stored.id) {
                Some(at) => {
                    let mut kept = before.swap_remove(at);
                    kept.stored = stored;
                    kept
                }
                None => Held::new(stored),
            })
            .collect();
        // Another address is another proxy, whose accounts are other accounts, numbered from the first.
        if new_address && let Some(held) = held.iter_mut().find(|held| held.stored.id == id) {
            held.seen.clear();
        }
        Ok(id)
    }

    /// The id the key is now kept under. The error says, for the user, why it will not do.
    fn kept_key(&self, key: &str) -> Result<SendId, String> {
        let key = key.trim();
        if key.is_empty() {
            return Err("Enter the proxy's management key.".to_owned());
        }
        // What a request can carry in a header.
        if key.len() > LONGEST_KEY || !key.bytes().all(|byte| (b' '..=b'~').contains(&byte)) {
            return Err(format!(
                "A management key is {LONGEST_KEY} characters at most, of letters, digits and symbols a keyboard types."
            ));
        }
        self.secrets.keep(key).map_err(|error| format!("the daemon cannot keep the key: {error}"))
    }

    /// Starts a reading of each proxy whose connection is on and due. When to look again.
    fn read_due(&self, daemon: &Arc<Daemon>, reading: &mut JoinSet<()>) -> Instant {
        let on: Vec<String> = {
            let held = self.lock();
            held.iter().filter(|held| held.stored.enabled).map(|held| held.stored.id.clone()).collect()
        };
        let (at, due) = self.asking.due(on.iter().cloned(), false);
        for id in due {
            let Some(proxy) = self.proxy(&id) else { continue };
            let daemon = daemon.clone();
            reading.spawn(async move {
                let said = match proxy {
                    Ok(proxy) => read(Arc::new(proxy), &daemon).await,
                    Err(why) => Err(why),
                };
                let proxies = daemon.proxies();
                proxies.asking.answered(&id, at, || {
                    if let Some(held) = proxies.lock().iter_mut().find(|held| held.stored.id == id) {
                        held.hear(said);
                    }
                    proxies.list.send(ListChange::Accounts);
                });
            });
        }
        self.asking.next(on)
    }

    /// `None` where the connection is gone.
    fn proxy(&self, id: &str) -> Option<Result<Proxy, ProxyFailure>> {
        let held = self.lock();
        let stored = &held.iter().find(|held| held.stored.id == id)?.stored;
        let Ok(address) = ProxyAddress::parse(&stored.address) else { return Some(Err(ProxyFailure::Unreachable)) };
        let Ok(key) = self.secrets.read(stored.management_key) else { return Some(Err(ProxyFailure::KeyLost)) };
        Some(Ok(Proxy { agent: self.agent.clone(), address, key }))
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Held>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.held.lock().expect("the connections are consistent")
    }
}

const NO_SUCH: &str = "This machine has no such CLIProxyAPI connection.";

/// The proxy's own name, and with a number where a connection already has that.
fn unused_name(stored: &[Stored]) -> String {
    let mut number = 1;
    loop {
        let name = if number == 1 { NAME.to_owned() } else { format!("{NAME} {number}") };
        if !stored.iter().any(|other| other.name == name) {
            return name;
        }
        number += 1;
    }
}

/// The proxy's accounts of the providers this machine has switched on, each with its limits or why they could not be
/// read. A provider that is off is asked nothing, through a proxy as directly.
async fn read(proxy: Arc<Proxy>, daemon: &Daemon) -> Result<Answered, ProxyFailure> {
    let unreachable = ProxyFailure::Unreachable;
    let listing = {
        let proxy = proxy.clone();
        spawn_blocking(move || proxy.accounts()).await.unwrap_or(Err(unreachable))?
    };
    let at_once = Arc::new(Semaphore::new(AT_ONCE));
    let mut asked = JoinSet::new();
    let on = listing.into_iter().filter(|listed| daemon.accounts().runs(listed.provider.name()));
    for (place, listed) in on.enumerate() {
        let (proxy, at_once) = (proxy.clone(), at_once.clone());
        asked.spawn(async move {
            let _one = at_once.acquire_owned().await;
            let account = listed.clone();
            let said = spawn_blocking(move || proxy.limits(&account)).await;
            (place, listed, said.unwrap_or(Err(PooledFailure::Proxy { why: unreachable })))
        });
    }
    let mut said = asked.join_all().await;
    said.sort_by_key(|(place, ..)| *place);
    Ok(said.into_iter().map(|(_, listed, said)| (listed, said)).collect())
}

/// Reads the proxies while a client follows the daemon's list, each on its own, so that none waits on another.
pub(crate) async fn run(daemon: Arc<Daemon>) {
    // Dropped with the future, which stops what is being read.
    let mut reading = JoinSet::new();
    loop {
        let looking = daemon.proxies().asking.looked();
        if !daemon.followed() {
            looking.await;
            continue;
        }
        let next = daemon.proxies().read_due(&daemon, &mut reading);
        while reading.try_join_next().is_some() {}
        tokio::select! {
            () = tokio::time::sleep_until(next) => {}
            () = looking => {}
        }
    }
}
