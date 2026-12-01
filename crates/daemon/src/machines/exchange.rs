//! Exchanging rosters with the other members of the group, over a connection of their own, as the protocol crate's
//! `machines` documentation describes it under "Between members": the requests one member sends another and their
//! answers, the asking of a member, which this daemon's exchanges and its questions of agent links share, its side as
//! the caller of an exchange, and its side as the target of every request. A question of agent links goes to a member
//! that has yet to be given the present roster only after it, over the same connection, as an exchange gives it, so
//! that the member holds every machine the question names, and every one this daemon lists.
//!
//! When this daemon exchanges is fixed by events alone, and never by a timer, as polling would dial machines that have
//! nothing new. It exchanges with each member that is switched on here and can be dialed: with every one as the daemon
//! starts, and as the machines page opens or is refreshed; with each that has yet to be given its present roster, at
//! once whenever its roster's entries change; and with one that has yet to be, whenever a link comes to stand between
//! the two, either way. A member removed here is told once, at once, by the daemon that removed it, where it can be
//! dialed and was switched on, so that it lets go of the group, and told its own entry alone; any other learns of the
//! removal as it would of any change. Each time is one attempt, at the member's addresses in order until one answers,
//! as a link's are: one that fails is left to the next time, with no retry. A member running a Lithium before the
//! group closes the connection, as it does every kind it does not know, and so is never exchanged with, while its
//! links work as before.
//!
//! Which roster each member has been given is known in memory alone, by a number this daemon gives its roster, one
//! more each time its entries change: a member was given it where this daemon answered it with that roster, or took
//! from it an answer that was that roster whole. A daemon started again has given no member anything, which is why it
//! exchanges with every one as it starts.

use super::link::{Fault, LINKED_WITHIN, dial};
use super::noise::{self, PublicKey, read_frame};
use super::roster::{Entry, Roster};
use super::{Machines, lock};
use lithium_protocol::machines::{ANSWERED_WITHIN, GROUP};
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

/// What one member asks another, one JSON object to a transport message.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Request {
    /// The caller's roster whole, which the target takes, answering with its own.
    Roster { members: Vec<Entry> },
    /// The target's agent links, which it answers with.
    AgentLinks,
    /// Turns the target's agent link to the member whose key is `to` on or off, where it holds one, and asks for its
    /// agent links then.
    SetAgentLink { to: PublicKey, on: bool },
}

/// What a member answers a request with.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Answer {
    Roster {
        members: Vec<Entry>,
    },
    AgentLinks {
        links: Vec<KeptLink>,
    },
    /// A request of a `type` this daemon does not know.
    Unknown,
}

/// One agent link as it crosses between members: whether the agents of the machine that keeps it may start work on
/// the member whose key is `to`.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct KeptLink {
    pub to: PublicKey,
    pub on: bool,
}

/// Why a member gave no answer.
pub(super) enum Unasked {
    /// No address of it took the connection in time, or it answered nothing in time, or nothing that could be read.
    Unanswered,
    /// It closed the handshake, as a machine does that does not hold this one as a member, and as one of a Lithium
    /// before the group does, which knows no connection between members.
    NotTaken,
    /// The connection failed once it was made.
    Failed(io::Error),
}

/// A member to exchange with, at its addresses as they stood when it was asked for.
struct Due {
    key: PublicKey,
    addresses: Vec<SocketAddr>,
}

/// The number of the present roster, which member was given which, and where exchanges are asked for.
pub(super) struct Exchanges {
    /// One more each time the roster's entries change, which [`Machines::rewrite`] alone does.
    present: AtomicU64,
    /// The number of the roster each member was last given, by its key.
    given: Mutex<HashMap<PublicKey, u64>>,
    asks: mpsc::UnboundedSender<Due>,
    /// What the task that makes the exchanges takes them from, until it does.
    asked: Mutex<Option<mpsc::UnboundedReceiver<Due>>>,
}

impl Default for Exchanges {
    fn default() -> Self {
        let (asks, asked) = mpsc::unbounded_channel();
        Self { present: AtomicU64::default(), given: Mutex::default(), asks, asked: Mutex::new(Some(asked)) }
    }
}

impl Exchanges {
    /// Takes the roster's entries as changed, and returns the number of the roster now present. Called with the roster
    /// held for writing.
    pub(super) fn revise(&self) -> u64 {
        self.present.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// The number of the roster present. Called with the roster held for writing, to be sure of it.
    pub(super) fn present(&self) -> u64 {
        self.present.load(Ordering::Relaxed)
    }

    fn give(&self, key: PublicKey, present: u64) {
        lock(&self.given).insert(key, present);
    }

    /// Whether the member whose key is `key` has been given the present roster.
    fn has_present(&self, key: &PublicKey) -> bool {
        lock(&self.given).get(key) == Some(&self.present())
    }
}

impl Machines {
    /// Exchanges with every member, as the daemon starts, and then makes each exchange asked for, each on its own, so
    /// that a member away holds up none, for as long as the future runs, every exchange under way ending with it.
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

    /// Asks for an exchange with each member that is switched on here and can be dialed: every one, where `all`, or
    /// else each that has yet to be given the present roster.
    pub(super) fn exchange_with_all(&self, all: bool) {
        self.ask_exchanges(|_| true, all);
    }

    /// Asks for an exchange with the member whose key is `key`, if it is switched on here, can be dialed, and has yet
    /// to be given the present roster.
    pub(super) fn exchange_if_due(&self, key: &PublicKey) {
        self.ask_exchanges(|member| member == key, false);
    }

    /// Asks for one exchange with the machine whose key is `key`, just removed, at `addresses`, so that it learns of
    /// it.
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

    /// Exchanges rosters with the machine `due` names.
    async fn exchange(self: Arc<Self>, Due { key, addresses }: Due) {
        let given = match self.connect(&key, addresses).await {
            Ok(mut connection) => {
                let given = self.give_roster(&key, &mut connection).await;
                connection.close().await;
                given
            }
            Err(unasked) => Err(unasked),
        };
        if let Err(Unasked::Failed(error)) = given {
            eprintln!("lithiumd: an exchange with another member of the group failed: {error}");
        }
    }

    /// Asks the member whose key is `key` `request`, over a connection between members made at the first of
    /// `addresses` that takes it, and closes the connection once answered: its answer, or why there is none. Where the
    /// member has yet to be given the present roster, it is given it first, over the same connection, so that it holds
    /// every member this daemon names in what it asks, and answers of each.
    pub(super) async fn ask(
        &self,
        key: &PublicKey,
        addresses: Vec<SocketAddr>,
        request: &Request,
    ) -> Result<Answer, Unasked> {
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

    /// A connection between members to the one whose key is `key`, made at the first of `addresses` that takes it, one
    /// attempt each, within [`LINKED_WITHIN`] for each, or why there is none.
    async fn connect(&self, key: &PublicKey, addresses: Vec<SocketAddr>) -> Result<Connection, Unasked> {
        let own = self.key().map_err(|error| Unasked::Failed(io::Error::other(error)))?;
        for address in addresses {
            match tokio::time::timeout(LINKED_WITHIN, dial(GROUP, address, &own, key)).await {
                Ok(Ok((stream, transport))) => return Ok(Connection { stream, transport }),
                // The next address is the same machine.
                Ok(Err(Fault::NotAllowed)) => return Err(Unasked::NotTaken),
                Ok(Err(_)) | Err(_) => {}
            }
        }
        Err(Unasked::Unanswered)
    }

    /// Tells the member whose key is `key`, over `connection`, the group, as [`Roster::told_to`] says, and takes the
    /// roster it answers with.
    async fn give_roster(&self, key: &PublicKey, connection: &mut Connection) -> Result<(), Unasked> {
        let roster = self.roster().map_err(|error| Unasked::Failed(io::Error::other(error)))?;
        if let Answer::Roster { members } = connection.ask(&Request::Roster { members: roster.told_to(key) }).await?
            && let Err(error) = self.take(*key, members)
        {
            eprintln!("lithiumd: cannot keep what another member of the group answered: {error}");
        }
        Ok(())
    }

    /// Takes `members`, the roster the member whose key is `key` answered with, holding that member as given the
    /// present roster where that is what it answered, whole.
    fn take(&self, key: PublicKey, members: Vec<Entry>) -> Result<(), String> {
        let own = self.key()?.public();
        let taken = self.rewrite(|roster| {
            roster.merge(members.clone(), &own);
            Ok(())
        })?;
        if taken.roster.holds_exactly(&members) {
            self.exchanges.give(key, taken.present);
        }
        Ok(())
    }

    /// Answers a connection between members whose first byte has been read: the connection once its handshake proves
    /// the key of a member, or of a machine removed, with that key, or none, having sent nothing.
    pub(super) async fn grouped(&self, stream: TcpStream) -> io::Result<Option<Grouped>> {
        let held = |roster: &Roster, caller: &PublicKey| {
            roster.of(caller).is_some_and(|kept| kept.here.is_some() || kept.entry.removed)
        };
        let accepted = self.accept(GROUP, stream, held).await?;
        Ok(accepted.map(|(stream, transport, caller)| Grouped { stream, transport, caller }))
    }

    /// Answers each request the member sends over `grouped`, in order, until it closes the connection or sends
    /// nothing for [`ANSWERED_WITHIN`].
    pub(super) async fn serve_group(&self, grouped: Grouped) {
        let Grouped { mut stream, mut transport, caller } = grouped;
        loop {
            let request =
                match tokio::time::timeout(ANSWERED_WITHIN, heard::<Request>(&mut stream, &mut transport)).await {
                    Ok(Ok(Some(request))) => Some(request),
                    Ok(Ok(None)) => None,
                    Ok(Err(_)) | Err(_) => return,
                };
            let answered = match request {
                Some(Request::Roster { members }) => {
                    self.answer_roster(caller, members).map(|members| Some(Answer::Roster { members }))
                }
                Some(Request::AgentLinks) => self.answer_agent_links(caller, None),
                Some(Request::SetAgentLink { to, on }) => self.answer_agent_links(caller, Some((to, on))),
                None => Ok(Some(Answer::Unknown)),
            };
            let answer = match answered {
                Ok(Some(answer)) => answer,
                // Asked by a machine removed, which is told nothing of agent links.
                Ok(None) => return,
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

    /// Takes `members`, the roster of the member whose key is `caller`, and returns this daemon's as it then stands,
    /// holding the caller as given it; or, to a machine removed here, its own entry alone, taking nothing from it.
    fn answer_roster(&self, caller: PublicKey, members: Vec<Entry>) -> Result<Vec<Entry>, String> {
        let own = self.key()?.public();
        let roster = self.roster()?;
        if roster.of(&caller).is_some_and(|kept| kept.entry.removed) {
            return Ok(roster.told_to(&caller));
        }
        let taken = self.rewrite(|roster| {
            roster.merge(members, &own);
            Ok(())
        })?;
        if taken.roster.is_member(&caller) {
            self.exchanges.give(caller, taken.present);
        }
        Ok(taken.roster.entries())
    }
}

/// A connection this daemon made to another member, whose handshake has ended.
struct Connection {
    stream: TcpStream,
    transport: snow::TransportState,
}

impl Connection {
    /// The member's answer to `request`, within [`ANSWERED_WITHIN`], or why there is none.
    async fn ask(&mut self, request: &Request) -> Result<Answer, Unasked> {
        let asked = async {
            send(&mut self.stream, &mut self.transport, request).await?;
            heard::<Answer>(&mut self.stream, &mut self.transport).await
        };
        match tokio::time::timeout(ANSWERED_WITHIN, asked).await {
            Ok(Ok(Some(answer))) => Ok(answer),
            Ok(Ok(None)) | Err(_) => Err(Unasked::Unanswered),
            Ok(Err(error)) => Err(Unasked::Failed(error)),
        }
    }

    async fn close(mut self) {
        let _ = self.stream.shutdown().await;
    }
}

/// A connection between members whose handshake has ended, and the key of the member that made it.
pub(super) struct Grouped {
    stream: TcpStream,
    transport: snow::TransportState,
    caller: PublicKey,
}

/// Sends `message` as one transport message.
async fn send(
    stream: &mut TcpStream,
    transport: &mut snow::TransportState,
    message: &impl Serialize,
) -> io::Result<()> {
    noise::write_transport(stream, transport, &encode(message)).await
}

/// The next transport message, read as a `T`, or `None` where it is not one, as a request of a later Lithium.
async fn heard<T: for<'de> Deserialize<'de>>(
    stream: &mut TcpStream,
    transport: &mut snow::TransportState,
) -> io::Result<Option<T>> {
    let plain = noise::open(transport, &read_frame(stream, usize::from(u16::MAX)).await?)?;
    let text = std::str::from_utf8(&plain).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8 text"))?;
    Ok(decode(text).ok())
}
