//! Links, as the protocol crate's `machines` documentation describes them: the link this daemon makes for a client of
//! its own to a member, unless that member is switched off here or cannot be dialed, each of which ends as the member
//! is switched off or removed, the links members make to this one, whether a link stands now between each member and
//! this machine, either way, and when one last came to, which is kept with the member, and the carrying of a
//! connection's bytes over either. Each link that comes to stand is a time to exchange rosters with its member, where
//! this daemon has yet to give it its present roster. Nothing that passes over a link is kept or logged.

use super::noise::{self, PrivateKey, PublicKey, read_frame, read_handshake, remote, write_handshake};
use super::roster::Roster;
use super::{Machines, files, lock, since_epoch};
use lithium_protocol::machines::{HANDSHAKE_FRAME, LINK, LINK_PAYLOAD, MachinesAnswer, QUIET_FOR, SILENT_FOR};
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

/// How long this daemon gives each address of a machine it links to, or exchanges with, from dialing to the end of the
/// handshake.
pub(super) const LINKED_WITHIN: Duration = Duration::from_secs(10);

/// How long this daemon waits to dial again a machine that closed the handshake, before taking it that the machine does
/// not hold this one.
const CLOSED_AGAIN_AFTER: Duration = Duration::from_secs(1);

/// How many bytes of a link's connection may wait between the link and the daemon serving it.
const BETWEEN: usize = 64 * 1024;

/// A link whose handshake has ended.
pub(crate) struct Channel {
    stream: TcpStream,
    transport: snow::TransportState,
    /// For a link this daemon made: what ends it, whoever carries it, as the machine it is to is switched off.
    cut: Option<oneshot::Receiver<()>>,
    /// For a link this daemon made: the link counted as standing, for as long as it is carried.
    standing: Option<Standing>,
}

/// A member a link stands with now, either way.
pub(super) struct Seen {
    key: PublicKey,
    /// How many stand.
    links: usize,
}

/// A link between a member and this machine, either way, counted among those that stand for as long as this lasts.
pub(super) struct Standing {
    machines: Arc<Machines>,
    key: PublicKey,
}

impl Standing {
    /// Counts a link come to stand with the member whose key is `key`, and, where none stood, keeps the time and tells
    /// of it; and exchanges rosters with that member where it has yet to be given this daemon's present one. The link
    /// stands whether or not the time could be kept.
    fn begin(machines: Arc<Machines>, key: PublicKey) -> Self {
        let first = {
            let mut seen = lock(&machines.seen);
            match seen.iter_mut().find(|seen| seen.key == key) {
                Some(seen) => {
                    seen.links += 1;
                    false
                }
                None => {
                    seen.push(Seen { key, links: 1 });
                    true
                }
            }
        };
        if first {
            if let Err(error) = machines.connected(key) {
                eprintln!("lithiumd: cannot keep when another machine last connected: {error}");
            }
            machines.changed.send_replace(());
        }
        machines.exchange_if_due(&key);
        Self { machines, key }
    }
}

impl Drop for Standing {
    fn drop(&mut self) {
        let last = {
            let mut seen = lock(&self.machines.seen);
            let machines = seen.len();
            seen.retain_mut(|seen| {
                seen.links -= usize::from(seen.key == self.key);
                seen.links > 0
            });
            seen.len() < machines
        };
        if last {
            self.machines.changed.send_replace(());
        }
    }
}

/// What the log last said of each machine whose link failed, by its name or the address it came from, so that one
/// tried again and again for the same reason is written of once, and once more as it comes through.
#[derive(Default)]
pub(super) struct Failures(Mutex<HashMap<String, String>>);

impl Failures {
    /// Writes `said` of `with`, unless it is what was last written of it.
    pub(super) fn failed(&self, with: &str, said: String) {
        let mut last = lock(&self.0);
        if last.get(with) != Some(&said) {
            eprintln!("lithiumd: {said}");
            last.insert(with.to_owned(), said);
        }
    }

    /// Writes what `said` gives, where a failure was last written of `with`, which has come through.
    pub(super) fn through(&self, with: &str, said: impl FnOnce() -> String) {
        if lock(&self.0).remove(with).is_some() {
            eprintln!("lithiumd: {}", said());
        }
    }
}

/// Why a machine gave no link. It keeps what went wrong apart from where it was tried, since the two have different
/// readers: the user, who gave Lithium the machine's addresses, is told both, and an agent, whose every word goes on to
/// its provider, is told what went wrong by the machine's name alone. Nothing else reads the addresses out of it.
pub(crate) struct NoLink(Why);

enum Why {
    /// This machine makes none, for a reason whose words say nothing of where a machine is.
    Unmade(String),
    /// The machine `name` gave none at the addresses `tried`: one that refused this machine, alone, or each that did
    /// not answer.
    Tried { name: String, tried: Vec<(SocketAddr, Fault)> },
}

/// What went wrong at one address of a machine.
pub(super) enum Fault {
    /// Nothing there took the connection.
    Unreached(io::Error),
    /// The handshake failed.
    Failed(io::Error),
    /// What answered there closed the handshake, as a machine does that does not allow this one.
    NotAllowed,
    /// It took longer than [`LINKED_WITHIN`].
    Silent,
}

impl NoLink {
    /// Whether asking again gives none either, until the user changes something: this machine makes none, or that
    /// one refused it. A machine that only did not answer may answer later.
    pub(crate) fn lasting(&self) -> bool {
        match &self.0 {
            Why::Unmade(_) => true,
            Why::Tried { tried, .. } => tried.iter().any(|(_, fault)| matches!(fault, Fault::NotAllowed)),
        }
    }

    /// What the user is told: what went wrong, and where.
    pub(super) fn for_user(&self) -> MachinesAnswer {
        let reason = self.says(true);
        if self.lasting() { MachinesAnswer::Refused { reason } } else { MachinesAnswer::Unreachable { reason } }
    }

    /// What an agent is told: what went wrong, with nothing of where the machine is.
    pub(crate) fn for_agent(&self) -> String {
        self.says(false)
    }

    /// What went wrong, saying where only if `placed`.
    fn says(&self, placed: bool) -> String {
        match &self.0 {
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
    /// What went wrong linking with the machine `name`, and at which address where `at` gives it.
    fn says(&self, name: &str, at: Option<SocketAddr>) -> String {
        let place = at.map(|address| format!(" at {address}"));
        let at = place.as_deref().unwrap_or_default();
        match self {
            Self::Unreached(error) => format!("{name} cannot be reached{at}: {error}"),
            Self::Failed(error) => format!("linking with {name} failed: {error}"),
            Self::NotAllowed => {
                let at = place.as_deref().unwrap_or(" in its place");
                format!(
                    "{name} does not hold this machine as a member of its group, or another machine answers{at}: pair \
                     again, with lithium pair"
                )
            }
            Self::Silent => format!("{name} did not answer{at} within ten seconds"),
        }
    }
}

impl Machines {
    /// A link to the member `name`, at the first of its addresses that answers, or why there is none. The link ends,
    /// wherever it has got to, once the member is switched off or removed.
    pub(crate) async fn link(self: &Arc<Self>, name: &str) -> Result<Channel, NoLink> {
        let unmade = |why| NoLink(Why::Unmade(why));
        let (key, addresses, cut) = {
            // Held as the switch holds it, so that a link is either refused or among those the switch ends.
            let _writing = lock(&self.writing);
            let roster = self.roster().map_err(unmade)?;
            let Some((entry, local)) = roster.member(name) else {
                return Err(unmade(format!(
                    "this machine's group has no machine named {name}: pair with it first, with lithium pair"
                )));
            };
            if local.off {
                return Err(unmade(format!(
                    "{name} is switched off on this machine, so nothing here links to it and no agent here works \
                     there: the user switches it on from the machines page, or with lithium pair --switch-on"
                )));
            }
            let addresses = entry.dialed_at();
            if addresses.is_empty() {
                return Err(unmade(format!(
                    "{name} cannot be dialed: the group knows nowhere it listens for other machines. It can still \
                     link to this machine, and can be dialed once it is set to be reached"
                )));
            }
            let (ends, cut) = oneshot::channel();
            let mut held = lock(&self.held);
            held.retain(|(_, ends)| !ends.is_closed());
            held.push((entry.key, ends));
            (entry.key, addresses, cut)
        };
        let own = self.key().map_err(unmade)?;
        let none = |tried| NoLink(Why::Tried { name: name.to_owned(), tried });
        let mut tried = Vec::new();
        for address in addresses {
            let attempt = || async {
                tokio::time::timeout(LINKED_WITHIN, dial(LINK, address, &own, &key)).await.unwrap_or(Err(Fault::Silent))
            };
            let mut dialed = attempt().await;
            if matches!(dialed, Err(Fault::NotAllowed)) {
                // A daemon ending as it is dialed closes the handshake as one that does not hold this machine does;
                // a moment later it has stopped listening, or is back.
                tokio::time::sleep(CLOSED_AGAIN_AFTER).await;
                dialed = attempt().await;
            }
            match dialed {
                Ok((stream, transport)) => {
                    self.dialed.through(name, || format!("linked to {name} again"));
                    let standing = Some(Standing::begin(self.clone(), key));
                    return Ok(Channel { stream, transport, cut: Some(cut), standing });
                }
                Err(Fault::NotAllowed) => {
                    // The next address is the same machine.
                    tried = vec![(address, Fault::NotAllowed)];
                    break;
                }
                Err(fault) => tried.push((address, fault)),
            }
        }
        let none = none(tried);
        self.dialed.failed(name, none.says(true));
        Err(none)
    }

    /// Answers the link another machine opens with `stream`, whose first byte has been read: the link once its
    /// handshake proves the key of a member, with that key, or none, having sent nothing.
    pub(super) async fn linked(&self, stream: TcpStream) -> io::Result<Option<(Channel, PublicKey)>> {
        let accepted = self.accept(LINK, stream, |roster, caller| roster.is_member(caller)).await?;
        Ok(accepted
            .map(|(stream, transport, caller)| (Channel { stream, transport, cut: None, standing: None }, caller)))
    }

    /// Answers a connection whose first byte, `first`, has been read, and whose handshake proves the caller's key, as a
    /// link's does: the connection once its handshake ends, with the caller's key, where `takes`, given the roster,
    /// takes that key, or none, having sent nothing.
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

    /// Keeps now, with the member whose key is `key`, as when it last connected, as T3 Code writes it to a client's
    /// session each time the client comes to be connected. A machine no longer a member has nothing kept.
    fn connected(&self, key: PublicKey) -> Result<(), String> {
        self.rewrite(|roster| {
            if let Some(local) = roster.local_mut(&key) {
                local.last_connected = Some(since_epoch(SystemTime::now()));
            }
            Ok(())
        })
        .map(|_| ())
    }

    /// Hands `serve` the connection the link `channel` from the member whose key is `caller` carries, and carries it
    /// until either end closes or that machine is removed.
    pub(super) fn serve_link(
        self: &Arc<Self>,
        channel: Channel,
        caller: PublicKey,
        serve: &mpsc::UnboundedSender<DuplexStream>,
    ) {
        let (here, served) = tokio::io::duplex(BETWEEN);
        if serve.send(served).is_err() {
            return;
        }
        let (reader, writer) = tokio::io::split(here);
        let standing = Standing::begin(self.clone(), caller);
        let carrying = tokio::spawn(async move {
            // Dropped as the carrying ends, however it does.
            let _standing = standing;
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

    /// Whether a link stands now between the member whose key is `key` and this machine, either way.
    pub(super) fn standing(&self, key: &PublicKey) -> bool {
        lock(&self.seen).iter().any(|seen| seen.key == *key)
    }

    /// Ends every link this daemon holds to the machine whose key is `key`, and each it is still making.
    pub(super) fn cut_links(&self, key: PublicKey) {
        // Dropped, each ends the link that holds its other half.
        lock(&self.held).retain(|(to, _)| *to != key);
    }

    /// Ends every link the machine whose key is `key` holds to this one.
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

/// Dials `address` and makes the handshake of a connection whose first byte is `first`, a link or one between members,
/// with the machine whose key is `target`, as the machine whose key is `own`: the connection once the handshake ends,
/// or what went wrong. What answers and closes the handshake has not taken this machine, as a machine of whose group it
/// is not a member does, and one of an earlier Lithium that knows no such connection.
pub(super) async fn dial(
    first: u8,
    address: SocketAddr,
    own: &PrivateKey,
    target: &PublicKey,
) -> Result<(TcpStream, snow::TransportState), Fault> {
    let mut stream = TcpStream::connect(address).await.map_err(Fault::Unreached)?;
    let mut handshake = noise::known_handshake(first, own, Some(target)).map_err(Fault::Failed)?;
    stream.write_all(&[first]).await.map_err(Fault::Failed)?;
    write_handshake(&mut stream, &mut handshake).await.map_err(Fault::Failed)?;
    let second = read_frame(&mut stream, HANDSHAKE_FRAME).await.map_err(|error| match error.kind() {
        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset => Fault::NotAllowed,
        _ => Fault::Failed(error),
    })?;
    read_handshake(&mut handshake, &second).map_err(Fault::Failed)?;
    let transport = handshake.into_transport_mode().map_err(|error| Fault::Failed(noise::failed(error)))?;
    Ok((stream, transport))
}

/// Carries a connection over `channel`: what `reader` gives, sealed, to the other machine, and what the other machine
/// sends, opened, to `writer`, until both ways have ended, or either fails or the other machine falls silent, or, for a
/// link this daemon made, the machine it is to is switched off or removed.
pub(crate) async fn carry(
    channel: Channel,
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let Channel { stream, transport, cut, standing } = channel;
    let _standing = standing;
    // Each way takes it only to seal or open a message, never across a wait.
    let transport = Mutex::new(transport);
    let (mut from, mut to) = stream.into_split();
    let sending = async {
        let mut plain = vec![0; LINK_PAYLOAD];
        loop {
            let length = match tokio::time::timeout(QUIET_FOR, reader.read(&mut plain)).await {
                Ok(Ok(0)) => {
                    // The other end may be gone already, and the link with it.
                    let _ = to.shutdown().await;
                    return Ok(());
                }
                Ok(read) => read?,
                // A message of no bytes says the link is still there.
                Err(_) => 0,
            };
            let sealed = noise::seal(&mut lock(&transport), &plain[..length])?;
            noise::write_frame(&mut to, &sealed).await?;
        }
    };
    let receiving = async {
        loop {
            let frame = match tokio::time::timeout(SILENT_FOR, read_frame(&mut from, usize::from(u16::MAX))).await {
                Ok(Err(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    let _ = writer.shutdown().await;
                    return Ok::<_, io::Error>(());
                }
                Ok(frame) => frame?,
                Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "the other machine fell silent")),
            };
            let plain = noise::open(&mut lock(&transport), &frame)?;
            writer.write_all(&plain).await?;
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
