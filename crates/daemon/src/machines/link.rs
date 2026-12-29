//! Nothing that passes over a link is kept or logged.

use super::dial::{Fault, dial_any};
use super::noise::{self, PublicKey, read_frame, read_handshake, remote, write_handshake};
use super::presence::Snapshot;
use super::roster::Roster;
use super::{Machines, files, lock, since_epoch};
use lithium_protocol::machines::{HANDSHAKE_FRAME, MachinesAnswer};
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;

pub(crate) struct Channel {
    pub(crate) stream: DuplexStream,
    pub(super) key: PublicKey,
    /// Whether a phone opened it, whose key names no member.
    pub(super) phone: bool,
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
                    tried.iter().map(|(address, fault)| said(fault, name, placed.then_some(*address))).collect();
                if !placed {
                    // Without their addresses, two that failed alike say the same.
                    said.dedup();
                }
                said.join("; ")
            }
        }
    }
}

fn said(fault: &Fault, name: &str, at: Option<SocketAddr>) -> String {
    let place = at.map(|address| format!(" at {address}"));
    let at = place.as_deref().unwrap_or_default();
    match fault {
        Fault::Unreached(error) => format!("{name} cannot be reached{at}: {error}"),
        Fault::Failed(error) => format!("linking with {name} failed: {error}"),
        Fault::Joining => {
            format!("{name}{at} has not accepted the first connection yet. The group may still be syncing.")
        }
        Fault::NotAllowed => {
            let at = place.as_deref().unwrap_or(" in its place");
            format!(
                "{name} refused the connection{at}. Check that both machines are in the same group, enabled and \
                 running compatible versions of Lithium."
            )
        }
        Fault::Silent => format!("{name} did not answer{at} within ten seconds"),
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
            refused("its key is not one this machine takes there");
            return Ok(None);
        }
        write_handshake(&mut stream, &mut handshake).await?;
        let transport = handshake.into_transport_mode().map_err(noise::failed)?;
        self.answered.through(&from, || format!("took a connection from {from} again"));
        Ok(Some((stream, transport, caller)))
    }

    /// As [`dial_any`], trying first the address of the member that last worked.
    pub(super) async fn dial_member<T, F: Future<Output = Result<T, Fault>>>(
        &self,
        key: PublicKey,
        addresses: &[SocketAddr],
        handshake: impl Fn(TcpStream) -> F,
    ) -> Result<T, Vec<(SocketAddr, Fault)>> {
        let last = lock(&self.last_good).get(&key).copied();
        let (address, linked) = dial_any(addresses, last, handshake).await?;
        lock(&self.last_good).insert(key, address);
        Ok(linked)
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
