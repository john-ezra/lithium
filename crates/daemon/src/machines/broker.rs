//! The hub introduces two members once. The machines then authenticate each other
//! directly and share the connection, including across a restart of the hub.
//! Either end opens streams on it, so what a machine may do is decided for each
//! stream, by its opener's signed role, and never by who made the connection.

use super::link::{self, Channel, Fault, LINKED_WITHIN, NoLink, StandingLink, Why};
use super::management::{Managed, Management};
use super::noise::{self, PrivateKey, PublicKey};
use super::permissions::DENIED;
use super::streams::Streams;
use super::{Machines, lock};
use lithium_protocol::machines::{HANDSHAKE_FRAME, LINK};
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};

pub(super) const THREADS: u8 = 1;
pub(super) const PROJECT: u8 = 2;

pub(super) const READY: u8 = 1;
const CROSSING: u8 = 2;
const BETWEEN: usize = 64 * 1024;

#[derive(Default)]
pub(super) struct Work {
    peers: Mutex<HashMap<PublicKey, Arc<Peer>>>,
    incoming: OnceLock<mpsc::UnboundedSender<Channel>>,
}

#[derive(Default)]
struct Peer {
    opening: tokio::sync::Mutex<()>,
    current: watch::Sender<Option<Streams>>,
    invitation: Mutex<Option<Invitation>>,
}

struct Invitation {
    hub: PublicKey,
    id: [u8; 16],
    until: Instant,
}

struct Wire {
    socket: TcpStream,
    transport: snow::TransportState,
}

impl Work {
    pub(super) fn listening(&self, incoming: mpsc::UnboundedSender<Channel>) {
        self.incoming.get_or_init(|| incoming);
    }

    pub(super) fn follow(&self, key: PublicKey) -> watch::Receiver<Option<Streams>> {
        self.peer(key).current.subscribe()
    }

    fn peer(&self, key: PublicKey) -> Arc<Peer> {
        lock(&self.peers).entry(key).or_default().clone()
    }
}

impl Peer {
    fn live(&self) -> Option<Streams> {
        self.current.borrow().as_ref().filter(|s| !s.is_closed()).cloned()
    }
}

impl Machines {
    pub(super) fn cut_links(&self, key: PublicKey) {
        if let Some(peer) = lock(&self.work.peers).remove(&key) {
            peer.current.send_replace(None);
        }
    }

    /// Only the authenticated hub can introduce two other members. The invitation
    /// belongs to one caller and expires unused if the dial never completes.
    pub(super) fn prepare_work_link(&self, caller: PublicKey) -> Result<Managed, String> {
        let _writing = lock(&self.writing);
        let roster = self.roster()?;
        let hub = roster.hub().ok_or("No group hub")?;
        if !roster.enabled(caller) || !roster.enabled(hub) {
            return Err("This connection is disabled.".into());
        }
        let id = noise::random_id().map_err(super::said)?;
        let until = Instant::now() + Duration::from_secs(60);
        *lock(&self.work.peer(caller).invitation) = Some(Invitation { hub, id, until });
        Ok(Managed::Ready { id })
    }

    pub(crate) async fn link(self: &Arc<Self>, name: &str) -> Result<Channel, NoLink> {
        let unknown = || {
            let why =
                format!("this machine's group has no machine named {name}: pair with it first, with lithium pair");
            NoLink(Why::Unmade(why))
        };
        let roster = self.roster().map_err(|why| NoLink(Why::Unmade(why)))?;
        let key = roster.member(name).ok_or_else(unknown)?.0.key;
        match self.work_stream(key, THREADS).await {
            Ok(stream) => Ok(Channel { stream, key }),
            // The dial, or a sync beside it, can be what tells this machine that it has left the group, and how the
            // dial then failed depends on which came first.
            Err(_) if !self.roster().is_ok_and(|roster| roster.is_member(&key)) => Err(unknown()),
            Err(none) => Err(none),
        }
    }

    pub(super) async fn work_stream(self: &Arc<Self>, key: PublicKey, purpose: u8) -> Result<DuplexStream, NoLink> {
        let unmade = |why| NoLink(Why::Unmade(why));
        let own = self.key().map_err(unmade)?;
        let (peer, name, addresses, joining, hub) = {
            let _writing = lock(&self.writing);
            let roster = self.roster().map_err(unmade)?;
            let (entry, local) = roster
                .members()
                .find(|(entry, _)| entry.key == key)
                .ok_or_else(|| unmade(super::NOT_A_MEMBER.into()))?;
            let name = &local.name;
            if local.off {
                return Err(unmade(format!(
                    "{name} is switched off on this machine. Switch it on from the machines page."
                )));
            }
            let joining = local.last_connected.is_none_or(|last| last < entry.joining);
            let hub = roster.hub().ok_or_else(|| unmade("Choose a group hub before connecting.".into()))?;
            // A daemon reconnects to delegated tasks on startup. Keep those tasks pending
            // while an upgrade or a conflict suspends work. Group sync still runs.
            if !roster.reviewed() {
                return Err(awaiting_review());
            }
            if purpose == THREADS && !roster.full(own.public()) {
                return Err(unmade(DENIED.into()));
            }
            (self.work.peer(key), name.clone(), entry.dialed_at(), joining, hub)
        };
        let interrupted = || NoLink(Why::Waiting(format!("The connection to {name} closed. Try again.")));
        let opening = peer.opening.lock().await;
        let mut current = peer.current.subscribe();
        let streams = if let Some(live) = peer.live() {
            drop(opening);
            live
        } else {
            if addresses.is_empty() {
                return Err(unmade(format!("{name} cannot be dialed. The group knows no listening address for it.")));
            }
            let introduction = if own.public() == hub || key == hub {
                // An endpoint is already the broker. Its authenticated handshake suffices.
                None
            } else {
                match self.manage(key, Management::Introduce).await {
                    Ok(Managed::Ready { id }) => Some(id),
                    Err(_) => {
                        // The remote error can contain private details. An agent only gets the local alias.
                        return Err(NoLink(Why::Declined(format!(
                            "The hub or {name} refused the connection. Check that both machines allow it and all three run compatible versions of Lithium."
                        ))));
                    }
                    _ => {
                        return Err(NoLink(Why::Waiting(format!(
                            "The hub could not connect this machine to {name}. Check that both are connected to the hub."
                        ))));
                    }
                }
            };
            let wire = match self.dial_work(&name, key, addresses, joining, &own, introduction).await {
                // The exchange of permissions on the way in can be what suspends work.
                Err(_) if !self.roster().is_ok_and(|roster| roster.reviewed()) => return Err(awaiting_review()),
                dialed => dialed?,
            };
            match wire {
                Some(wire) => self.start_work(key, &peer, wire, true).ok_or_else(interrupted)?,
                None => {
                    // The other machine won a simultaneous dial. Let its incoming
                    // connection take the lock before waiting for it to be ready.
                    drop(opening);
                    tokio::time::timeout(LINKED_WITHIN, current.changed())
                        .await
                        .map_err(|_| interrupted())?
                        .map_err(|_| interrupted())?;
                    peer.live().ok_or_else(interrupted)?
                }
            }
        };
        let mut stream = streams.open().await.map_err(|_| interrupted())?;
        stream.write_u8(purpose).await.map_err(|_| interrupted())?;
        Ok(stream)
    }

    async fn dial_work(
        &self,
        name: &str,
        key: PublicKey,
        addresses: Vec<SocketAddr>,
        joining: bool,
        own: &PrivateKey,
        introduction: Option<[u8; 16]>,
    ) -> Result<Option<Wire>, NoLink> {
        let mut tried = Vec::new();
        let mut wire = None;
        for address in addresses {
            let dial = || async {
                tokio::time::timeout(LINKED_WITHIN, self.dial(address, own, &key, introduction))
                    .await
                    .unwrap_or(Err(Fault::Silent))
            };
            let mut result = dial().await;
            if !joining && matches!(result, Err(Fault::NotAllowed)) {
                // A daemon restarting can close a handshake just like a refusal.
                tokio::time::sleep(Duration::from_secs(1)).await;
                result = dial().await;
            }
            match result {
                Ok(result) => {
                    wire = Some(result);
                    break;
                }
                Err(Fault::NotAllowed) => {
                    tried = vec![(address, if joining { Fault::Joining } else { Fault::NotAllowed })];
                    break;
                }
                Err(fault) => tried.push((address, fault)),
            }
        }
        let Some(wire) = wire else {
            let failure = NoLink(Why::Tried { name: name.to_owned(), tried });
            self.dialed.failed(name, failure.says(true));
            return Err(failure);
        };
        self.dialed.through(name, || format!("linked to {name} again"));
        Ok(wire)
    }

    pub(super) async fn accept_work(self: &Arc<Self>, socket: TcpStream) -> io::Result<()> {
        // A machine removed proves its key too. It is told of its removal and given no connection.
        let Some((mut socket, mut transport, caller)) =
            self.accept(LINK, socket, |roster, key| roster.exchanges_with(*key)).await?
        else {
            return Ok(());
        };
        if !self.receive_permissions(caller, &mut socket, &mut transport).await? {
            return Ok(());
        }
        // Only a caller that received the handshake response can produce this frame.
        let offered = noise::read_transport(&mut socket, &mut transport, HANDSHAKE_FRAME).await?;
        let own = self.key().map_err(io::Error::other)?.public();
        let peer = {
            let _writing = lock(&self.writing);
            let roster = self.roster().map_err(io::Error::other)?;
            let Some(hub) = roster.hub().filter(|_| roster.reviewed() && roster.enabled(caller)) else {
                return Ok(());
            };
            let peer = self.work.peer(caller);
            if hub != own && hub != caller {
                let mut invitation = lock(&peer.invitation);
                if !roster.enabled(hub)
                    || !invitation
                        .as_ref()
                        .is_some_and(|i| i.hub == hub && i.id.as_slice() == offered && i.until >= Instant::now())
                {
                    return Ok(());
                }
                *invitation = None;
            } else if !offered.is_empty() {
                return Ok(());
            }
            peer
        };
        // Both endpoints serialize opening a connection. If they dial together,
        // exactly one yields, using the same ordering of the two public keys.
        let _opening = match peer.opening.try_lock() {
            Ok(guard) => guard,
            Err(_) if own < caller => {
                return noise::write_transport(&mut socket, &mut transport, &[CROSSING]).await;
            }
            Err(_) => peer.opening.lock().await,
        };
        noise::write_transport(&mut socket, &mut transport, &[READY]).await?;
        self.start_work(caller, &peer, Wire { socket, transport }, false);
        Ok(())
    }

    fn start_work(self: &Arc<Self>, key: PublicKey, peer: &Arc<Peer>, wire: Wire, dialer: bool) -> Option<Streams> {
        let incoming = self.work.incoming.get()?.clone();
        let (streams, driver) = Streams::pair(dialer);
        let mut replaced = {
            // A removal during setup invalidates the entire peer, including pending dials.
            let _writing = lock(&self.writing);
            let roster = self.roster().ok()?;
            if !roster.reviewed()
                || !roster.enabled(key)
                || !lock(&self.work.peers).get(&key).is_some_and(|p| Arc::ptr_eq(p, peer))
            {
                return None;
            }
            peer.current.send_replace(Some(streams.clone()));
            peer.current.subscribe()
        };
        let standing = StandingLink::new(self.clone(), key);
        standing.confirm();
        tokio::spawn(async move {
            let _standing = standing;
            let (network, local) = tokio::io::duplex(BETWEEN);
            let serve = |stream| incoming.send(Channel { stream, key }).map_err(|_| io::ErrorKind::BrokenPipe.into());
            tokio::select! {
                _ = replaced.changed() => {}
                _ = incoming.closed() => {}
                _ = driver.run(local, serve) => {}
                _ = link::transport(wire.socket, wire.transport, network) => {}
            }
        });
        Some(streams)
    }
}

impl Machines {
    async fn dial(
        &self,
        address: SocketAddr,
        own: &PrivateKey,
        key: &PublicKey,
        invitation: Option<[u8; 16]>,
    ) -> Result<Option<Wire>, Fault> {
        let (mut socket, mut transport) = link::dial(LINK, address, own, key).await.inspect_err(|fault| {
            if matches!(fault, Fault::NotAllowed) {
                self.unconfirmed_protocol(*key);
            }
        })?;
        // Both ends decide by the newest decision either holds.
        if !self.send_permissions(*key, &mut socket, &mut transport).await.map_err(Fault::Failed)? {
            return Err(Fault::Failed(io::Error::other("the group's permissions do not allow this connection")));
        }
        let id = invitation.as_ref().map_or(&[][..], |i| &i[..]);
        noise::write_transport(&mut socket, &mut transport, id).await.map_err(Fault::Failed)?;
        let answer =
            noise::read_transport(&mut socket, &mut transport, HANDSHAKE_FRAME).await.map_err(Fault::Failed)?;
        match answer.as_slice() {
            [READY] => Ok(Some(Wire { socket, transport })),
            [CROSSING] => Ok(None),
            _ => Err(Fault::Failed(io::Error::other("invalid answer to work connection"))),
        }
    }
}

fn awaiting_review() -> NoLink {
    NoLink(Why::Waiting("Waiting for the hub to confirm group permissions.".into()))
}

impl Channel {
    /// What its opener asks for, where this machine serves that to it.
    pub(super) async fn admitted(&mut self, machines: &Machines) -> io::Result<Option<u8>> {
        let purpose = tokio::time::timeout(super::HANDSHAKE_WITHIN, self.stream.read_u8()).await??;
        let Ok(roster) = machines.roster() else { return Ok(None) };
        // Reusing a link in reverse does not make an outgoing-only controller a server.
        let serves = roster.enabled(self.key) && machines.standing().by.is_some();
        // Conversations, files and terminals. A Worker opens none, on whoever's connection it asks.
        Ok((serves && (purpose != THREADS || roster.full(self.key))).then_some(purpose))
    }

    pub(crate) async fn serve(mut self, daemon: &Arc<crate::daemon::Daemon>) -> io::Result<()> {
        let machines = &daemon.machines;
        match self.admitted(machines).await? {
            Some(THREADS) => crate::connection::serve_linked(self.stream, daemon).await,
            Some(PROJECT) => machines.serve_project(self.key, self.stream).await,
            _ => Ok(()),
        }
    }
}
