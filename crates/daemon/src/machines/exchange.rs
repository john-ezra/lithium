//! Each member follows its hub over a single encrypted subscription. An offline hub is retried independently
//! of work links.

use super::catalogue;
use super::hub::{Change, Operation};
use super::library::{Packet, Selection};
use super::link::{Fault, LINKED_WITHIN, StandingLink, dial};
use super::management::{self, Managed, Management, Route};
use super::noise::{self, PrivateKey, PublicKey, read_frame};
use super::presence::Snapshot;
use super::roster::{Roster, Shared};
use super::{Machines, NOT_A_MEMBER, lock};
use crate::linear;
use lithium_protocol::machines::{ANSWERED_WITHIN, GROUP, ReleaseAction, ReleaseStatus};
use lithium_protocol::{decode, encode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

const LIBRARY_WITHIN: std::time::Duration = std::time::Duration::from_secs(180);

/// One JSON object per request. Large messages span multiple authenticated frames.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Request {
    EnvironmentStatus {
        project: lithium_protocol::ProjectId,
        expected: Box<super::projects::environment::Sharing>,
    },
    Environment {
        project: lithium_protocol::ProjectId,
        action: Box<lithium_protocol::environment::EnvironmentAction>,
    },
    PrivateFile {
        request: Box<super::projects::environment::Transfer>,
    },
    Hub {
        operation: Box<super::hub::Operation>,
    },
    Observe {
        since: Option<(u64, u64)>,
        #[serde(default)]
        confirmed: u64,
        #[serde(default)]
        callbacks: bool,
    },
    CallBack,
    Manage {
        route: Route,
        action: Management,
    },
    Library {
        packet: Box<Packet>,
    },
    Catalogue {
        packet: Box<catalogue::Packet>,
    },
    Release {
        action: ReleaseAction,
    },
    /// The target takes it, answering with its own.
    Roster(Box<Shared>),
    Linear(linear::Shared),
}

impl Request {
    fn permitted(&self, roster: &Roster, own: PublicKey, caller: PublicKey) -> bool {
        if !roster.enabled(caller) {
            return false;
        }
        if roster.full(caller) {
            return true;
        }
        if !roster.worker(caller) {
            return false;
        }
        let hub = roster.hub() == Some(own);
        match self {
            Self::Roster(_) | Self::Observe { .. } | Self::Catalogue { .. } | Self::CallBack => hub,
            Self::Hub { operation } => {
                hub && matches!(
                    &**operation,
                    Operation::Change { change: Change::Remove { key }, .. } if *key == caller
                )
            }
            Self::Library { packet } => roster.full(own) && roster.receives_library(caller) && packet.report_only(),
            // The source checks the caller, checkout, file and revision again before handing over any bytes.
            Self::PrivateFile { .. } => roster.full(own),
            _ => false,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Answer {
    EnvironmentStatus {
        result: Result<std::collections::BTreeMap<String, String>, String>,
    },
    Environment {
        result: Result<Box<lithium_protocol::environment::ProjectEnvironment>, String>,
    },
    PrivateFile {
        bytes: Option<lithium_protocol::Bytes>,
    },
    Hub {
        result: Result<super::hub::Outcome, String>,
    },
    Changed {
        revision: u64,
        catalogue: u64,
        presence: Snapshot,
        #[serde(default)]
        current: BTreeMap<PublicKey, u64>,
        #[serde(default)]
        confirm: u64,
    },
    CallBack,
    Managed {
        result: Result<Managed, String>,
    },
    Library {
        packet: Box<Packet>,
    },
    Catalogue {
        packet: Box<catalogue::Packet>,
    },
    Release {
        result: Result<ReleaseStatus, String>,
    },
    Roster(Box<Shared>),
    Linear(linear::Shared),
    /// The answer to a request of a `type` this daemon does not know.
    Unknown,
}

pub(super) enum ExchangeFailure {
    /// No address of it took the connection in time, or it answered nothing in time, or nothing that could be read.
    Unanswered,
    /// It closed the handshake, as a machine does that does not hold this one as a member, and as one of a Lithium from
    /// before the group does.
    NotTaken,
    /// The connection failed once it was made.
    Failed(io::Error),
}

struct Due {
    key: PublicKey,
    addresses: Vec<SocketAddr>,
    direct: Option<Selection>,
}

pub(super) struct Exchanges {
    /// One more each time the roster's entries change, which [`Machines::rewrite`] alone does.
    present: AtomicU64,
    /// The number of the roster each member was last given.
    given: Mutex<HashMap<PublicKey, u64>>,
    callbacks: Callbacks,
    asks: mpsc::UnboundedSender<Due>,
    asked: Mutex<Option<mpsc::UnboundedReceiver<Due>>>,
}

impl Default for Exchanges {
    fn default() -> Self {
        let (asks, asked) = mpsc::unbounded_channel();
        Self {
            present: AtomicU64::default(),
            given: Mutex::default(),
            callbacks: Callbacks::default(),
            asks,
            asked: Mutex::new(Some(asked)),
        }
    }
}

impl Exchanges {
    /// Must be called with the roster held for writing.
    pub(super) fn revise(&self) -> u64 {
        self.present.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Must be called with the roster held for writing, to be sure of it.
    pub(super) fn present(&self) -> u64 {
        self.present.load(Ordering::Relaxed)
    }

    fn give(&self, key: PublicKey, present: u64) {
        lock(&self.given).insert(key, present);
    }

    fn has_present(&self, key: &PublicKey) -> bool {
        lock(&self.given).get(key) == Some(&self.present())
    }
}

/// A member with only an outbound route can open a fresh connection on request.
/// Keep only the waiting sockets here. A lost reply can never replay an operation.
#[derive(Default)]
struct Callbacks {
    requested: tokio::sync::Notify,
    waiting: Mutex<Vec<Callback>>,
}

struct Callback {
    target: PublicKey,
    announced: bool,
    socket: oneshot::Sender<Connection>,
}

impl Callbacks {
    async fn request(&self, target: PublicKey) -> Result<Connection, ExchangeFailure> {
        let (socket, opened) = oneshot::channel();
        lock(&self.waiting).push(Callback { target, announced: false, socket });
        self.requested.notify_waiters();
        match tokio::time::timeout(LINKED_WITHIN, opened).await {
            Ok(Ok(connection)) => Ok(connection),
            _ => {
                lock(&self.waiting).retain(|call| !call.socket.is_closed());
                Err(ExchangeFailure::Unanswered)
            }
        }
    }

    async fn waiting(&self, peer: PublicKey) {
        loop {
            let changed = self.requested.notified();
            if let Some(call) = lock(&self.waiting).iter_mut().find(|call| call.target == peer && !call.announced) {
                call.announced = true;
                return;
            }
            changed.await;
        }
    }

    fn accept(&self, peer: PublicKey, connection: Connection) {
        let mut calls = lock(&self.waiting);
        if let Some(index) = calls.iter().position(|call| call.target == peer && call.announced) {
            let _ = calls.remove(index).socket.send(connection);
        }
    }
}

impl Machines {
    /// Each exchange runs on its own, so that a member away holds up none. Every exchange under way ends with the
    /// future.
    pub(crate) fn keep_exchanging(self: &Arc<Self>) -> impl Future<Output = ()> + Send + 'static {
        self.notify_members();
        let asked = lock(&self.exchanges.asked).take();
        let machines = self.clone();
        async move {
            let Some(mut asked) = asked else { return };
            let mut running = JoinSet::new();
            // New changes during a transfer require one more pass, never concurrent
            // scans of the same library for every intermediate state.
            let mut active = HashMap::<PublicKey, Option<Due>>::new();
            let start = |due: Due| {
                let machines = machines.clone();
                async move {
                    if let Some(selection) = due.direct {
                        machines.exchange_library(due.key, due.addresses, selection).await;
                    } else {
                        machines.exchange(due.key, due.addresses).await;
                    }
                    due.key
                }
            };
            let following = machines.follow_hub();
            tokio::pin!(following);
            let watching = machines.configuration.clone().watch_library(machines.clone());
            tokio::pin!(watching);
            loop {
                tokio::select! {
                    _=&mut watching => return,
                    _=&mut following => return,
                    due = asked.recv() => match due {
                        Some(due) => match active.entry(due.key) {
                            std::collections::hash_map::Entry::Vacant(slot) => {
                                slot.insert(None);
                                running.spawn(start(due));
                            }
                            std::collections::hash_map::Entry::Occupied(mut slot) => {slot.insert(Some(due));}
                        },
                        None => return,
                    },
                    Some(Ok(key)) = running.join_next() => {
                        if let Some(Some(due))=active.remove(&key) {
                            active.insert(key,None);
                            running.spawn(start(due));
                        }
                    }
                }
            }
        }
    }

    /// Force an exchange with the hub, or only send what has changed.
    pub(crate) fn exchange_with_hub(&self, force: bool) {
        self.queue_exchange(|_| force);
    }

    pub(super) fn exchange_with(&self, key: &PublicKey, force: bool) {
        self.queue_exchange(|hub| force && hub == key);
        // A peer may have a newer signed decision even when neither end can reach the hub.
        if force
            && let Ok(roster) = self.roster()
            && roster.hub() != Some(*key)
            && roster.enabled(*key)
            && let Some(member) = roster.of(key)
        {
            self.queue_member(*key, member.entry.dialed_at());
        }
    }

    fn hub_address(&self) -> Option<(PublicKey, Vec<SocketAddr>)> {
        let roster = self.roster().ok()?;
        let hub = roster.hub()?;
        let member = roster.of(&hub)?;
        // An unreachable or locally disabled hub still calls for the normal peer refresh.
        // A hub never follows itself.
        let local = member.here.as_ref()?;
        Some((hub, if local.off { Vec::new() } else { member.entry.dialed_at() }))
    }

    fn queue_exchange(&self, force: impl FnOnce(&PublicKey) -> bool) {
        let Some((key, addresses)) = self.hub_address() else { return };
        if force(&key) || !self.exchanges.has_present(&key) {
            self.queue_member(key, addresses);
        }
    }

    pub(crate) fn linear_changed(&self) {
        self.list.send(crate::thread::ListChange::LinearChanged);
        self.exchanges.revise();
        self.changed.send_replace(());
        self.exchange_with_hub(true);
    }

    pub(super) fn apply_data_permissions(&self, roster: &Roster, own: PublicKey) {
        let full = roster.hub().is_none() || roster.full(own);
        if self.linear.set_allowed(full) {
            self.list.send(crate::thread::ListChange::LinearChanged);
        }
        if roster.worker(own) {
            for key in roster.member_keys() {
                self.catalogue.forget(&self.directory, key);
            }
        }
    }

    // Membership must still hold when taking or copying the key, even for an exchange
    // started before a removal. No network operation holds the roster lock.
    fn linear_for(
        &self,
        member: &PublicKey,
        incoming: Option<linear::Shared>,
    ) -> Result<Option<linear::Shared>, String> {
        let _writing = lock(&self.writing);
        let roster = self.roster()?;
        let own = super::files::read_key(&self.directory).map_err(super::said)?.ok_or(NOT_A_MEMBER)?.public();
        if !roster.full(*member) || !roster.full(own) || !self.hub_contact(&roster, *member) {
            return Ok(None);
        }
        if let Some(shared) = incoming
            && self.linear.merge(shared)?
        {
            self.linear_changed();
        }
        self.linear.shared().map(Some)
    }

    pub(super) fn queue_member(&self, key: PublicKey, addresses: Vec<SocketAddr>) {
        if !addresses.is_empty() {
            let _ = self.exchanges.asks.send(Due { key, addresses, direct: None });
        }
    }

    pub(super) fn notify_members(&self) {
        if let Ok(roster) = self.roster() {
            for (entry, _) in roster.members().filter(|(_, l)| !l.off) {
                self.queue_member(entry.key, entry.dialed_at());
            }
        }
    }

    /// While the designated hub is unreachable, ask other members for the latest signed decision.
    /// A failed connection alone can never confer authority.
    async fn refresh_permissions(&self, previous: PublicKey, attempt: usize) {
        let Ok(roster) = self.roster() else { return };
        if roster.hub() != Some(previous) {
            return;
        }
        let peers: Vec<_> = roster
            .members()
            .filter(|(entry, local)| entry.key != previous && !local.off && !entry.dialed_at().is_empty())
            .collect();
        if peers.is_empty() {
            return;
        }
        // After the first pass, spread discovery across normal retries.
        let round = if attempt < peers.len() {
            attempt
        } else {
            let extra = attempt - peers.len();
            if !extra.is_multiple_of(15) {
                return;
            }
            extra / 15
        };
        let (peer, _) = peers[round % peers.len()];
        if let Ok(connection) = self.connect(&peer.key, peer.dialed_at()).await {
            connection.close().await;
        }
    }

    /// Even a controller with no listening address can learn about changes. Keep
    /// one subscription to the designated hub, never a mesh of idle work links.
    async fn follow_hub(self: &Arc<Self>) {
        let mut changed = self.follow();
        let mut failures = 0usize;
        let mut connected_once = false;
        let mut callbacks = JoinSet::new();
        loop {
            let Some((hub, addresses)) = self.hub_address() else {
                if changed.changed().await.is_err() {
                    return;
                }
                continue;
            };
            let following = async {
                let Ok(mut connection) = self.connect(&hub, addresses.clone()).await else {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_secs(3),
                        self.refresh_permissions(hub, failures),
                    )
                    .await;
                    failures = failures.saturating_add(1);
                    return;
                };
                failures = 0;
                let standing = StandingLink::new(self.clone(), hub);
                let mut confirmed = 0;
                let mut since = None;
                let mut seen = None;
                while let Ok(answer) = connection.ask(&Request::Observe { since, confirmed, callbacks: true }).await {
                    if let Answer::CallBack = answer {
                        while callbacks.try_join_next().is_some() {}
                        let machines = self.clone();
                        let addresses = addresses.clone();
                        callbacks.spawn(async move { machines.call_back(hub, addresses).await });
                        continue;
                    }
                    let Answer::Changed { revision, catalogue, presence, current, confirm } = answer else {
                        // The old hub can tell us about a move or our removal.
                        self.exchange_with(&hub, true);
                        break;
                    };
                    // An exchange can wake readers before it finishes. Withdraw owners
                    // that left before exposing any newly received summaries.
                    self.catalogue.withdraw(&current);
                    if since.is_none() && std::mem::replace(&mut connected_once, true) {
                        self.refresh_repositories(None);
                    }
                    if seen.as_ref() != Some(&presence) {
                        seen = Some(presence.clone());
                        standing.report(standing.confirm(), presence);
                    }
                    if since.is_none_or(|(before, _)| before != revision) {
                        self.exchange_with(&hub, true);
                    }
                    // A completed exchange covers the joining viewers even if both sides
                    // already held the same revision and no record crossed the link.
                    let ready = confirm > confirmed && self.catalogue_ready().await;
                    if (ready || since.is_none_or(|(_, last)| last != catalogue))
                        && self.share_catalogue(hub, &mut connection).await.is_err()
                    {
                        break;
                    }
                    if ready {
                        confirmed = confirm;
                    }
                    self.catalogue.reporting(hub, standing.confirm(), current);
                    since = Some((revision, catalogue));
                }
            };
            tokio::pin!(following);
            loop {
                tokio::select! {
                    _ = &mut following => {
                        if self.hub_address().is_some_and(|(key, _)| key == hub) {
                            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                        }
                        break;
                    }
                    result = changed.changed() => {
                        if result.is_err() {return;}
                        if self.hub_address().as_ref().is_none_or(|(key, at)| *key != hub || at != &addresses) { break; }
                    }
                }
            }
        }
    }

    async fn observe(
        &self,
        caller: PublicKey,
        since: Option<(u64, u64)>,
        confirmed: u64,
        standing: &StandingLink,
        sent: &mut Option<Snapshot>,
    ) -> Result<Answer, String> {
        let own = self.key()?.public();
        let serving = || self.roster().is_ok_and(|r| r.enabled(caller) && r.hub() == Some(own));
        if !serving() {
            return Ok(Answer::Unknown);
        }
        let link = standing.confirm();
        self.catalogue.observing(caller, link, confirmed);
        let mut changed = self.follow();
        let mut published = self.catalogue_publications();
        let wait = async {
            while Some((self.exchanges.present(), *published.borrow_and_update())) == since
                && standing.snapshot().as_ref() == sent.as_ref()
            {
                let change = tokio::select! {
                    change = changed.changed() => change,
                    change = published.changed() => change,
                };
                if change.is_err() || !serving() {
                    break;
                }
            }
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(30), wait).await;
        let ready = self.catalogue_ready().await;
        if !serving() {
            return Ok(Answer::Unknown);
        }
        let presence = standing.snapshot().unwrap_or_default();
        *sent = Some(presence.clone());
        let catalogue = *published.borrow();
        let (confirm, mut current) = self.catalogue.confirmed(link, ready.then_some(own));
        if !self.roster()?.full(caller) {
            current.retain(|owner, _| *owner == caller);
        }
        Ok(Answer::Changed { revision: self.exchanges.present(), catalogue, presence, current, confirm })
    }

    pub(super) async fn exchange(self: Arc<Self>, key: PublicKey, addresses: Vec<SocketAddr>) {
        let given = match self.connect(&key, addresses).await {
            Ok(mut connection) => {
                if !self.with_hub(key) {
                    connection.close().await;
                    return;
                }
                let given = self.give_roster(&key, &mut connection).await;
                if let Ok(library) = given
                    && self.with_hub(key)
                {
                    self.identify_link(key, &connection.stream);
                    if let Err(error) = self.share_catalogue(key, &mut connection).await {
                        eprintln!("lithiumd: could not synchronize the group catalogue: {error}");
                    }
                    if !library && !self.configuration.participating() {
                        self.configuration.peer_status().disabled(key);
                    } else if self.share_library(key, &mut connection, Selection::new()).await.is_err() {
                        self.configuration.peer_status().offline(key);
                    }
                }
                connection.close().await;
                given.map(|_| ())
            }
            Err(unasked) => Err(unasked),
        };
        if given.is_err() {
            self.configuration.peer_status().offline(key);
        }
        if let Err(ExchangeFailure::Failed(error)) = given {
            eprintln!("lithiumd: an exchange with another member of the group failed: {error}");
        }
    }

    pub(super) fn settings_target(&self, name: &str) -> Result<(PublicKey, Vec<SocketAddr>), String> {
        let roster = self.roster()?;
        let (entry, local) = roster.member(name).ok_or(NOT_A_MEMBER)?;
        if local.off {
            return Err("Switched off here".into());
        }
        let addresses = entry.dialed_at();
        if addresses.is_empty() {
            return Err("No address. Check “Can be reached by” there.".into());
        }
        Ok((entry.key, addresses))
    }

    /// A member yet to be given the present roster is given it first, over the same connection, so that it holds every
    /// member this daemon names in what it asks.
    pub(super) async fn ask(
        &self,
        key: &PublicKey,
        addresses: Vec<SocketAddr>,
        request: &Request,
    ) -> Result<Answer, ExchangeFailure> {
        let mut connection = self.connect(key, addresses).await?;
        let given = match !self.with_hub(*key) || self.exchanges.has_present(key) {
            true => Ok(()),
            false => self.give_roster(key, &mut connection).await.map(|_| ()),
        };
        let answered = match given {
            Ok(()) => connection.ask(request).await,
            Err(unasked) => Err(unasked),
        };
        connection.close().await;
        answered
    }

    async fn connect(&self, key: &PublicKey, addresses: Vec<SocketAddr>) -> Result<Connection, ExchangeFailure> {
        let own = self.key().map_err(|error| ExchangeFailure::Failed(io::Error::other(error)))?;
        let mut connection = Connection::open(&own, key, addresses).await.inspect_err(|error| {
            if matches!(error, ExchangeFailure::NotTaken) {
                self.unconfirmed_protocol(*key)
            }
        })?;
        let exchange = self.send_permissions(*key, &mut connection.stream, &mut connection.transport);
        let reviewed = tokio::time::timeout(LINKED_WITHIN, exchange)
            .await
            .map_err(|_| ExchangeFailure::Unanswered)?
            .map_err(ExchangeFailure::Failed)?;
        if !reviewed {
            return Err(ExchangeFailure::NotTaken);
        }
        Ok(connection)
    }

    /// Choose a connection before sending anything. After dispatch, even a timeout can mean success.
    pub(super) async fn ask_management(
        &self,
        own: PublicKey,
        peer: PublicKey,
        addresses: Vec<SocketAddr>,
        route: Route,
        action: Management,
    ) -> Result<Answer, ExchangeFailure> {
        let (mut connection, callback) = match self.connect(&peer, addresses).await {
            Ok(connection) => (connection, false),
            Err(ExchangeFailure::Unanswered) if own == route.hub => {
                (self.exchanges.callbacks.request(peer).await?, true)
            }
            Err(error) => return Err(error),
        };
        let roster = self.roster().map_err(|_| ExchangeFailure::Unanswered)?;
        route.check(&roster, own).map_err(|_| ExchangeFailure::NotTaken)?;
        let request = match action {
            Management::Release(action) if !callback && !route.relayed() => Request::Release { action },
            action => Request::Manage { route, action },
        };
        let answered = connection.ask(&request).await;
        connection.close().await;
        answered
    }

    /// The subscription stays available while a check or installation is in progress.
    /// This connection takes one management request, never a work link or a file transfer.
    async fn call_back(self: &Arc<Self>, hub: PublicKey, addresses: Vec<SocketAddr>) {
        let Ok(mut connection) = self.connect(&hub, addresses).await else { return };
        let request = async {
            send(&mut connection.stream, &mut connection.transport, &Request::CallBack).await?;
            receive::<Request>(&mut connection.stream, &mut connection.transport).await
        };
        let Ok(Ok(Some(Request::Manage { route, action }))) = tokio::time::timeout(ANSWERED_WITHIN, request).await
        else {
            return;
        };
        let result = self.receive_management(hub, route, action).await;
        let reply = Answer::Managed { result };
        let sending = send(&mut connection.stream, &mut connection.transport, &reply);
        let _ = tokio::time::timeout(ANSWERED_WITHIN, sending).await;
    }

    async fn give_roster(&self, key: &PublicKey, connection: &mut Connection) -> Result<bool, ExchangeFailure> {
        let roster = self.roster().map_err(|error| ExchangeFailure::Failed(io::Error::other(error)))?;
        let failed = |error: String| ExchangeFailure::Failed(io::Error::other(error));
        if let Answer::Roster(members) = connection.ask(&Request::Roster(Box::new(roster.told_to(key)))).await? {
            let remote = members.library;
            self.take(*key, *members).map_err(failed)?;
            // Membership can change during the exchange. Check again before sharing credentials.
            if self.with_hub(*key)
                && let Some(shared) = self.linear_for(key, None).map_err(failed)?
                && let Answer::Linear(other) = connection.ask(&Request::Linear(shared)).await?
            {
                self.linear_for(key, Some(other)).map_err(failed)?;
            }
            return Ok(remote);
        }
        Ok(false)
    }

    /// A handover waits for the replacement to acknowledge its copy on disk.
    pub(super) async fn sync_catalogue(&self, peer: PublicKey) -> Result<(), String> {
        let roster = self.roster()?;
        let member = roster.of(&peer).ok_or(NOT_A_MEMBER)?;
        if !self.with_hub(peer) {
            return Err("The catalogue needs a connected hub.".into());
        }
        let mut connection = self
            .connect(&peer, member.entry.dialed_at())
            .await
            .map_err(|_| "Cannot reach the replacement hub.".to_owned())?;
        let synced = self.share_catalogue(peer, &mut connection).await;
        connection.close().await;
        synced
    }

    async fn share_catalogue(&self, peer: PublicKey, connection: &mut Connection) -> Result<(), String> {
        let mut packet = self.catalogue_packet(peer, None)?;
        loop {
            let request = Request::Catalogue { packet: Box::new(packet) };
            let Ok(Answer::Catalogue { packet: reply }) = connection.ask(&request).await else {
                return Err("The other machine did not confirm the catalogue.".into());
            };
            let empty = reply.empty();
            packet = self.catalogue_packet(peer, Some(*reply))?;
            if empty && packet.empty() {
                return Ok(());
            }
        }
    }

    async fn exchange_library(self: &Arc<Self>, key: PublicKey, addresses: Vec<SocketAddr>, direct: Selection) {
        if !self.configuration.participating() {
            return;
        }
        if let Ok(mut connection) = self.connect(&key, addresses).await {
            let shared = self.share_library(key, &mut connection, direct).await;
            connection.close().await;
            if shared.is_ok() {
                return;
            }
        }
        self.configuration.peer_status().offline(key);
    }

    async fn share_library(
        self: &Arc<Self>,
        key: PublicKey,
        connection: &mut Connection,
        direct: Selection,
    ) -> Result<(), ExchangeFailure> {
        let mut incoming = None;
        loop {
            let mut packet = self.library_packet(key, incoming).await.map_err(|_| ExchangeFailure::Unanswered)?;
            packet.direct = direct.clone();
            let request = Request::Library { packet: Box::new(packet) };
            let Answer::Library { packet: mut reply } = connection.ask(&request).await? else {
                return Err(ExchangeFailure::Unanswered);
            };
            let Request::Library { packet } = request else { unreachable!() };
            if packet.complete(&reply) {
                let mut routes = std::mem::take(&mut reply.routes);
                self.library_packet(key, Some(*reply)).await.map_err(|_| ExchangeFailure::Unanswered)?;
                if !routes.is_empty()
                    && let Ok(roster) = self.roster()
                    && roster.hub() == Some(key)
                    && roster.enabled(key)
                {
                    for (entry, local) in roster.members() {
                        let Some(units) = routes.remove(&entry.key) else { continue };
                        let addresses = entry.dialed_at();
                        if !local.off && entry.key != key && !units.is_empty() && !addresses.is_empty() {
                            let due = Due { key: entry.key, addresses, direct: Some(units) };
                            let _ = self.exchanges.asks.send(due);
                        }
                    }
                }
                return Ok(());
            }
            incoming = Some(*reply);
        }
    }

    /// Holds that member as given the present roster only where it answered with that roster whole.
    pub(super) fn take(&self, key: PublicKey, members: Shared) -> Result<Roster, String> {
        let own = self.key()?.public();
        let taken = self.rewrite(|roster| roster.receive(members.clone(), own, key))?;
        if taken.roster.holds_exactly(&members) {
            self.exchanges.give(key, taken.present);
        }
        Ok(taken.roster)
    }

    /// `stream`'s first byte has been read. `None`, having sent nothing, unless the handshake proves the key of a
    /// member or of a machine removed.
    pub(super) async fn grouped(&self, stream: TcpStream) -> io::Result<Option<GroupConnection>> {
        let held = |roster: &Roster, caller: &PublicKey| roster.exchanges_with(*caller);
        let Some((mut stream, mut transport, caller)) = self.accept(GROUP, stream, held).await? else {
            return Ok(None);
        };
        if !self.receive_permissions(caller, &mut stream, &mut transport).await? {
            return Ok(None);
        }
        Ok(Some(GroupConnection { stream, transport, caller }))
    }

    pub(super) async fn serve_group(self: &Arc<Self>, grouped: GroupConnection) {
        let GroupConnection { mut stream, mut transport, caller } = grouped;
        let Ok(own) = self.key() else { return };
        let subscription = StandingLink::new(self.clone(), caller);
        let mut reported = None;
        let mut within = ANSWERED_WITHIN;
        loop {
            let request = match tokio::time::timeout(within, receive::<Request>(&mut stream, &mut transport)).await {
                Ok(Ok(Some(request))) => Some(request),
                Ok(Ok(None)) => None,
                Ok(Err(_)) | Err(_) => return,
            };
            if !self.roster().is_ok_and(|roster| match &request {
                Some(request) => request.permitted(&roster, own.public(), caller),
                None => roster.enabled(caller) && roster.full(caller),
            }) {
                return;
            }
            let answered = match request {
                Some(Request::Hub { operation }) => Ok(Answer::Hub { result: self.hub_operation(caller, *operation) }),
                Some(Request::Observe { since, confirmed, callbacks }) => {
                    // Only one request can be outstanding. Detect a closed subscription even while idle.
                    let mut byte = [0u8];
                    tokio::select! {
                        result = self.observe(caller,since,confirmed,&subscription,&mut reported) => result,
                        _ = self.exchanges.callbacks.waiting(caller), if callbacks => Ok(Answer::CallBack),
                        _ = stream.peek(&mut byte) => return,
                    }
                }
                Some(Request::CallBack) => {
                    self.exchanges.callbacks.accept(caller, Connection { stream, transport });
                    return;
                }
                Some(Request::Manage { route, action }) => {
                    Ok(Answer::Managed { result: self.receive_management(caller, route, action).await })
                }
                Some(Request::EnvironmentStatus { project, expected }) => {
                    Ok(Answer::EnvironmentStatus { result: self.shared_status(project, &expected).await })
                }
                Some(Request::Environment { project, action }) => {
                    Ok(Answer::Environment { result: self.environment(project, *action).await.map(Box::new) })
                }
                Some(Request::PrivateFile { request }) => {
                    Ok(Answer::PrivateFile { bytes: self.private_file(caller, *request).await.ok() })
                }
                Some(Request::Catalogue { packet }) => self
                    .catalogue_packet(caller, Some(*packet))
                    .map(|reply| Answer::Catalogue { packet: Box::new(reply) }),
                Some(Request::Library { packet }) => self
                    .library_packet(caller, Some(*packet))
                    .await
                    .map(|packet| Answer::Library { packet: Box::new(packet) }),
                Some(Request::Linear(shared)) => {
                    self.linear_for(&caller, Some(shared)).map(|answer| answer.map_or(Answer::Unknown, Answer::Linear))
                }
                Some(Request::Release { action }) => {
                    Ok(Answer::Release { result: self.recover_release(caller, action).await })
                }
                Some(Request::Roster(members)) => self.answer_roster(caller, *members).map(|roster| {
                    self.identify_link(caller, &stream);
                    Answer::Roster(Box::new(roster))
                }),
                None => Ok(Answer::Unknown),
            };
            let answer = match answered {
                Ok(answer) => answer,
                Err(error) => {
                    eprintln!("lithiumd: cannot keep what another member of the group sent: {error}");
                    return;
                }
            };
            within = if matches!(answer, Answer::Library { .. }) { LIBRARY_WITHIN } else { ANSWERED_WITHIN };
            if !matches!(tokio::time::timeout(within, send(&mut stream, &mut transport, &answer)).await, Ok(Ok(()))) {
                return;
            }
        }
    }

    fn answer_roster(&self, caller: PublicKey, members: Shared) -> Result<Shared, String> {
        let roster = self.take(caller, members)?;
        let mut answer = roster.told_to(&caller);
        if roster.worker(caller) {
            answer.library = roster.receives_library(caller);
        } else if roster.enabled(caller) && roster.full(caller) {
            answer.library = self.configuration.participating()
                || self.configuration.peer_status().participating(caller)
                || roster.members().any(|(entry, _)| entry.key != caller);
        }
        Ok(answer)
    }
}

struct Connection {
    stream: TcpStream,
    transport: snow::TransportState,
}

/// Asks in the name of the machine that holds `own`, without a daemon, and tells `key` nothing else.
pub(super) async fn ask_direct(
    own: &PrivateKey,
    key: &PublicKey,
    addresses: Vec<SocketAddr>,
    request: &Request,
) -> Result<Answer, ExchangeFailure> {
    let mut connection = Connection::open(own, key, addresses).await?;
    let handshake = async {
        use super::permissions::Permissions;
        send(&mut connection.stream, &mut connection.transport, &Permissions::default()).await?;
        receive::<Permissions>(&mut connection.stream, &mut connection.transport)
            .await?
            .ok_or(io::ErrorKind::InvalidData)?;
        send(&mut connection.stream, &mut connection.transport, &0u64).await
    };
    tokio::time::timeout(LINKED_WITHIN, handshake)
        .await
        .map_err(|_| ExchangeFailure::Unanswered)?
        .map_err(ExchangeFailure::Failed)?;
    let answer = connection.ask(request).await;
    connection.close().await;
    answer
}

impl Connection {
    async fn open(own: &PrivateKey, key: &PublicKey, addresses: Vec<SocketAddr>) -> Result<Self, ExchangeFailure> {
        for address in addresses {
            match tokio::time::timeout(LINKED_WITHIN, dial(GROUP, address, own, key)).await {
                Ok(Ok((stream, transport))) => return Ok(Self { stream, transport }),
                // The next address is the same machine.
                Ok(Err(Fault::NotAllowed)) => return Err(ExchangeFailure::NotTaken),
                Ok(Err(_)) | Err(_) => {}
            }
        }
        Err(ExchangeFailure::Unanswered)
    }

    async fn ask(&mut self, request: &Request) -> Result<Answer, ExchangeFailure> {
        let asked = async {
            send(&mut self.stream, &mut self.transport, request).await?;
            receive::<Answer>(&mut self.stream, &mut self.transport).await
        };
        // Checking can make two GitHub requests. Installing also downloads the archive.
        let within = match request {
            Request::Observe { .. } => std::time::Duration::from_secs(45),
            Request::Library { .. } => LIBRARY_WITHIN,
            Request::Release { action } => management::release_timeout(action),
            Request::Manage { action, .. } => action.within() + LINKED_WITHIN * 2,
            _ => ANSWERED_WITHIN,
        };
        match tokio::time::timeout(within, asked).await {
            Ok(Ok(Some(answer))) => Ok(answer),
            Ok(Ok(None)) | Err(_) => Err(ExchangeFailure::Unanswered),
            Ok(Err(error)) => Err(ExchangeFailure::Failed(error)),
        }
    }

    async fn close(mut self) {
        let _ = self.stream.shutdown().await;
    }
}

pub(super) struct GroupConnection {
    stream: TcpStream,
    transport: snow::TransportState,
    caller: PublicKey,
}

pub(super) async fn send(
    stream: &mut TcpStream,
    transport: &mut snow::TransportState,
    message: &impl Serialize,
) -> io::Result<()> {
    let bytes = encode(message);
    // JSON contains no raw zero. Prefix only nonfinal chunks so short messages keep their wire format.
    let mut rest = bytes.as_slice();
    while rest.len() > 65519 {
        let (chunk, tail) = rest.split_at(60000);
        let mut frame = Vec::with_capacity(chunk.len() + 1);
        frame.push(0);
        frame.extend_from_slice(chunk);
        noise::write_transport(stream, transport, &frame).await?;
        rest = tail;
    }
    noise::write_transport(stream, transport, rest).await
}

/// `None` where it is not a `T`, as a request of a later Lithium.
pub(super) async fn receive<T: for<'de> Deserialize<'de>>(
    stream: &mut TcpStream,
    transport: &mut snow::TransportState,
) -> io::Result<Option<T>> {
    let mut plain = Vec::new();
    loop {
        let next = noise::open(transport, &read_frame(stream, usize::from(u16::MAX)).await?)?;
        if plain.len() + next.len() > 32 * 1024 * 1024 {
            return Err(io::Error::other("Group message too large."));
        }
        if let Some(part) = next.strip_prefix(&[0]) {
            plain.extend_from_slice(part);
        } else {
            plain.extend(next);
            break;
        }
    }
    let text = std::str::from_utf8(&plain).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8 text"))?;
    Ok(decode(text).ok())
}
