//! The proxy connections this machine keeps: each a proxy the user runs, which pools several of their subscriptions
//! behind one address. The proxy is CLIProxyAPI or any other that answers its management API, which is all [`api`]
//! asks of one. Everything the daemon does with a proxy hangs off its connection: running a provider's programs
//! through it, and reading the usage limits of each account it pools, which are all that a thread running through it
//! has, so that thread's own limits name the connection. Which of those accounts the thread is on is [`affinity`]'s
//! to ask, of a proxy that says.
//!
//! A connection is itself what a thread is started on. For each provider whose programs can run through a proxy it is
//! an agent beside that provider's accounts, with nothing more saved for it: what such a program starts by is put
//! together from the connection as each one starts, with a key the proxy takes from its clients, read from the proxy
//! there and then and held no longer. So a change to the connection is what its threads' next programs start by, and
//! one that is off, removed or unreachable starts none and says why. It never falls back to the provider's own
//! sign-in. When a connection is required, every Claude and Codex launch uses it, including text generation.
//! Existing threads keep their choice for when the requirement is lifted.
//!
//! The file, `proxies.json` in the state directory, holds each connection's id, name, address, switch and routing. Its
//! management key is in the daemon's secrets, under an id the file records, and is read only to be sent to the
//! connection's own address. Changing the address deletes the key, so that none is ever sent to an address it was not
//! typed for.
//!
//! A proxy is read on the rhythm the accounts' limits are asked for, only while a client follows the daemon's list,
//! and at once when its connection is added or changed, the providers are refreshed or a turn stops on a limit
//! without a reset time. Each reading runs apart from every other and from the accounts' own, so a proxy that is
//! slow or gone holds nothing up. The limits read go to
//! [`Subscriptions`], which holds them with those of the machine's own accounts, since one of those can be a
//! subscription the proxy pools too. What is read is held in memory alone. The list is told each pooled account's
//! provider, a number, the user's own name for it and its limits, under an id that is never another account's; the
//! address it is signed in with names its owner, and is told only to an interface that asks for it.

pub(crate) mod affinity;
mod api;

use crate::account::{Relayed, Subscriptions};
use crate::accounts::{LaunchSetup, Setup, SetupFuture, Through, inherited_login};
use crate::agents::Agents;
use crate::daemon::Daemon;
use crate::limits::LimitsPoller;
use crate::secrets::Secrets;
use crate::store::replace;
use crate::thread::{LimitStop, ListChange, ListSender};
use api::{Listed, Provider, Proxy};
use lithium_protocol::{
    Limit, Limits, PooledAccount, PooledFailure, PooledName, ProxyAddress, ProxyChange, ProxyConnection, ProxyFailure,
    ProxyReading, ProxyRouting, SendId,
};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::Semaphore;
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::Instant;

/// Older daemons ignore new fields. They must refuse the file while a machine route is set, lest they send a
/// conversation directly. Returning to Optional restores the old format.
const OPTIONAL: u32 = 1;
const ROUTED: u32 = 2;

/// What a connection is named until the user renames it, and what Codex is told the proxy is called.
const NAME: &str = "Proxy";

/// The name the file and each connection's agents carried in the one build that named them for CLIProxyAPI.
const FORMER: &str = "cliproxyapi";

/// Of a connection's name, and of a pooled account's.
const LONGEST_NAME: usize = 64;

const LONGEST_KEY: usize = 4096;

/// How many of a proxy's accounts are asked about at a time.
const AT_ONCE: usize = 16;

/// The id Codex is told to know the proxy by, as one of its model providers. Codex writes it into each conversation it
/// starts, and refuses to take one up again once it is no longer told of a provider with that id: a conversation
/// saved under another id goes on only as a fork, which the Codex adapter makes of it. It is named for Lithium so that
/// it is never a provider the user's own Codex settings define, whose other settings would then come along.
pub(crate) const CODEX_PROVIDER: &str = "lithium-proxy";

/// The variable Codex is told to read the proxy's key from.
const CODEX_KEY: &str = "LITHIUM_PROXY_API_KEY";

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    connections: Vec<Stored>,
}

impl File {
    /// At most one connection supplies the machine's route, and that connection must be on.
    fn new(connections: Vec<Stored>) -> Result<Self, String> {
        let mut routed = connections.iter().filter(|stored| !optional(&stored.routing));
        let version = if let Some(chosen) = routed.next() {
            on(chosen)?;
            if routed.next().is_some() {
                return Err("Set the other proxy's Routing to Optional first.".to_owned());
            }
            ROUTED
        } else {
            OPTIONAL
        };
        Ok(Self { version, connections })
    }

    /// `None` where there is none. One that is there and cannot be read is an error that names it.
    fn read(path: &Path) -> io::Result<Option<Self>> {
        let unreadable = |why: String| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            io::Error::new(io::ErrorKind::InvalidData, format!("{name} cannot be read: {why}"))
        };
        let bytes = match std::fs::read(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
            Ok(bytes) => bytes,
        };
        let file: Self = serde_json::from_slice(&bytes).map_err(|error| unreadable(error.to_string()))?;
        let checked = Self::new(file.connections).map_err(unreadable)?;
        if file.version != checked.version {
            return Err(unreadable(format!("unsupported version {} for these connections", file.version)));
        }
        Ok(Some(checked))
    }

    /// The file a daemon kept under its former name, brought to `path`, which has none yet. Each connection's agents
    /// then had that name in their ids, between the provider's and the connection's, and every thread that runs on
    /// one holds its id. So the connection takes the name into its own id here, and its agents keep theirs.
    fn carried_over(path: &Path) -> io::Result<Option<Self>> {
        let former = path.with_file_name(format!("{FORMER}.json"));
        let Some(mut file) = Self::read(&former)? else { return Ok(None) };
        for stored in &mut file.connections {
            stored.id = format!("{FORMER}-{}", stored.id);
        }
        replace(path, &serde_json::to_vec_pretty(&file)?)?;
        std::fs::remove_file(former)?;
        Ok(Some(file))
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    /// Random after its first word, so never one a removed connection had: what named that one cannot come to name
    /// another. [`entry_id`] says what the word is for.
    id: String,
    name: String,
    address: String,
    /// The id the key is kept under in the daemon's secrets, which is all the file holds of it.
    management_key: SendId,
    enabled: bool,
    #[serde(default, skip_serializing_if = "optional")]
    routing: ProxyRouting,
}

fn optional(routing: &ProxyRouting) -> bool {
    *routing == ProxyRouting::Optional
}

struct Held {
    stored: Stored,
    read: Read,
    /// Every account the proxy has listed since the daemon started or the address changed, in the order first seen.
    /// An account's number is its place among those of its provider, so it keeps it while others come and go.
    seen: Vec<Seen>,
    /// The providers the proxy listed an account of when it last answered, since the daemon started or the address
    /// changed. `None` until it has answered.
    pooled: Option<Vec<Provider>>,
    /// Whether the proxy has answered, since its accounts were last read, that it lacks the call that says which of
    /// them a conversation is on. Only since then, as the proxy can be upgraded.
    lacks_affinity: bool,
    /// Failures waiting for or still showing a recovery time.
    limited: Vec<(Provider, LimitStop)>,
    /// A stopped turn needs one fresh reading even if no client follows the list.
    pending: bool,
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
    /// What the proxy knows the account by.
    index: String,
    provider: Provider,
    id: SendId,
    number: u32,
    name: Option<String>,
    email: Option<String>,
    failed: Option<PooledFailure>,
}

/// Each account a proxy listed, with its limits and when its provider said them, or why they could not be read.
type Answered = Vec<(Listed, Result<(Vec<Limit>, u64), PooledFailure>)>;

impl Held {
    fn new(stored: Stored) -> Self {
        Self {
            stored,
            read: Read::NotYet,
            seen: Vec::new(),
            pooled: None,
            lacks_affinity: false,
            limited: Vec::new(),
            pending: false,
        }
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

    /// Whether the proxy pools an account of the provider, as far as is known. Only an answer of the proxy's that
    /// listed none says it does not: while it cannot be read it is taken as it last answered, and one that has never
    /// answered, as one that is down when the daemon starts has not, is not held against its choices. Were it, a
    /// project that starts on one would quietly be given another agent in its place.
    fn pools(&self, provider: Provider) -> bool {
        self.pooled.as_ref().is_none_or(|pooled| pooled.contains(&provider))
    }

    /// Whether the proxy may be asked which of its accounts a conversation is on: only while it is on and has listed
    /// them.
    fn says_accounts(&self) -> bool {
        self.stored.enabled && matches!(self.read, Read::Accounts(_)) && !self.lacks_affinity
    }

    /// Only this answer counts. The subscription meters can keep an old reading when a request fails.
    fn recoveries(&mut self, accounts: Option<&Answered>) {
        self.pending = false;
        self.limited.retain(|(provider, stop)| {
            let at = accounts.and_then(|accounts| recovery(accounts, *provider, stop.model.as_deref()));
            stop.show(&self.stored.id, at)
        });
    }

    /// The accounts the proxy now lists, with what was read of each. A failed proxy leaves only its failure.
    fn hear(&mut self, said: Result<Answered, ProxyFailure>) -> Vec<Relayed> {
        self.lacks_affinity = false;
        self.recoveries(said.as_ref().ok());
        let said = match said {
            Ok(said) => said,
            Err(why) => {
                self.read = Read::Failed(why);
                return Vec::new();
            }
        };
        let mut accounts: Vec<(Pooled, Relayed)> = said
            .into_iter()
            .filter_map(|(listed, said)| {
                // An account that cannot be given an id is left out, and is seen again at the next reading.
                let (id, number) = self.known(listed.provider, &listed.file).ok()?;
                let (subscription, failed) = (listed.subscription(), said.as_ref().err().copied());
                let Listed { index, provider, name, email, .. } = listed;
                let pooled = Pooled { index, provider, id, number, name, email, failed };
                Some((pooled, Relayed { id, subscription, windows: said.ok() }))
            })
            .collect();
        accounts.sort_by_key(|(pooled, _)| (pooled.provider, pooled.number));
        let (accounts, relayed): (Vec<Pooled>, _) = accounts.into_iter().unzip();
        self.pooled = Some(accounts.iter().map(|pooled| pooled.provider).collect());
        self.read = Read::Accounts(accounts);
        relayed
    }

    fn listed(&self, setup: bool, subscriptions: &Subscriptions) -> ProxyConnection {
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
                        name: pooled.name.clone(),
                        limits: match subscriptions.pooled(pooled.id) {
                            Some(windows) => Limits::Heard { windows },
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
            routing: stored.routing,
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
    /// Holds what is read of each pooled account's limits.
    subscriptions: Arc<Subscriptions>,
    list: ListSender,
}

impl Proxies {
    /// A file that is there but cannot be read is left as it is, since writing over it would lose every connection it
    /// holds.
    pub(crate) fn open(
        path: PathBuf,
        secrets: Secrets,
        subscriptions: Arc<Subscriptions>,
        list: ListSender,
        agents: &Agents,
    ) -> io::Result<Arc<Self>> {
        let file = match File::read(&path)? {
            Some(file) => Some(file),
            None => File::carried_over(&path)?,
        };
        let connections = file.map_or_else(Vec::new, |file| file.connections);
        let ids: Vec<String> = connections.iter().map(|stored| stored.id.clone()).collect();
        let held = Mutex::new(connections.into_iter().map(Held::new).collect());
        let (agent, asking) = (api::agent(), LimitsPoller::default());
        let proxies = Arc::new(Self { path, secrets, agent, held, asking, subscriptions, list });
        proxies.route(agents);
        for id in ids {
            proxies.offer(agents, &id);
        }
        Ok(proxies)
    }

    /// Makes the connection an agent of each provider this daemon has whose programs can run through a proxy.
    fn offer(self: &Arc<Self>, agents: &Agents, connection: &str) {
        for provider in Provider::ALL {
            let Some((kind, _, first)) = agents.providers().find(|(kind, ..)| *kind == provider.name()) else {
                continue;
            };
            let entry = Entry { proxies: self.clone(), connection: connection.to_owned(), provider };
            agents.add(&entry_id(provider, connection), kind, first.through(Arc::new(entry)));
        }
    }

    /// A machine requirement overrides the route of every account without changing the agent a thread remembers.
    fn route(self: &Arc<Self>, agents: &Agents) {
        let held = self.lock();
        let required =
            held.iter().find(|held| held.stored.routing == ProxyRouting::Required).map(|held| &held.stored.id);
        for provider in Provider::ALL {
            let Some((.., first)) = agents.providers().find(|(kind, ..)| *kind == provider.name()) else {
                continue;
            };
            first.require_proxy(required.map(|connection| {
                Arc::new(Entry { proxies: self.clone(), connection: connection.to_owned(), provider }) as _
            }));
        }
    }

    /// Programs already open can finish their turn. The next turn must pick up the new route or key, including on
    /// threads that had selected another connection.
    fn reroute(&self, daemon: &Daemon) {
        let (agents, accounts) = (daemon.agents(), daemon.accounts());
        for account in accounts.listed(agents) {
            if Provider::named(&account.provider).is_some() {
                accounts.reroute(agents, &account.id);
            }
        }
    }

    /// Each connection as the agent it is for each provider, beside that provider's accounts and named after the
    /// connection.
    pub(crate) fn entries(&self, agents: &Agents) -> Vec<lithium_protocol::Account> {
        let connections: Vec<(String, String)> =
            self.lock().iter().map(|held| (held.stored.id.clone(), held.stored.name.clone())).collect();
        let mut entries = Vec::new();
        for (connection, name) in connections {
            for provider in Provider::ALL {
                let Some((kind, of, _)) = agents.providers().find(|(kind, ..)| *kind == provider.name()) else {
                    continue;
                };
                let id = entry_id(provider, &connection);
                let launching = agents.launching(&id);
                entries.push(lithium_protocol::Account {
                    enabled: launching.as_ref().is_some_and(LaunchSetup::enabled),
                    id,
                    provider: kind.to_owned(),
                    name: format!("{name} · {}", of.name),
                    isolated: false,
                    preferences: Vec::new(),
                    missing_programs: Vec::new(),
                    arguments: None,
                    through: Some(connection.clone()),
                    limits: launching.map_or(Limits::NoSource { pool: None }, |setup| setup.unheard(false)),
                    pooled: None,
                });
            }
        }
        entries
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
        self.lock().iter().map(|held| held.listed(setup, &self.subscriptions)).collect()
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
    pub(crate) fn change(self: &Arc<Self>, daemon: &Daemon, change: ProxyChange) -> Result<u64, String> {
        let credentials_changed = !matches!(change, ProxyChange::Rename { .. } | ProxyChange::SetRouting { .. });
        let (adds, removes) = (matches!(change, ProxyChange::Add { .. }), matches!(change, ProxyChange::Remove { .. }));
        let agents = daemon.agents();
        // A running turn can take another message or start work of its own on the old route.
        let needs_idle = match &change {
            ProxyChange::SetRouting { routing: ProxyRouting::Required, .. } => true,
            ProxyChange::SetAddress { connection, .. } => self
                .lock()
                .iter()
                .any(|held| held.stored.id == *connection && held.stored.routing == ProxyRouting::Required),
            _ => false,
        };
        let mut idle = Vec::new();
        if needs_idle {
            for provider in Provider::ALL {
                let Some((_, program, first)) = agents.providers().find(|(kind, ..)| *kind == provider.name()) else {
                    continue;
                };
                idle.push(first.activity.clone().try_write_owned().map_err(|_| {
                    format!(
                        "Wait for {} turns and background tasks to finish before changing the required proxy.",
                        program.name
                    )
                })?);
            }
        }
        let (id, reroute) = self.keep(change)?;
        if adds {
            self.offer(agents, &id);
            agents.follow_commands(&self.list);
        }
        if credentials_changed {
            // What was read of it was read as it stood before.
            self.asking.afresh(&id, || {
                if let Some(held) = self.lock().iter_mut().find(|held| held.stored.id == id) {
                    held.read = Read::NotYet;
                    held.recoveries(None);
                }
                self.subscriptions.pool(&id, Vec::new());
            });
        }
        if reroute {
            self.route(agents);
            self.reroute(daemon);
        } else if credentials_changed {
            for provider in Provider::ALL {
                let entry = entry_id(provider, &id);
                if removes {
                    agents.remove(&entry);
                } else if let Some(setup) = agents.launching(&entry) {
                    // A program a thread keeps open started by what the connection said before.
                    setup.restart_programs();
                }
                agents.forget_models(&entry);
            }
        }
        // The agents that write are told again, as a connection added or removed is some more or fewer.
        let listed = self.list.send(ListChange::Accounts);
        Ok(listed.max(daemon.remembered().tell_writer()))
    }

    /// The connection that changed, and whether the change affects every supported launch.
    fn keep(&self, change: ProxyChange) -> Result<(String, bool), String> {
        let mut held = self.lock();
        let mut stored: Vec<Stored> = held.iter().map(|held| held.stored.clone()).collect();
        let at = |connection: &str| {
            held.iter().position(|held| held.stored.id == connection).ok_or_else(|| NO_SUCH.to_owned())
        };
        if let ProxyChange::SetEnabled { connection, enabled: false } | ProxyChange::Remove { connection } = &change
            && held[at(connection)?].stored.routing != ProxyRouting::Optional
        {
            return Err("Set Routing to Optional before switching off or removing this connection.".to_owned());
        }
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
        let mut reroute = false;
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
                let id = format!("proxy-{id}");
                let name = unused_name(&stored);
                let address = address.into();
                stored.push(Stored {
                    id: id.clone(),
                    name,
                    address,
                    management_key: key,
                    enabled: true,
                    routing: ProxyRouting::Optional,
                });
                id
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
            ProxyChange::SetRouting { connection, routing } => {
                let current = &mut stored[at(&connection)?].routing;
                if *current == routing {
                    return Err("This connection already uses that routing.".to_owned());
                }
                reroute = *current == ProxyRouting::Required || routing == ProxyRouting::Required;
                *current = routing;
                connection
            }
            ProxyChange::Remove { connection } => {
                old = Some(stored.remove(at(&connection)?).management_key);
                connection
            }
        };
        let file = File::new(stored)?;
        if new.is_some() && file.connections.iter().any(|c| c.id == id && c.routing == ProxyRouting::Required) {
            reroute = true;
        }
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
        for mut removed in before {
            removed.recoveries(None);
        }
        // Another address is another proxy, whose accounts are other accounts, numbered from the first.
        if new_address && let Some(held) = held.iter_mut().find(|held| held.stored.id == id) {
            held.seen.clear();
            held.pooled = None;
        }
        Ok((id, reroute))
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

    /// Starts the readings due now. Only a client following the list needs a timer for the next ones.
    fn read_due(&self, daemon: &Arc<Daemon>, reading: &mut JoinSet<()>) -> Option<Instant> {
        let followed = daemon.followed();
        let on: Vec<String> = {
            let held = self.lock();
            let due = |held: &&Held| held.stored.enabled && (followed || held.pending);
            held.iter().filter(due).map(|held| held.stored.id.clone()).collect()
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
                        proxies.subscriptions.pool(&id, held.hear(said));
                    }
                    proxies.list.send(ListChange::Accounts);
                });
                daemon.read_pooled_accounts();
            });
        }
        followed.then(|| self.asking.next(on))
    }

    /// The connection's name and its proxy, for a program about to start through it. The error says, for the user,
    /// why none may.
    fn starting(&self, id: &str) -> Result<(String, Proxy), String> {
        let name = {
            let held = self.lock();
            let stored = &held.iter().find(|held| held.stored.id == id).ok_or(REMOVED)?.stored;
            on(stored)?;
            stored.name.clone()
        };
        match self.proxy(id).ok_or(REMOVED)? {
            Ok(proxy) => Ok((name, proxy)),
            Err(why) => Err(cannot_run(&name, &why.said())),
        }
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

const NO_SUCH: &str = "This machine has no such proxy connection.";

const REMOVED: &str = "The proxy connection this ran through was removed from its machine, so nothing can run \
                       through it. Choose another agent to go on.";

fn on(stored: &Stored) -> Result<(), String> {
    match stored.enabled {
        true => Ok(()),
        false => Err(format!(
            "{} is switched off, so nothing runs through it. Switch it on in Settings > Providers > Proxies on its \
             machine.",
            stored.name
        )),
    }
}

fn cannot_run(name: &str, why: &str) -> String {
    format!("Nothing can run through {name}. {why}")
}

/// The agent a connection is for a provider. A connection's id begins with a word, where an account's goes on from its
/// provider's name with hexadecimal digits and a preset's with an underscore, so neither has such an id. And since a
/// connection's id is never another's, neither has the agent of any other connection, one removed included.
fn entry_id(provider: Provider, connection: &str) -> String {
    format!("{}-{connection}", provider.name())
}

/// A connection as the agent it is for one provider.
struct Entry {
    proxies: Arc<Proxies>,
    connection: String,
    provider: Provider,
}

impl Through for Entry {
    fn connection(&self) -> &str {
        &self.connection
    }

    fn limited(&self, stop: LimitStop) {
        self.proxies.asking.afresh(&self.connection, || {
            let mut held = self.proxies.lock();
            if let Some(held) = held.iter_mut().find(|held| held.stored.id == self.connection && held.stored.enabled) {
                held.pending = true;
                held.limited.push((self.provider, stop));
            }
        });
    }

    fn offered(&self) -> Result<(), String> {
        let held = self.proxies.lock();
        let held = held.iter().find(|held| held.stored.id == self.connection).ok_or(REMOVED)?;
        on(&held.stored)?;
        match held.pools(self.provider) {
            true => Ok(()),
            false => Err(format!("{}'s proxy pools no account of this provider.", held.stored.name)),
        }
    }

    /// The key is asked of the proxy for each program, so that one the proxy no longer takes is never used again, and
    /// none is kept.
    fn setup(&self) -> SetupFuture {
        let (proxies, connection, provider) = (self.proxies.clone(), self.connection.clone(), self.provider);
        Box::pin(async move {
            let (name, proxy) = proxies.starting(&connection)?;
            let address = proxy.address.clone();
            let keys = spawn_blocking(move || proxy.api_keys()).await.unwrap_or(Err(ProxyFailure::Unreachable));
            let key = keys.map_err(|why| cannot_run(&name, &why.said()))?.into_iter().next().ok_or_else(|| {
                let none = "The proxy lists no API key for its clients. Add one under api-keys in the proxy's \
                            configuration, then send your message again.";
                cannot_run(&name, none)
            })?;
            Ok(through(provider, &address, key))
        })
    }
}

/// What a provider's program starts by to run through the proxy at `address` as the client `key` names. It starts in
/// the provider's own folder, so the user's settings, instructions and history are those of the provider's first
/// account, and without any login or endpoint the daemon inherited, which could outrank the proxy's.
fn through(provider: Provider, address: &ProxyAddress, key: String) -> Setup {
    let (arguments, variables) = match provider {
        Provider::Claude => (
            Vec::new(),
            vec![
                ("ANTHROPIC_BASE_URL", address.as_str().to_owned()),
                ("ANTHROPIC_AUTH_TOKEN", key),
                // Set and empty, so that no key of the user's own is sent in place of the proxy's.
                ("ANTHROPIC_API_KEY", String::new()),
                // The proxy's accounts are subscriptions, whose cache Claude Code otherwise writes for five minutes.
                ("ENABLE_PROMPT_CACHING_1H", "1".to_owned()),
            ],
        ),
        Provider::Codex => {
            let said = |name: &str, value: &str| format!("model_providers.{CODEX_PROVIDER}.{name}={value}");
            let configured = [
                format!("model_provider={CODEX_PROVIDER}"),
                said("name", NAME),
                said("base_url", &address.at("v1")),
                said("wire_api", "responses"),
                said("env_key", CODEX_KEY),
            ];
            (configured.into_iter().flat_map(|said| ["-c".to_owned(), said]).collect(), vec![(CODEX_KEY, key)])
        }
    };
    Setup {
        arguments,
        profile: None,
        variables: variables.into_iter().map(|(name, value)| (name.to_owned(), value)).collect(),
        without: inherited_login(provider.name()),
    }
}

/// [`NAME`], and with a number where a connection already has that.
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

/// An account waits for its last blocking window. The pool waits for the first such account. A single account with
/// room, an unread account or an unknown reset makes the pool's recovery uncertain.
fn recovery(accounts: &Answered, provider: Provider, model: Option<&str>) -> Option<u64> {
    let now = crate::account::now();
    let family = model
        .map(crate::claude::requested_model)
        .and_then(|name| name.split('-').find_map(crate::claude::usage::family));
    let mut first = None;
    for (_, answer) in accounts.iter().filter(|(listed, _)| listed.provider == provider) {
        let (windows, _) = answer.as_ref().ok()?;
        let mut last = None;
        for limit in windows {
            if limit.window().models.is_some_and(|models| Some(models) != family)
                || limit.resets().is_some_and(|at| at <= now)
            {
                continue;
            }
            if limit.used()?.percent() == 100 {
                last = last.max(Some(limit.resets()?));
            }
        }
        let at = last?;
        first = Some(first.map_or(at, |before: u64| before.min(at)));
    }
    first
}

/// Reads each proxy on its own, so that none waits on another. Even without a client, a stopped turn needs a reading.
pub(crate) async fn run(daemon: Arc<Daemon>) {
    // Dropped with the future, which stops what is being read.
    let mut reading = JoinSet::new();
    loop {
        let looking = daemon.proxies().asking.looked();
        while reading.try_join_next().is_some() {}
        let Some(next) = daemon.proxies().read_due(&daemon, &mut reading) else {
            looking.await;
            continue;
        };
        tokio::select! {
            () = tokio::time::sleep_until(next) => {}
            () = looking => {}
        }
    }
}
