//! Exchanges are started by events alone, never by a timer, since polling would dial machines that have nothing new.
//! Each is one attempt, at the member's addresses in order until one answers; one that fails is left to the next time.
//! Which roster each member was given is known in memory alone, so a daemon started again exchanges with every member.

use super::configuration::{Have, Receipt, Update, peers::Packet};
use super::link::{Fault, LINKED_WITHIN, dial};
use super::noise::{self, PublicKey, read_frame};
use super::roster::{Roster, Shared};
use super::{Machines, NOT_A_MEMBER, lock};
use crate::linear;
use lithium_protocol::machines::{ANSWERED_WITHIN, GROUP, MachineKind, ReleaseAction, ReleaseStatus};
use lithium_protocol::{decode, encode};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

/// One JSON object per request. Large copies span multiple authenticated frames.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Request {
    Library {
        packet: Box<Packet>,
    },
    Configuration {
        have: Have,
    },
    Deliver {
        update: Update,
    },
    Received {
        receipt: Receipt,
    },
    Startup {
        enabled: Option<bool>,
    },
    Release {
        action: ReleaseAction,
    },
    /// The target takes it, answering with its own.
    Roster(Shared),
    Linear(linear::Shared),
    /// The target's own, where the caller is a member. Answered with the target's roster once set or refused, which
    /// says its kind as it then stands.
    SetKind {
        kind: MachineKind,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Answer {
    Library {
        packet: Box<Packet>,
    },
    Configuration {
        have: Have,
        update: Option<Update>,
    },
    Received {
        receipt: Receipt,
    },
    Startup {
        result: Result<bool, String>,
        uses_linger: bool,
        managed: bool,
    },
    Release {
        result: Result<ReleaseStatus, String>,
    },
    Roster(Shared),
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
}

pub(super) struct Exchanges {
    /// One more each time the roster's entries change, which [`Machines::rewrite`] alone does.
    present: AtomicU64,
    /// The number of the roster each member was last given.
    given: Mutex<HashMap<PublicKey, u64>>,
    asks: mpsc::UnboundedSender<Due>,
    asked: Mutex<Option<mpsc::UnboundedReceiver<Due>>>,
}

impl Default for Exchanges {
    fn default() -> Self {
        let (asks, asked) = mpsc::unbounded_channel();
        Self { present: AtomicU64::default(), given: Mutex::default(), asks, asked: Mutex::new(Some(asked)) }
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

impl Machines {
    /// Each exchange runs on its own, so that a member away holds up none. Every exchange under way ends with the
    /// future.
    pub(crate) fn keep_exchanging(self: &Arc<Self>) -> impl Future<Output = ()> + Send + 'static {
        self.exchange_with_all(true);
        let asked = lock(&self.exchanges.asked).take();
        let machines = self.clone();
        async move {
            let Some(mut asked) = asked else { return };
            let mut running = JoinSet::new();
            let watching = machines.clone().watch_configuration();
            tokio::pin!(watching);
            loop {
                tokio::select! {
                    _=&mut watching => return,
                    due = asked.recv() => match due {
                        Some(due) => drop(running.spawn(machines.clone().exchange(due.key,due.addresses))),
                        None => return,
                    },
                    Some(_) = running.join_next() => {}
                }
            }
        }
    }

    /// Every member where `all`, or else each that has yet to be given the present roster.
    pub(crate) fn exchange_with_all(&self, all: bool) {
        self.ask_exchanges(|_| all);
    }

    pub(super) fn exchange_with(&self, key: &PublicKey, force: bool) {
        self.ask_exchanges(|member| force && member == key);
    }

    pub(crate) fn linear_changed(&self) {
        self.list.send(crate::thread::ListChange::LinearChanged);
        self.exchange_with_all(true);
    }

    // Membership must still hold when taking or copying the key, even for an exchange
    // started before a removal. No network operation holds the roster lock.
    fn linear_for(
        &self,
        member: &PublicKey,
        incoming: Option<linear::Shared>,
    ) -> Result<Option<linear::Shared>, String> {
        let _writing = lock(&self.writing);
        if self.roster()?.of(member).and_then(|kept| kept.here.as_ref()).is_none_or(|local| local.off) {
            return Ok(None);
        }
        if let Some(shared) = incoming
            && self.linear.merge(shared)?
        {
            self.linear_changed();
        }
        self.linear.shared().map(Some)
    }

    /// So that it learns of its removal.
    pub(super) fn tell_removed(&self, key: PublicKey, addresses: Vec<SocketAddr>) {
        if !addresses.is_empty() {
            let _ = self.exchanges.asks.send(Due { key, addresses });
        }
    }

    fn ask_exchanges(&self, force: impl Fn(&PublicKey) -> bool) {
        let Ok(roster) = self.roster() else { return };
        let present = self.exchanges.present();
        let given = lock(&self.exchanges.given).clone();
        for (entry, local) in roster.members() {
            let due = force(&entry.key) || given.get(&entry.key) != Some(&present);
            let addresses = entry.dialed_at();
            if due && !local.off && !addresses.is_empty() {
                let _ = self.exchanges.asks.send(Due { key: entry.key, addresses });
            }
        }
    }

    pub(super) async fn exchange(self: Arc<Self>, key: PublicKey, addresses: Vec<SocketAddr>) {
        let given = match self.connect(&key, addresses).await {
            Ok(mut connection) => {
                let given = self.give_roster(&key, &mut connection).await;
                if let Ok((remote, library)) = given {
                    self.identify_link(key, &connection.stream);
                    if !library && !self.configuration.participating() {
                        self.configuration.peer_status.disabled(key);
                    } else if self.share_library(key, &mut connection).await.is_err() {
                        self.configuration.peer_status.offline(key);
                    }
                    if (remote || self.configuration.exchanges_with(key))
                        && self.share_configuration(key, &mut connection).await.is_err()
                    {
                        self.configuration.report(key, Receipt::Unavailable);
                    }
                }
                connection.close().await;
                given.map(|_| ())
            }
            Err(unasked) => Err(unasked),
        };
        if given.is_err() {
            self.configuration.peer_status.offline(key);
        }
        if given.is_err() && self.configuration.exchanges_with(key) {
            self.configuration.report(key, Receipt::Unavailable);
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
        let given = match self.exchanges.has_present(key) {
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
        for address in addresses {
            match tokio::time::timeout(LINKED_WITHIN, dial(GROUP, address, &own, key)).await {
                Ok(Ok((stream, transport))) => return Ok(Connection { stream, transport }),
                // The next address is the same machine.
                Ok(Err(Fault::NotAllowed)) => return Err(ExchangeFailure::NotTaken),
                Ok(Err(_)) | Err(_) => {}
            }
        }
        Err(ExchangeFailure::Unanswered)
    }

    async fn give_roster(&self, key: &PublicKey, connection: &mut Connection) -> Result<(bool, bool), ExchangeFailure> {
        let roster = self.roster().map_err(|error| ExchangeFailure::Failed(io::Error::other(error)))?;
        let failed = |error: String| ExchangeFailure::Failed(io::Error::other(error));
        if let Answer::Roster(members) = connection.ask(&Request::Roster(roster.told_to(key))).await? {
            let remote = (members.configuration, members.library);
            self.take(*key, members).map_err(failed)?;
            // Removed machines can still exchange removal notices. Only send credentials once
            // both sides have exchanged membership, including any removal of this machine.
            if let Some(shared) = self.linear_for(key, None).map_err(failed)?
                && let Answer::Linear(other) = connection.ask(&Request::Linear(shared)).await?
            {
                self.linear_for(key, Some(other)).map_err(failed)?;
            }
            return Ok(remote);
        }
        Ok((false, false))
    }

    async fn share_library(
        self: &Arc<Self>,
        key: PublicKey,
        connection: &mut Connection,
    ) -> Result<(), ExchangeFailure> {
        let mut incoming = None;
        loop {
            let packet = self.library_packet(key, incoming).await.map_err(|_| ExchangeFailure::Unanswered)?;
            let request = Request::Library { packet: Box::new(packet) };
            let Answer::Library { packet: reply } = connection.ask(&request).await? else {
                return Err(ExchangeFailure::Unanswered);
            };
            let Request::Library { packet } = request else { unreachable!() };
            if packet.complete(&reply) {
                self.library_packet(key, Some(*reply)).await.map_err(|_| ExchangeFailure::Unanswered)?;
                return Ok(());
            }
            incoming = Some(*reply);
        }
    }

    // Either end can be the source. Exchange fingerprints before sending any files, even when only
    // the recipient can dial. An older daemon answers Unknown and never sees a bundle.
    async fn share_configuration(
        self: &Arc<Self>,
        key: PublicKey,
        connection: &mut Connection,
    ) -> Result<(), ExchangeFailure> {
        let failed = |error: String| ExchangeFailure::Failed(io::Error::other(error));
        let have = self.have(key).await.map_err(failed)?;
        let answer = connection.ask(&Request::Configuration { have }).await?;
        if matches!(answer, Answer::Unknown) {
            self.configuration.report(key, Receipt::Unsupported);
        }
        if let Answer::Configuration { have, update } = answer {
            if let Some(update) = update {
                let receipt = self.receive_configuration(key, update).await;
                connection.ask(&Request::Received { receipt }).await?;
            } else if let Some(update) = self.offer(key, have).await.map_err(failed)?
                && let Answer::Received { receipt } = connection.ask(&Request::Deliver { update }).await?
            {
                self.configuration.report(key, receipt);
            }
        }
        Ok(())
    }

    /// Holds that member as given the present roster only where it answered with that roster whole.
    pub(super) fn take(&self, key: PublicKey, members: Shared) -> Result<Roster, String> {
        let own = self.key()?.public();
        let taken = self.rewrite(|roster| roster.merge(members.clone(), &own, key))?;
        if taken.roster.holds_exactly(&members) {
            self.exchanges.give(key, taken.present);
        }
        Ok(taken.roster)
    }

    /// `stream`'s first byte has been read. `None`, having sent nothing, unless the handshake proves the key of a
    /// member or of a machine removed.
    pub(super) async fn grouped(&self, stream: TcpStream) -> io::Result<Option<GroupConnection>> {
        let held = |roster: &Roster, caller: &PublicKey| {
            roster.of(caller).is_some_and(|kept| kept.here.is_some() || kept.entry.removed)
        };
        let accepted = self.accept(GROUP, stream, held).await?;
        Ok(accepted.map(|(stream, transport, caller)| GroupConnection { stream, transport, caller }))
    }

    pub(super) async fn serve_group(self: &Arc<Self>, grouped: GroupConnection) {
        let GroupConnection { mut stream, mut transport, caller } = grouped;
        let mut within = ANSWERED_WITHIN;
        loop {
            let request = match tokio::time::timeout(within, receive::<Request>(&mut stream, &mut transport)).await {
                Ok(Ok(Some(request))) => Some(request),
                Ok(Ok(None)) => None,
                Ok(Err(_)) | Err(_) => return,
            };
            if matches!(request, Some(Request::Release { .. } | Request::Startup { .. } | Request::SetKind { .. })) {
                let allowed = self.roster().is_ok_and(|roster| {
                    roster.of(&caller).and_then(|kept| kept.here.as_ref()).is_some_and(|local| !local.off)
                });
                if !allowed {
                    return;
                }
            }
            let answered = match request {
                Some(Request::Library { packet }) => self
                    .library_packet(caller, Some(*packet))
                    .await
                    .map(|packet| Answer::Library { packet: Box::new(packet) }),
                Some(Request::Configuration { have }) => {
                    let Ok(local) = self.have(caller).await else { return };
                    self.offer(caller, have).await.map(|update| Answer::Configuration { have: local, update })
                }
                Some(Request::Deliver { update }) => {
                    Ok(Answer::Received { receipt: self.receive_configuration(caller, update).await })
                }
                Some(Request::Received { receipt }) => {
                    self.configuration.report(caller, receipt);
                    Ok(Answer::Received { receipt })
                }
                Some(Request::Linear(shared)) => {
                    self.linear_for(&caller, Some(shared)).map(|answer| answer.map_or(Answer::Unknown, Answer::Linear))
                }
                Some(Request::Release { action }) => Ok(Answer::Release { result: self.handle_release(action).await }),
                Some(Request::Startup { enabled }) => Ok(self.own_startup(enabled).await),
                Some(Request::SetKind { kind }) => {
                    if let Err(error) = self.set_own_kind(kind).await {
                        eprintln!("lithiumd: cannot take the kind another member requested: {error}");
                    }
                    self.roster().map(|roster| Answer::Roster(roster.told_to(&caller)))
                }
                Some(Request::Roster(members)) => self.answer_roster(caller, members).map(|roster| {
                    self.identify_link(caller, &stream);
                    Answer::Roster(roster)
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
            within = if matches!(answer, Answer::Configuration { .. } | Answer::Library { .. }) {
                std::time::Duration::from_secs(180)
            } else {
                ANSWERED_WITHIN
            };
            if !matches!(tokio::time::timeout(within, send(&mut stream, &mut transport, &answer)).await, Ok(Ok(()))) {
                return;
            }
        }
    }

    /// To a machine removed here, answers its own entry alone and takes nothing from it.
    fn answer_roster(&self, caller: PublicKey, members: Shared) -> Result<Shared, String> {
        let roster = self.take(caller, members)?;
        let mut answer = roster.told_to(&caller);
        if roster.of(&caller).and_then(|m| m.here.as_ref()).is_some_and(|l| !l.off) {
            answer.library = self.configuration.participating();
            answer.configuration = self.configuration.exchanges_with(caller);
        }
        Ok(answer)
    }
}

struct Connection {
    stream: TcpStream,
    transport: snow::TransportState,
}

impl Connection {
    async fn ask(&mut self, request: &Request) -> Result<Answer, ExchangeFailure> {
        let asked = async {
            send(&mut self.stream, &mut self.transport, request).await?;
            receive::<Answer>(&mut self.stream, &mut self.transport).await
        };
        // Checking can make two GitHub requests. Installing also downloads the archive.
        let within = match request {
            Request::Library { .. } | Request::Configuration { .. } | Request::Deliver { .. } => {
                std::time::Duration::from_secs(180)
            }
            Request::Release { action: ReleaseAction::Install { .. } } => std::time::Duration::from_secs(600),
            Request::Release { action: ReleaseAction::Check } => std::time::Duration::from_secs(90),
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

async fn send(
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
async fn receive<T: for<'de> Deserialize<'de>>(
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
