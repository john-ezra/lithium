//! Exchanges are started by events alone, never by a timer, since polling would dial machines that have nothing new.
//! Each is one attempt, at the member's addresses in order until one answers; one that fails is left to the next time.
//! Which roster each member was given is known in memory alone, so a daemon started again exchanges with every member.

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

/// One JSON object to a transport message.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Request {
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
            loop {
                tokio::select! {
                    due = asked.recv() => match due {
                        Some(due) => drop(running.spawn(machines.clone().exchange(due))),
                        None => return,
                    },
                    Some(_) = running.join_next() => {}
                }
            }
        }
    }

    /// Every member where `all`, or else each that has yet to be given the present roster.
    pub(crate) fn exchange_with_all(&self, all: bool) {
        self.ask_exchanges(|_| true, all);
    }

    pub(super) fn exchange_with(&self, key: &PublicKey, force: bool) {
        self.ask_exchanges(|member| member == key, force);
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

    fn ask_exchanges(&self, which: impl Fn(&PublicKey) -> bool, all: bool) {
        let Ok(roster) = self.roster() else { return };
        let present = self.exchanges.present();
        let given = lock(&self.exchanges.given).clone();
        for (entry, local) in roster.members() {
            let due = which(&entry.key) && (all || given.get(&entry.key) != Some(&present));
            let addresses = entry.dialed_at();
            if due && !local.off && !addresses.is_empty() {
                let _ = self.exchanges.asks.send(Due { key: entry.key, addresses });
            }
        }
    }

    async fn exchange(self: Arc<Self>, Due { key, addresses }: Due) {
        let given = match self.connect(&key, addresses).await {
            Ok(mut connection) => {
                let given = self.give_roster(&key, &mut connection).await;
                if given.is_ok() {
                    self.identify_link(key, &connection.stream);
                }
                connection.close().await;
                given
            }
            Err(unasked) => Err(unasked),
        };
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
        if entry.kind() == MachineKind::Controller {
            return Err("Manage this controller on the machine itself".into());
        }
        Ok((entry.key, entry.dialed_at()))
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
            false => self.give_roster(key, &mut connection).await,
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

    async fn give_roster(&self, key: &PublicKey, connection: &mut Connection) -> Result<(), ExchangeFailure> {
        let roster = self.roster().map_err(|error| ExchangeFailure::Failed(io::Error::other(error)))?;
        let failed = |error: String| ExchangeFailure::Failed(io::Error::other(error));
        if let Answer::Roster(members) = connection.ask(&Request::Roster(roster.told_to(key))).await? {
            self.take(*key, members).map_err(failed)?;
            // Removed machines can still exchange removal notices. Only send credentials once
            // both sides have exchanged membership, including any removal of this machine.
            if let Some(shared) = self.linear_for(key, None).map_err(failed)?
                && let Answer::Linear(other) = connection.ask(&Request::Linear(shared)).await?
            {
                self.linear_for(key, Some(other)).map_err(failed)?;
            }
        }
        Ok(())
    }

    /// Holds that member as given the present roster only where it answered with that roster whole.
    pub(super) fn take(&self, key: PublicKey, members: Shared) -> Result<(), String> {
        let own = self.key()?.public();
        let taken = self.rewrite(|roster| {
            if roster.is_member(&key) {
                roster.merge(members.clone(), &own);
            }
            Ok(())
        })?;
        if taken.roster.holds_exactly(&members) {
            self.exchanges.give(key, taken.present);
        }
        Ok(())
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
        loop {
            let request =
                match tokio::time::timeout(ANSWERED_WITHIN, receive::<Request>(&mut stream, &mut transport)).await {
                    Ok(Ok(Some(request))) => Some(request),
                    Ok(Ok(None)) => None,
                    Ok(Err(_)) | Err(_) => return,
                };
            if matches!(request, Some(Request::Release { .. } | Request::Startup { .. })) {
                let allowed = self.roster().is_ok_and(|roster| {
                    roster.of(&caller).and_then(|kept| kept.here.as_ref()).is_some_and(|local| !local.off)
                });
                if !allowed {
                    return;
                }
            }
            let answered = match request {
                Some(Request::Linear(shared)) => {
                    self.linear_for(&caller, Some(shared)).map(|answer| answer.map_or(Answer::Unknown, Answer::Linear))
                }
                Some(Request::Release { action }) => Ok(Answer::Release { result: self.handle_release(action).await }),
                Some(Request::Startup { enabled }) => Ok(self.own_startup(enabled).await),
                Some(Request::SetKind { kind }) => {
                    if self.roster().is_ok_and(|roster| roster.is_member(&caller)) {
                        self.answer_kind(GroupConnection { stream, transport, caller }, kind);
                    }
                    return;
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
            if send(&mut stream, &mut transport, &answer).await.is_err() {
                return;
            }
        }
    }

    /// Becoming a controller ends the listener the connection came in by, and with it every connection that listener
    /// has not handed on, so this one is handed to a task of its own, which answers once the kind is set or refused.
    /// A controller dials no other controller, so the answer may be all the caller ever hears of it.
    fn answer_kind(self: &Arc<Self>, grouped: GroupConnection, kind: MachineKind) {
        let GroupConnection { mut stream, mut transport, caller } = grouped;
        let machines = self.clone();
        tokio::spawn(async move {
            if let Err(error) = machines.set_own_kind(kind).await {
                eprintln!("lithiumd: cannot take the kind another member of the group asked for: {error}");
            }
            if let Ok(roster) = machines.roster() {
                let _ = send(&mut stream, &mut transport, &Answer::Roster(roster.told_to(&caller))).await;
            }
            let _ = stream.shutdown().await;
        });
    }

    /// To a machine removed here, answers its own entry alone and takes nothing from it.
    fn answer_roster(&self, caller: PublicKey, members: Shared) -> Result<Shared, String> {
        let own = self.key()?.public();
        let taken = self.rewrite(|roster| {
            if roster.is_member(&caller) {
                roster.merge(members, &own);
            }
            Ok(())
        })?;
        if taken.roster.is_member(&caller) {
            self.exchanges.give(caller, taken.present);
        }
        Ok(taken.roster.told_to(&caller))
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
    noise::write_transport(stream, transport, &encode(message)).await
}

/// `None` where it is not a `T`, as a request of a later Lithium.
async fn receive<T: for<'de> Deserialize<'de>>(
    stream: &mut TcpStream,
    transport: &mut snow::TransportState,
) -> io::Result<Option<T>> {
    let plain = noise::open(transport, &read_frame(stream, usize::from(u16::MAX)).await?)?;
    let text = std::str::from_utf8(&plain).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8 text"))?;
    Ok(decode(text).ok())
}
