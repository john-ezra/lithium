//! Nothing that passes over a link is kept or logged.

use super::noise::{self, PrivateKey, PublicKey, read_frame, read_handshake, remote, write_handshake};
use super::presence::Snapshot;
use super::roster::Roster;
use super::{HANDSHAKE_WITHIN, Machines, files, lock, since_epoch};
use lithium_protocol::machines::{HANDSHAKE_FRAME, LINK, LINK_PAYLOAD, MachinesAnswer, QUIET_FOR, SILENT_FOR};
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

/// For each address, from dialing to the end of the handshake.
pub(super) const LINKED_WITHIN: Duration = Duration::from_secs(10);

const CLOSED_AGAIN_AFTER: Duration = Duration::from_secs(1);

/// Bytes of a link's connection that may wait between the link and the daemon serving it.
const BETWEEN: usize = 64 * 1024;

pub(crate) struct Channel {
    stream: TcpStream,
    transport: snow::TransportState,
    /// For a link this daemon made: ends it, whoever carries it, as the machine it is to is switched off.
    cut: Option<oneshot::Receiver<()>>,
    standing: StandingLink,
    format: LinkFormat,
}

impl Channel {
    pub(crate) fn member_id(&self) -> lithium_protocol::MemberId {
        self.standing.key.member_id()
    }
}

enum LinkFormat {
    Calling(PublicKey),
    Answering { revision: u64 },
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
        Some(lock(&self.machines.seen).snapshot(&roster))
    }

    fn heard(&self, id: u64, report: &[u8]) -> io::Result<()> {
        let snapshot = serde_json::from_slice(report)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid group availability report"))?;
        self.report(id, snapshot);
        Ok(())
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
pub(crate) struct NoLink(Why);

enum Why {
    AwaitingReview,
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
    Denied,
    /// The group can tell us about a member before it tells that member about us.
    Joining,
    /// Took longer than [`LINKED_WITHIN`].
    Silent,
}

impl NoLink {
    /// Whether asking again gives none either until the user changes something. A machine that only did not answer may
    /// answer later.
    pub(crate) fn lasting(&self) -> bool {
        match &self.0 {
            Why::AwaitingReview => false,
            Why::Unmade(_) => true,
            Why::Tried { tried, .. } => {
                tried.iter().any(|(_, fault)| matches!(fault, Fault::NotAllowed | Fault::Denied))
            }
        }
    }

    pub(super) fn for_user(&self) -> MachinesAnswer {
        let reason = self.says(true);
        if self.lasting() { MachinesAnswer::Refused { reason } } else { MachinesAnswer::Unreachable { reason } }
    }

    /// With nothing of where the machine is.
    pub(crate) fn for_agent(&self) -> String {
        self.says(false)
    }

    fn says(&self, placed: bool) -> String {
        match &self.0 {
            Why::AwaitingReview => "Waiting for the hub to confirm group permissions.".into(),
            Why::Unmade(why) => why.clone(),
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
                format!(
                    "{name}{at} declined the connection. Check group membership and update Lithium on both machines."
                )
            }
            Self::Denied => {
                format!("{name} declined access. Only a full member of a reviewed group can open a work link.")
            }
            Self::Silent => format!("{name} did not answer{at} within ten seconds"),
        }
    }
}

impl Machines {
    /// The link ends, wherever it has got to, once the member is switched off or removed.
    pub(crate) async fn link(self: &Arc<Self>, name: &str) -> Result<Channel, NoLink> {
        let unmade = |why| NoLink(Why::Unmade(why));
        let unknown = || {
            unmade(format!("this machine's group has no machine named {name}: pair with it first, with lithium pair"))
        };
        let (key, addresses, cut, joining) = {
            // Held as the switch holds it, so that a link is either refused or among those the switch ends.
            let _writing = lock(&self.writing);
            let roster = self.roster().map_err(unmade)?;
            let Some((entry, local)) = roster.member(name) else {
                return Err(unknown());
            };
            if local.off {
                return Err(unmade(format!(
                    "{name} is switched off on this machine, so nothing here links to it and no agent here works \
                     there: the user switches it on from the machines page, or with lithium pair --switch-on"
                )));
            }
            // A daemon reconnects to delegated tasks on startup. Keep those tasks pending
            // while an upgrade or a conflict suspends work. Group sync still runs.
            if !roster.reviewed() {
                return Err(NoLink(Why::AwaitingReview));
            }
            let addresses = entry.dialed_at();
            if addresses.is_empty() {
                return Err(unmade(format!(
                    "{name} cannot be dialed: the group knows nowhere it listens for other machines. It can still \
                     link to this machine, and can be dialed once it listens somewhere"
                )));
            }
            let (ends, cut) = oneshot::channel();
            let mut held = lock(&self.held);
            held.retain(|(_, ends)| !ends.is_closed());
            held.push((entry.key, ends));
            let joining = local.last_connected.is_none_or(|last| last < entry.joining);
            (entry.key, addresses, cut, joining)
        };
        let own = self.key().map_err(unmade)?;
        let none = |tried| NoLink(Why::Tried { name: name.to_owned(), tried });
        let mut tried = Vec::new();
        for address in addresses {
            let attempt = || async {
                tokio::time::timeout(LINKED_WITHIN, self.dial_link(address, &own, &key))
                    .await
                    .unwrap_or(Err(Fault::Silent))
            };
            let mut dialed = attempt().await;
            if !joining && matches!(dialed, Err(Fault::NotAllowed)) {
                // A daemon ending as it is dialed closes the handshake as one that does not hold this machine does;
                // a moment later it has stopped listening, or is back.
                tokio::time::sleep(CLOSED_AGAIN_AFTER).await;
                dialed = attempt().await;
            }
            match dialed {
                Ok((stream, transport, format)) => {
                    self.dialed.through(name, || format!("linked to {name} again"));
                    let standing = StandingLink::new(self.clone(), key);
                    standing.confirm();
                    return Ok(Channel { stream, transport, cut: Some(cut), standing, format });
                }
                Err(Fault::NotAllowed) => {
                    // The next address is the same machine.
                    tried = vec![(address, if joining { Fault::Joining } else { Fault::NotAllowed })];
                    break;
                }
                Err(fault) => tried.push((address, fault)),
            }
        }
        // The dial, or a sync beside it, can be what tells this machine that it has left the group, and how the dial
        // then failed depends on which came first.
        match self.roster() {
            Ok(roster) if !roster.is_member(&key) => return Err(unknown()),
            Ok(roster) if !roster.reviewed() => return Err(NoLink(Why::AwaitingReview)),
            _ => {}
        }
        let none = none(tried);
        self.dialed.failed(name, none.says(true));
        Err(none)
    }

    /// `stream`'s first byte has been read. `None`, having sent nothing, unless the handshake proves the key of a
    /// member or of a machine removed, which is told of its removal and given no link.
    pub(super) async fn linked(self: &Arc<Self>, stream: TcpStream) -> io::Result<Option<(Channel, PublicKey)>> {
        // The caller asks for the roster as soon as we answer. Watch for changes from before that request.
        let revision = self.exchanges.present();
        let Some((mut stream, mut transport, caller)) =
            self.accept(LINK, stream, |roster, key| roster.exchanges_with(*key)).await?
        else {
            return Ok(None);
        };
        let allowed = self.receive_permissions(caller, &mut stream, &mut transport).await?
            && self.roster().is_ok_and(|r| r.enabled(caller) && r.full(caller));
        super::exchange::send(&mut stream, &mut transport, &allowed).await?;
        if !allowed {
            return Ok(None);
        }
        let standing = StandingLink::new(self.clone(), caller);
        let format = LinkFormat::Answering { revision };
        Ok(Some((Channel { stream, transport, cut: None, standing, format }, caller)))
    }

    async fn dial_link(
        &self,
        address: SocketAddr,
        own: &PrivateKey,
        key: &PublicKey,
    ) -> Result<(TcpStream, snow::TransportState, LinkFormat), Fault> {
        let (mut stream, mut transport) = dial(LINK, address, own, key).await.inspect_err(|fault| {
            if matches!(fault, Fault::NotAllowed) {
                self.unconfirmed_protocol(*key);
            }
        })?;
        let reviewed = self.send_permissions(*key, &mut stream, &mut transport).await.map_err(Fault::Failed)?;
        if super::exchange::receive::<bool>(&mut stream, &mut transport).await.map_err(Fault::Failed)? != Some(true)
            || !reviewed
            || !self.roster().is_ok_and(|r| r.full(own.public()))
        {
            return Err(Fault::Denied);
        }
        Ok((stream, transport, LinkFormat::Calling(*key)))
    }

    /// `None`, having sent nothing, unless `takes`, given the roster, takes the caller's key.
    pub(super) async fn accept(
        &self,
        first: u8,
        mut stream: TcpStream,
        takes: impl FnOnce(&Roster, &PublicKey) -> bool,
    ) -> io::Result<Option<(TcpStream, snow::TransportState, PublicKey)>> {
        let from = stream.peer_addr()?.ip().to_string();
        let refused = |why: &str| self.answered.failed(&from, format!("refused a connection from {from}: {why}"));
        let Some(own) = files::read_key(&self.directory)? else {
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
        if !takes(&self.roster().map_err(io::Error::other)?, &caller) {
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

    pub(super) fn serve_link(
        self: &Arc<Self>,
        channel: Channel,
        caller: PublicKey,
        serve: &mpsc::UnboundedSender<DuplexStream>,
    ) {
        // Forget may have run during the handshake. Register under the same lock so either
        // this check refuses the link or the removal finds it among the links to end.
        let _writing = lock(&self.writing);
        if !self.roster().is_ok_and(|roster| roster.enabled(caller) && roster.full(caller)) {
            return;
        }
        let (here, served) = tokio::io::duplex(BETWEEN);
        if serve.send(served).is_err() {
            return;
        }
        let (reader, writer) = tokio::io::split(here);
        let carrying = tokio::spawn(async move {
            match carry(channel, reader, writer).await {
                Err(error) if !matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) => {
                    eprintln!("lithiumd: a link from another machine failed: {error}");
                }
                _ => {}
            }
        });
        let mut links = lock(&self.links);
        links.retain(|(_, link)| !link.is_finished());
        links.push((caller, carrying));
    }

    /// Ends also each link it is still making.
    pub(super) fn cut_links(&self, key: PublicKey) {
        // Dropped, each ends the link that holds its other half.
        lock(&self.held).retain(|(to, _)| *to != key);
    }

    pub(super) fn end_links(&self, key: PublicKey) {
        lock(&self.links).retain(|(caller, link)| {
            let kept = *caller != key;
            if !kept {
                link.abort();
            }
            kept
        });
    }
}

/// A machine that closes the handshake has not taken this one, as one of whose group this is not a member does, and as
/// one of an earlier Lithium that knows no such connection does.
pub(super) async fn dial(
    first: u8,
    address: SocketAddr,
    own: &PrivateKey,
    target: &PublicKey,
) -> Result<(TcpStream, snow::TransportState), Fault> {
    let mut stream = TcpStream::connect(address).await.map_err(Fault::Unreached)?;
    let mut handshake = noise::known_handshake(first, own, Some(target)).map_err(Fault::Failed)?;
    let second = noise::first_reply(&mut stream, first, &mut handshake)
        .await
        .map_err(Fault::Failed)?
        .ok_or(Fault::NotAllowed)?;
    read_handshake(&mut handshake, &second).map_err(Fault::Failed)?;
    let transport = handshake.into_transport_mode().map_err(|error| Fault::Failed(noise::failed(error)))?;
    Ok((stream, transport))
}

/// Carries until both ways have ended, either fails, the other machine falls silent, or, for a link this daemon made,
/// that machine is switched off or removed.
pub(crate) async fn carry(
    channel: Channel,
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let Channel { stream, transport, cut, standing, format } = channel;
    let mut announced = match format {
        LinkFormat::Answering { revision } => Some(revision),
        _ => None,
    };
    // Each way takes it only to seal or open a message, never across a wait.
    let transport = Mutex::new(transport);
    let (mut from, mut to) = stream.into_split();
    let sending = async {
        let mut changes = standing.machines.follow();
        while standing.id.get().is_none() {
            changes.changed().await.expect("the link holds the sender");
        }
        changes.mark_changed();
        let mut sent = None;
        let mut plain = vec![0; LINK_PAYLOAD];
        let mut idle = tokio::time::Instant::now() + QUIET_FOR;
        loop {
            let length = tokio::select! {
                read = reader.read(&mut plain[1..]) => {
                    let read = read?;
                    if read == 0 {
                        let _ = to.shutdown().await;
                        return Ok(());
                    }
                    plain[0] = 0;
                    read + 1
                }
                _ = changes.changed() => {
                    let Some(snapshot) = standing.snapshot() else { continue };
                    // A caller may have no listening address. Let the caller fetch changes through the
                    // authenticated roster exchange, even when the set of live links stays the same.
                    let current = standing.machines.exchanges.present();
                    let refresh = announced.is_some_and(|revision| revision != current);
                    if refresh {
                        announced = Some(current);
                    } else if sent.as_ref() == Some(&snapshot) {
                        continue;
                    }
                    let message = snapshot.message();
                    sent = Some(snapshot);
                    plain[0] = if refresh { 2 } else { 1 };
                    plain[1..=message.len()].copy_from_slice(&message);
                    message.len() + 1
                }
                _ = tokio::time::sleep_until(idle) => 0,
            };
            let sealed = noise::seal(&mut lock(&transport), &plain[..length])?;
            noise::write_frame(&mut to, &sealed).await?;
            idle = tokio::time::Instant::now() + QUIET_FOR;
        }
    };
    let receiving = async {
        loop {
            let within = if standing.id.get().is_some() { SILENT_FOR } else { HANDSHAKE_WITHIN };
            let frame = match tokio::time::timeout(within, read_frame(&mut from, usize::from(u16::MAX))).await {
                Ok(Err(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    if standing.id.get().is_none() {
                        return Err(io::ErrorKind::ConnectionReset.into());
                    }
                    let _ = writer.shutdown().await;
                    return Ok::<_, io::Error>(());
                }
                Ok(frame) => frame?,
                Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "the other machine fell silent")),
            };
            let plain = noise::open(&mut lock(&transport), &frame)?;
            let id = standing.confirm();
            let data = match plain.as_slice() {
                [] => continue,
                [0, data @ ..] => data,
                [kind @ (1 | 2), report @ ..] => {
                    standing.heard(id, report)?;
                    if *kind == 2
                        && let LinkFormat::Calling(peer) = format
                    {
                        standing.machines.exchange_with(&peer, true);
                    }
                    continue;
                }
                _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "unknown link message")),
            };
            writer.write_all(data).await?;
            writer.flush().await?;
        }
    };
    let carried = async { tokio::try_join!(sending, receiving).map(|_| ()) };
    match cut {
        Some(cut) => tokio::select! {
            carried = carried => carried,
            _ = cut => Ok(()),
        },
        None => carried.await,
    }
}
