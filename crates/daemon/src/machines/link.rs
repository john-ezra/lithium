//! Links, as the protocol crate's `machines` documentation describes them: the link this daemon makes for a client of
//! its own to a machine it reaches, unless that machine is switched off, each of which ends as the machine is switched
//! off, the links the machines it allows make to it, with whether each holds one now and when it last came to, which
//! is kept with its pairing, and the carrying of a connection's bytes over either. Nothing that passes over a link is
//! kept or logged.

use super::noise::{self, PublicKey, read_frame, read_handshake, remote, write_handshake};
use super::{Machines, files, lock, said, since_epoch};
use lithium_protocol::machines::{Allowed, HANDSHAKE_FRAME, LINK, LINK_PAYLOAD, MachinesAnswer, QUIET_FOR, SILENT_FOR};
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

/// How long this daemon gives each address of a machine it links to, from dialing to the end of the handshake.
const LINKED_WITHIN: Duration = Duration::from_secs(10);

/// How many bytes of a link's connection may wait between the link and the daemon serving it.
const BETWEEN: usize = 64 * 1024;

/// A link whose handshake has ended.
pub(crate) struct Channel {
    stream: TcpStream,
    transport: snow::TransportState,
    /// For a link this daemon made: what ends it, whoever carries it, as the machine it is to is switched off.
    cut: Option<oneshot::Receiver<()>>,
}

/// A machine that holds a link to this one now.
pub(super) struct Seen {
    key: PublicKey,
    /// How many it holds.
    links: usize,
}

/// A link another machine holds to this one, counted among those it holds for as long as this lasts.
struct Held {
    machines: Arc<Machines>,
    key: PublicKey,
}

impl Held {
    /// Counts a link the machine whose key is `key` has come to hold, and, if it held none, keeps the time and tells
    /// of it. The link is held whether or not the time could be kept.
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
        Self { machines, key }
    }
}

impl Drop for Held {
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
enum Fault {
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
                    "{name} does not allow this machine, or another machine answers{at}: pair again, with lithium pair"
                )
            }
            Self::Silent => format!("{name} did not answer{at} within ten seconds"),
        }
    }
}

impl Machines {
    /// A link to the machine `name`, which this one reaches, at the first of its addresses that answers, or why there
    /// is none. The link ends, wherever it has got to, once the machine is switched off.
    pub(crate) async fn link(&self, name: &str) -> Result<Channel, NoLink> {
        let unmade = |why| NoLink(Why::Unmade(why));
        let (reach, cut) = {
            // Held as the switch holds it, so that a link is either refused or among those the switch ends.
            let _writing = lock(&self.writing);
            let reaches = files::read_reaches(&self.directory).map_err(|error| unmade(said(error)))?;
            let Some(reach) = reaches.into_iter().find(|reach| reach.name == name) else {
                return Err(unmade(format!(
                    "this machine reaches no machine named {name}: pair with it first, with lithium pair"
                )));
            };
            if reach.off {
                return Err(unmade(format!(
                    "{name} is switched off on this machine, so nothing here links to it and no agent here works \
                     there: the user switches it on from the machines page, or with lithium pair --switch-on"
                )));
            }
            let (ends, cut) = oneshot::channel();
            let mut held = lock(&self.held);
            held.retain(|(_, ends)| !ends.is_closed());
            held.push((reach.key, ends));
            (reach, cut)
        };
        let mut cut = Some(cut);
        let own = self.key().map_err(unmade)?;
        let none = |tried| NoLink(Why::Tried { name: name.to_owned(), tried });
        let mut tried = Vec::new();
        for address in reach.addresses {
            let dialed = async {
                let mut stream = TcpStream::connect(address).await.map_err(Fault::Unreached)?;
                let mut handshake = noise::link_handshake(&own, Some(&reach.key)).map_err(Fault::Failed)?;
                stream.write_all(&[LINK]).await.map_err(Fault::Failed)?;
                write_handshake(&mut stream, &mut handshake).await.map_err(Fault::Failed)?;
                let second = read_frame(&mut stream, HANDSHAKE_FRAME).await.map_err(|error| match error.kind() {
                    io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset => Fault::NotAllowed,
                    _ => Fault::Failed(error),
                })?;
                read_handshake(&mut handshake, &second).map_err(Fault::Failed)?;
                let transport = handshake.into_transport_mode().map_err(|error| Fault::Failed(noise::failed(error)))?;
                Ok((stream, transport))
            };
            match tokio::time::timeout(LINKED_WITHIN, dialed).await {
                Ok(Ok((stream, transport))) => return Ok(Channel { stream, transport, cut: cut.take() }),
                Ok(Err(Fault::NotAllowed)) => return Err(none(vec![(address, Fault::NotAllowed)])),
                Ok(Err(fault)) => tried.push((address, fault)),
                Err(_) => tried.push((address, Fault::Silent)),
            }
        }
        Err(none(tried))
    }

    /// Answers the link another machine opens with `stream`, whose first byte has been read: the link once its
    /// handshake proves a key this machine allows, with that key, or none, having sent nothing.
    pub(super) async fn linked(&self, mut stream: TcpStream) -> io::Result<Option<(Channel, PublicKey)>> {
        let Some(own) = files::read_key(&self.directory)? else { return Ok(None) };
        let mut handshake = noise::link_handshake(&own, None)?;
        let first = read_frame(&mut stream, HANDSHAKE_FRAME).await?;
        if read_handshake(&mut handshake, &first).is_err() {
            return Ok(None);
        }
        let caller = remote(&handshake)?;
        let awaited = lock(&self.awaited).iter().any(|(_, key)| *key == caller);
        if !awaited && !files::read_allowed(&self.directory)?.iter().any(|allowed| allowed.key == caller) {
            return Ok(None);
        }
        write_handshake(&mut stream, &mut handshake).await?;
        let transport = handshake.into_transport_mode().map_err(noise::failed)?;
        Ok(Some((Channel { stream, transport, cut: None }, caller)))
    }

    /// Keeps now, with the pairing of the machine whose key is `key`, as when it last connected, as T3 Code writes it
    /// to a client's session each time the client comes to be connected. A machine with no pairing kept, as one
    /// awaited has none yet, has no time kept.
    fn connected(&self, key: PublicKey) -> io::Result<()> {
        let _writing = lock(&self.writing);
        let mut allowed = files::read_allowed(&self.directory)?;
        let Some(pairing) = allowed.iter_mut().find(|allowed| allowed.key == key) else { return Ok(()) };
        pairing.last_connected = Some(since_epoch(SystemTime::now()));
        files::write_allowed(&self.directory, allowed)
    }

    /// How the links of `allowed`, a machine this one allows, stand: whether it holds one now, and when it last came
    /// to, as its pairing keeps.
    pub(super) fn stands(&self, allowed: files::Allowed) -> Allowed {
        let connected = lock(&self.seen).iter().any(|seen| seen.key == allowed.key);
        Allowed { name: allowed.name, connected, last_connected: allowed.last_connected }
    }

    /// Hands `serve` the connection the link `channel` from the machine whose key is `caller` carries, and carries it
    /// until either end closes or that machine is forgotten.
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
        let held = Held::begin(self.clone(), caller);
        let carrying = tokio::spawn(async move {
            // Dropped as the carrying ends, however it does.
            let _held = held;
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

/// Carries a connection over `channel`: what `reader` gives, sealed, to the other machine, and what the other machine
/// sends, opened, to `writer`, until both ways have ended, or either fails or the other machine falls silent, or, for a
/// link this daemon made, the machine it is to is switched off.
pub(crate) async fn carry(
    channel: Channel,
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let Channel { stream, transport, cut } = channel;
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
