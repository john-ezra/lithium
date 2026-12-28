//! Nothing that passes over a link is kept or logged.

use super::noise::{self, PrivateKey, PublicKey, read_frame, read_handshake, remote, write_handshake};
use super::presence::Snapshot;
use super::roster::Roster;
use super::{Machines, lock, since_epoch};
use lithium_protocol::machines::{HANDSHAKE_FRAME, LINK_PAYLOAD, MachinesAnswer, QUIET_FOR, SILENT_FOR};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::Poll;
use std::time::{Duration, SystemTime};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;

/// For each address, from dialing to the end of the handshake.
pub(super) const LINKED_WITHIN: Duration = Duration::from_secs(10);

/// RFC 8305 connection attempt delay before racing the next address.
const HAPPY_EYEBALLS_DELAY: Duration = Duration::from_millis(150);

pub(crate) struct Channel {
    pub(crate) stream: DuplexStream,
    pub(super) key: PublicKey,
}

impl Channel {
    pub(crate) fn member_id(&self) -> lithium_protocol::MemberId {
        self.key.member_id()
    }
}

/// Each authenticated link owns its observations for exactly as long as it is carried.
pub(super) struct StandingLink {
    machines: Arc<Machines>,
    key: PublicKey,
    id: OnceLock<u64>,
}

impl StandingLink {
    pub(super) fn new(machines: Arc<Machines>, key: PublicKey) -> Self {
        Self { machines, key, id: OnceLock::new() }
    }

    // Only the receiving half confirms an incoming link. The first IK message alone can be replayed.
    pub(super) fn confirm(&self) -> u64 {
        if let Some(id) = self.id.get() {
            return *id;
        }
        // A hub subscription and a work link can arrive together. Both must see the
        // first connection's timestamp before either advertises the member as online.
        let mut seen = lock(&self.machines.seen);
        let (id, first) = seen.open(self.key);
        self.id.set(id).expect("a link has one receiver");
        if first && let Err(error) = self.machines.connected(self.key) {
            eprintln!("lithiumd: cannot keep when another machine last connected: {error}");
        }
        drop(seen);
        self.machines.changed.send_replace(());
        self.machines.exchange_with(&self.key, first);
        id
    }

    pub(super) fn snapshot(&self) -> Option<Snapshot> {
        let roster = self.machines.roster().ok()?;
        if !roster.full(self.key) {
            return Some(Snapshot::default());
        }
        let mut snapshot = lock(&self.machines.seen).snapshot(&roster);
        snapshot.pairing_requests = self.machines.requests(roster.group_id());
        Some(snapshot)
    }

    pub(super) fn report(&self, id: u64, snapshot: Snapshot) {
        lock(&self.machines.seen).heard(id, snapshot);
        self.machines.changed.send_replace(());
    }
}

impl Drop for StandingLink {
    fn drop(&mut self) {
        if let Some(id) = self.id.get() {
            self.machines.catalogue.disconnected(self.key, *id);
            let departed = lock(&self.machines.seen).close(*id);
            if let Some(peer) = departed {
                self.machines.library_disconnected(peer);
            }
            self.machines.changed.send_replace(());
        }
    }
}

/// So that a machine tried again and again for the same reason is written of once, and once more as it comes through.
#[derive(Default)]
pub(super) struct Failures(Mutex<HashMap<String, String>>);

impl Failures {
    pub(super) fn failed(&self, with: &str, said: String) {
        let mut last = lock(&self.0);
        if last.get(with) != Some(&said) {
            eprintln!("lithiumd: {said}");
            last.insert(with.to_owned(), said);
        }
    }

    pub(super) fn through(&self, with: &str, said: impl FnOnce() -> String) {
        if lock(&self.0).remove(with).is_some() {
            eprintln!("lithiumd: {}", said());
        }
    }
}

/// Keeps what went wrong apart from where it was tried: the user, who gave Lithium the machine's addresses, is told
/// both, and an agent, whose every word goes on to its provider, only what went wrong by the machine's name. Nothing
/// else reads the addresses out of it.
pub(crate) struct NoLink(pub(super) Why);

pub(super) enum Why {
    Waiting(String),
    Declined(String),
    /// Its words say nothing of where a machine is.
    Unmade(String),
    /// One address that refused this machine, alone, or each that did not answer.
    Tried {
        name: String,
        tried: Vec<(SocketAddr, Fault)>,
    },
}

pub(super) enum Fault {
    Unreached(io::Error),
    Failed(io::Error),
    /// As a machine does that does not allow this one.
    NotAllowed,
    /// The group can tell us about a member before it tells that member about us.
    Joining,
    /// Took longer than [`LINKED_WITHIN`].
    Silent,
}

impl NoLink {
    /// A refusal before the handshake is also what a peer running an older
    /// link format sends. Do not abandon a saved delegation during an upgrade.
    pub(crate) fn lasting(&self) -> bool {
        matches!(self.0, Why::Unmade(_))
    }

    pub(super) fn for_user(&self) -> MachinesAnswer {
        let reason = self.says(true);
        let refused = match &self.0 {
            Why::Unmade(_) | Why::Declined(_) => true,
            Why::Waiting(_) => false,
            Why::Tried { tried, .. } => tried.iter().any(|(_, fault)| matches!(fault, Fault::NotAllowed)),
        };
        if refused { MachinesAnswer::Refused { reason } } else { MachinesAnswer::Unreachable { reason } }
    }

    /// With nothing of where the machine is.
    pub(crate) fn for_agent(&self) -> String {
        self.says(false)
    }

    pub(super) fn says(&self, placed: bool) -> String {
        match &self.0 {
            Why::Unmade(why) | Why::Waiting(why) | Why::Declined(why) => why.clone(),
            Why::Tried { name, tried } => {
                let mut said: Vec<String> =
                    tried.iter().map(|(address, fault)| fault.says(name, placed.then_some(*address))).collect();
                if !placed {
                    // Without their addresses, two that failed alike say the same.
                    said.dedup();
                }
                said.join("; ")
            }
        }
    }
}

impl Fault {
    fn says(&self, name: &str, at: Option<SocketAddr>) -> String {
        let place = at.map(|address| format!(" at {address}"));
        let at = place.as_deref().unwrap_or_default();
        match self {
            Self::Unreached(error) => format!("{name} cannot be reached{at}: {error}"),
            Self::Failed(error) => format!("linking with {name} failed: {error}"),
            Self::Joining => {
                format!("{name}{at} has not accepted the first connection yet. The group may still be syncing.")
            }
            Self::NotAllowed => {
                let at = place.as_deref().unwrap_or(" in its place");
                format!(
                    "{name} refused the connection{at}. Check that both machines are in the same group, enabled and \
                     running compatible versions of Lithium."
                )
            }
            Self::Silent => format!("{name} did not answer{at} within ten seconds"),
        }
    }
}

impl Machines {
    /// `None`, having sent nothing, unless `takes`, given the roster, takes the caller's key.
    pub(super) async fn accept(
        &self,
        first: u8,
        mut stream: TcpStream,
        takes: impl FnOnce(&Roster, &PublicKey) -> bool,
    ) -> io::Result<Option<(TcpStream, snow::TransportState, PublicKey)>> {
        let from = stream.peer_addr()?.ip().to_string();
        let refused = |why: &str| self.answered.failed(&from, format!("refused a connection from {from}: {why}"));
        let Some((own, _)) = self.load_key()? else {
            refused("this machine has no key, as one never paired has none");
            return Ok(None);
        };
        let mut handshake = noise::known_handshake(first, &own, None)?;
        let frame = read_frame(&mut stream, HANDSHAKE_FRAME).await?;
        if read_handshake(&mut handshake, &frame).is_err() {
            refused("its handshake was not made for this machine's key");
            return Ok(None);
        }
        let caller = remote(&handshake)?;
        if !takes(&*self.roster().map_err(io::Error::other)?, &caller) {
            refused("its key is not a member's of this machine's group");
            return Ok(None);
        }
        write_handshake(&mut stream, &mut handshake).await?;
        let transport = handshake.into_transport_mode().map_err(noise::failed)?;
        self.answered.through(&from, || format!("took a connection from {from} again"));
        Ok(Some((stream, transport, caller)))
    }

    /// Keeps nothing for a machine no longer a member.
    fn connected(&self, key: PublicKey) -> Result<(), String> {
        self.rewrite(|roster| {
            if let Some(local) = roster.local_mut(&key) {
                local.last_connected = Some(since_epoch(SystemTime::now()));
            }
            Ok(())
        })
        .map(|_| ())
    }
}

pub(super) fn dedup_addresses(addresses: Vec<SocketAddr>) -> VecDeque<SocketAddr> {
    let mut unique = VecDeque::with_capacity(addresses.len());
    for address in addresses {
        if !unique.contains(&address) {
            unique.push_back(address);
        }
    }
    unique
}

type ConnectFuture = Pin<Box<dyn Future<Output = (tokio::time::Instant, Result<TcpStream, Fault>)> + Send>>;

fn start_connect(address: SocketAddr) -> (SocketAddr, ConnectFuture) {
    let started = tokio::time::Instant::now();
    let future = Box::pin(async move {
        let outcome = match tokio::time::timeout(LINKED_WITHIN, TcpStream::connect(address)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                Ok(stream)
            }
            Ok(Err(error)) => Err(Fault::Unreached(error)),
            Err(_) => Err(Fault::Silent),
        };
        (started, outcome)
    });
    (address, future)
}

async fn next_connect(
    attempts: &mut Vec<(SocketAddr, ConnectFuture)>,
) -> Option<(SocketAddr, tokio::time::Instant, Result<TcpStream, Fault>)> {
    std::future::poll_fn(|cx| {
        for index in 0..attempts.len() {
            if let Poll::Ready((started, outcome)) = attempts[index].1.as_mut().poll(cx) {
                let (address, _) = attempts.remove(index);
                return Poll::Ready(Some((address, started, outcome)));
            }
        }
        if attempts.is_empty() { Poll::Ready(None) } else { Poll::Pending }
    })
    .await
}

/// Races only TCP connections with RFC 8305 staggering so losing sockets send zero protocol bytes.
/// Any still-connecting addresses are pushed back to `remaining` for fallback if the winner's handshake fails.
pub(super) async fn connect_any(
    remaining: &mut VecDeque<SocketAddr>,
    tried: &mut Vec<(SocketAddr, Fault)>,
) -> Option<(SocketAddr, TcpStream, tokio::time::Instant)> {
    let mut attempts = Vec::new();
    let first = remaining.pop_front()?;
    attempts.push(start_connect(first));
    let mut stagger = Box::pin(tokio::time::sleep(HAPPY_EYEBALLS_DELAY));
    loop {
        if attempts.is_empty() {
            let next = remaining.pop_front()?;
            attempts.push(start_connect(next));
            stagger.as_mut().reset(tokio::time::Instant::now() + HAPPY_EYEBALLS_DELAY);
        }
        tokio::select! {
            biased;
            Some((address, started, outcome)) = next_connect(&mut attempts) => match outcome {
                Ok(stream) => {
                    // Drop every losing connect future before returning, keeping those addresses for fallback.
                    remaining.extend(attempts.into_iter().map(|(pending, _)| pending));
                    return Some((address, stream, started));
                }
                Err(fault) => {
                    tried.push((address, fault));
                    if let Some(next) = remaining.pop_front() {
                        attempts.push(start_connect(next));
                        stagger.as_mut().reset(tokio::time::Instant::now() + HAPPY_EYEBALLS_DELAY);
                    }
                }
            },
            () = &mut stagger, if !remaining.is_empty() => {
                if let Some(next) = remaining.pop_front() {
                    attempts.push(start_connect(next));
                    stagger.as_mut().reset(tokio::time::Instant::now() + HAPPY_EYEBALLS_DELAY);
                }
            }
        }
    }
}

/// Runs the Noise IK handshake over an already-connected TCP stream.
pub(super) async fn handshake_dial(
    first: u8,
    mut stream: TcpStream,
    own: &PrivateKey,
    target: &PublicKey,
) -> Result<(TcpStream, snow::TransportState), Fault> {
    let mut handshake = noise::known_handshake(first, own, Some(target)).map_err(Fault::Failed)?;
    let second = noise::first_reply(&mut stream, first, &mut handshake)
        .await
        .map_err(Fault::Failed)?
        .ok_or(Fault::NotAllowed)?;
    read_handshake(&mut handshake, &second).map_err(Fault::Failed)?;
    let transport = handshake.into_transport_mode().map_err(|error| Fault::Failed(noise::failed(error)))?;
    Ok((stream, transport))
}

/// A machine that closes the handshake has not taken this one, as one of whose group this is not a member does, and as
/// one of an earlier Lithium that knows no such connection does.
pub(super) async fn dial(
    first: u8,
    address: SocketAddr,
    own: &PrivateKey,
    target: &PublicKey,
) -> Result<(TcpStream, snow::TransportState), Fault> {
    let stream = TcpStream::connect(address).await.map_err(Fault::Unreached)?;
    let _ = stream.set_nodelay(true);
    handshake_dial(first, stream, own, target).await
}

/// A local client owns only its stream. Closing the client leaves the work connection open.
pub(crate) async fn carry(
    channel: Channel,
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let (mut from, mut to) = tokio::io::split(channel.stream);
    let sending = async {
        tokio::io::copy(&mut reader, &mut to).await?;
        to.shutdown().await
    };
    let receiving = async {
        tokio::io::copy(&mut from, &mut writer).await?;
        writer.shutdown().await
    };
    tokio::try_join!(sending, receiving).map(|_| ())
}

/// Once either direction fails, every user of the connection must reconnect. A quiet
/// connection still needs to notice a sleeping peer before the next request.
pub(super) async fn transport(
    stream: TcpStream,
    transport: snow::TransportState,
    wire: DuplexStream,
) -> io::Result<()> {
    let transport = Mutex::new(transport);
    let (mut from, mut to) = stream.into_split();
    let (mut reader, mut writer) = tokio::io::split(wire);
    let sending = async {
        let mut plain = vec![0; LINK_PAYLOAD];
        loop {
            let length = match tokio::time::timeout(QUIET_FOR, reader.read(&mut plain)).await {
                Ok(Ok(0)) => return Ok(()),
                Ok(n) => n?,
                Err(_) => 0,
            };
            let sealed = noise::seal(&mut lock(&transport), &plain[..length])?;
            tokio::time::timeout(SILENT_FOR, noise::write_frame(&mut to, &sealed)).await??;
        }
    };
    let receiving = async {
        loop {
            let frame = tokio::time::timeout(SILENT_FOR, read_frame(&mut from, usize::from(u16::MAX))).await??;
            let plain = noise::open(&mut lock(&transport), &frame)?;
            writer.write_all(&plain).await?;
        }
    };
    tokio::select! {
        result = sending => result,
        result = receiving => result,
    }
}
