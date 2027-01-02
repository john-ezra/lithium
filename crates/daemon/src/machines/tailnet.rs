//! Tailscale verifies who owns the requesting device. The accepting user approves its access.
//! Once paired, only the keys prove a link. Tailscale IDs let discovery recognize a member
//! even when it never accepts connections.

use super::noise::{self, PrivateKey, PublicKey, read_frame, read_handshake, remote, write_handshake};
use super::pairing::{Consent, Contact, Partner};
use super::roster::{MemberName, TAKEN};
use super::{HANDSHAKE_WITHIN, Machines, PAIRED_WITHIN, lock, named};
use crate::tailscale::{self, Device, Owner};
use lithium_protocol::machines::{
    HANDSHAKE_FRAME, JOIN, JOIN_AT, MachineAccess, MachinesAnswer, ONLY_BACK, PairingPreview, SHARED_PORT,
    TAILNET_PAIRING, TailnetDevice,
};
use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::Instant;

pub(super) const REVIEW: u8 = 0x45;
const DISCOVERING_AT_ONCE: usize = 24;

// Every check ends with its handshake. Limiting starts over that whole interval bounds both
// simultaneous commands and rapid retries, without reusing one connection's proof for another.
#[derive(Default)]
pub(super) struct PairingChecks(Mutex<VecDeque<Instant>>);

impl PairingChecks {
    fn admit(&self) -> bool {
        let mut recent = lock(&self.0);
        let now = Instant::now();
        recent.retain(|started| now.duration_since(*started) < HANDSHAKE_WITHIN);
        if recent.len() >= 4 {
            return false;
        }
        recent.push_back(now);
        true
    }
}

impl Machines {
    /// An authenticated roster exchange also happens without an open interface. Discovery never delays it.
    pub(super) fn identify_link(self: &Arc<Self>, peer: PublicKey, stream: &TcpStream) {
        let Ok(source) = stream.peer_addr() else { return };
        if !self.roster().is_ok_and(|roster| roster.needs_device(&peer)) {
            return;
        }
        let machines = self.clone();
        tokio::spawn(async move {
            if let Ok(status) = tailscale::status().await
                && let Err(error) = machines.identify(&status, peer, source)
            {
                eprintln!("lithiumd: could not save the tailnet association: {error}");
            }
        });
    }

    fn identify(&self, status: &tailscale::Status, peer: PublicKey, source: SocketAddr) -> Result<(), String> {
        let own = super::files::read_key(&self.directory).map_err(super::said)?;
        self.rewrite(|roster| {
            if let (Some(own), Some(id)) = (own, &status.own_id) {
                roster.identify(own.public(), id);
            }
            if roster.needs_device(&peer)
                && let Some(id) = status.device_at(source.ip())
            {
                roster.identify(peer, id);
            }
            Ok(())
        })?;
        Ok(())
    }

    pub(super) async fn tailnet(&self) -> Result<MachinesAnswer, String> {
        let status = tailscale::status().await.map_err(|why| why.to_string())?;
        let roster = self.roster()?;
        let devices = status.devices.into_iter().filter(|device| device.owner == Owner::Own).map(|device| {
            // Only fall back to addresses for members without an ID. A reassigned IP belongs to the new device.
            let known =
                device.id.as_deref().and_then(|id| roster.members().find(|(entry, _)| entry.device_id() == Some(id)));
            let member = known
                .or_else(|| {
                    roster.members().find(|(entry, _)| {
                        entry.device_id().is_none()
                            && entry.dialed_at().iter().any(|address| device.addresses.contains(&address.ip()))
                    })
                })
                .map(|(_, local)| local.name.clone());
            TailnetDevice { name: device.name, addresses: device.addresses, online: device.online, member }
        });
        Ok(MachinesAnswer::Tailnet { devices: devices.collect() })
    }

    /// A status request stays on this machine. Only an explicit search asks the user's online devices for a preview.
    pub(super) async fn discover(&self) -> Result<MachinesAnswer, String> {
        let status = tailscale::status().await.map_err(|why| why.to_string())?;
        let local_group = self.roster()?.group_id();
        let mut devices = status.devices.into_iter().filter_map(|device| {
            let address = review_address(&device)?;
            Some((device, address))
        });
        // Do not create or share a persistent identity just to see which machines are running Lithium.
        let key = PrivateKey::generate().map_err(super::said)?;
        let mut pending = JoinSet::new();
        let mut previews = Vec::new();
        loop {
            while pending.len() < DISCOVERING_AT_ONCE
                && let Some((device, address)) = devices.next()
            {
                let key = key.clone();
                pending.spawn(async move {
                    let review = async {
                        let mut contact = review_contact(device, address, &key).await?;
                        contact.preview(false).await
                    };
                    tokio::time::timeout(HANDSHAKE_WITHIN, review).await.ok()?.ok()
                });
            }
            let Some(result) = pending.join_next().await else { break };
            if let Ok(Some(mut preview)) = result {
                if preview.group.as_ref().is_some_and(|group| Some(group.id) == local_group) {
                    continue;
                }
                preview.local_group = local_group;
                previews.push(preview);
            }
        }
        unique_groups(&mut previews);
        Ok(MachinesAnswer::Discovered { previews })
    }

    /// Recheck the device on the local tailnet when the user confirms, even for a preview just obtained.
    pub(super) async fn reach_tailnet(&self, address: SocketAddr) -> Result<Contact, String> {
        let status = tailscale::status().await.map_err(|why| why.to_string())?;
        let device = status
            .devices
            .into_iter()
            .find(|device| review_address(device) == Some(address))
            .ok_or("This machine is no longer available on your Tailscale account. Search again.")?;
        review_contact(device, address, &self.key()?).await
    }

    pub(super) async fn pair_tailnet(
        &self,
        device: &str,
        name: Option<String>,
        port: u16,
        access: Option<MachineAccess>,
        progress: Option<super::PairingProgress>,
    ) -> Result<MachinesAnswer, String> {
        let status = tailscale::status().await.map_err(|why| why.to_string())?;
        let back = lock(&self.listening)
            .iter()
            .find(|bound| bound.ip().is_unspecified() || bound.is_ipv4() && status.addresses.contains(&bound.ip()))
            .map(SocketAddr::port);
        let found = status.devices.into_iter().find(|candidate| {
            candidate.name == device || candidate.addresses.iter().any(|address| address.to_string() == device)
        });
        let Some(found) = found else {
            return Err("Tailscale on this machine knows no other device by that name or address: lithium pair \
                        --tailscale lists those of your own"
                .to_owned());
        };
        if found.owner != Owner::Own {
            return Err(format!("{} is {}, so it cannot be paired without a code", found.name, found.owner));
        }
        let Some(&ip) = found.addresses.first() else {
            return Err(format!("Tailscale gives {} no IPv4 address to reach it at", found.name));
        };
        let naming = match name {
            Some(typed) => MemberName::Typed(typed),
            None => MemberName::Found(found.name),
        };
        named(match &naming {
            MemberName::Typed(name) | MemberName::Found(name) => name,
        })?;
        if port == 0 {
            return Err("an address needs a port other than 0".to_owned());
        }
        let own = self.key()?;
        let address = SocketAddr::new(ip, port);
        // A typed name another member has is refused once the other's key is known, before it is asked anything.
        let hold = |target: &PublicKey| match &naming {
            MemberName::Typed(typed) if self.roster()?.taken(typed, target) => Err(TAKEN.to_owned()),
            _ => Ok(()),
        };
        let (mut stream, mut transport, target) =
            tokio::time::timeout(PAIRED_WITHIN, call(TAILNET_PAIRING, address, &own, hold))
                .await
                .map_err(|_| format!("the daemon at {address} did not finish pairing within ten seconds"))??;
        let asked = match back {
            Some(port) => [&[JOIN_AT][..], &port.to_be_bytes()].concat(),
            None => vec![JOIN],
        };
        noise::write_transport(&mut stream, &mut transport, &asked).await.map_err(super::said)?;
        let peer = Partner { key: target, naming, at: Some(address), device: found.id };
        let name = tokio::time::timeout(
            self.lifetime + PAIRED_WITHIN,
            self.introduce(
                &mut stream,
                &mut transport,
                peer,
                Consent::Calling { access, invitee: MachineAccess::Limited, progress },
                false,
            ),
        )
        .await
        .map_err(|_| "Pairing interrupted.")??;
        Ok(MachinesAnswer::Paired { name, address })
    }

    pub(super) async fn accept_tailnet(&self, contact: Contact, protocol: u8) -> io::Result<()> {
        if protocol == REVIEW {
            return self.accept_reviewed(contact, None).await;
        }
        let Contact { mut stream, mut transport, mut peer } = contact;
        let join = noise::read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME);
        peer.at = match tokio::time::timeout(HANDSHAKE_WITHIN, join).await??[..] {
            [JOIN] => None,
            [JOIN_AT | ONLY_BACK, high, low] if u16::from_be_bytes([high, low]) != 0 => {
                Some(SocketAddr::new(stream.peer_addr()?.ip().to_canonical(), u16::from_be_bytes([high, low])))
            }
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "its request is not a pairing's")),
        };
        self.introduce(&mut stream, &mut transport, peer, Consent::Accepting(None), false)
            .await
            .map_err(io::Error::other)?;
        stream.shutdown().await
    }

    /// A machine refused is sent nothing.
    pub(super) async fn incoming(&self, protocol: u8, mut stream: TcpStream) -> io::Result<Option<Contact>> {
        let first = read_frame(&mut stream, HANDSHAKE_FRAME).await?;
        // The first XX message contains just the caller's ephemeral X25519 key. Wait for the
        // whole message before asking Tailscale, and for its answer before creating a local key.
        if first.len() != 32 || !self.pairing_checks.admit() {
            return Ok(None);
        }
        // A listener at an IPv6 address hears IPv4 connections at addresses mapped into IPv6, which Tailscale knows
        // by their IPv4 form.
        let canonical = |address: SocketAddr| SocketAddr::new(address.ip().to_canonical(), address.port());
        let source = canonical(stream.peer_addr()?);
        let local = canonical(stream.local_addr()?);
        // Each refusal is logged in fixed words, naming no device, address, or user.
        let placed = match tailscale::status().await {
            Ok(status) if !status.addresses.contains(&local.ip()) => {
                Err("it came in at an address that is not this machine's on the tailnet".to_owned())
            }
            Ok(status) => match status.whois(source).await {
                Ok(Some((name, Owner::Own))) if named(&name).is_ok() => {
                    Ok((name, status.device_at(source.ip()).map(str::to_owned)))
                }
                Ok(Some((_, Owner::Own))) => Err("Tailscale's name for its device cannot name a machine".to_owned()),
                Ok(Some((_, owner))) => Err(format!("the device it comes from is {owner}")),
                Ok(None) => Err("Tailscale places no device of the tailnet at its address".to_owned()),
                Err(why) => Err(why.to_string()),
            },
            Err(why) => Err(why.to_string()),
        };
        let (name, id) = match placed {
            Ok(name) => name,
            Err(why) => {
                self.answered.failed(&source.ip().to_string(), format!("refused a pairing over Tailscale: {why}"));
                return Ok(None);
            }
        };
        let own = self.key().map_err(io::Error::other)?;
        let mut handshake = noise::tailnet_handshake(protocol, &own, false)?;
        read_handshake(&mut handshake, &first)?;
        write_handshake(&mut stream, &mut handshake).await?;
        let third = read_frame(&mut stream, HANDSHAKE_FRAME).await?;
        read_handshake(&mut handshake, &third)?;
        let caller = remote(&handshake)?;
        let transport = handshake.into_transport_mode().map_err(noise::failed)?;
        let peer = Partner { key: caller, naming: MemberName::Found(name), at: None, device: id };
        Ok(Some(Contact { stream, transport, peer }))
    }
}

fn review_address(device: &Device) -> Option<SocketAddr> {
    if !device.online || device.owner != Owner::Own || named(&device.name).is_err() {
        return None;
    }
    Some(SocketAddr::new(*device.addresses.first()?, SHARED_PORT))
}

async fn review_contact(device: Device, address: SocketAddr, own: &PrivateKey) -> Result<Contact, String> {
    let (stream, transport, key) = call(REVIEW, address, own, |_| Ok(())).await?;
    let peer = Partner { key, naming: MemberName::Found(device.name), at: Some(address), device: device.id };
    Ok(Contact { stream, transport, peer })
}

/// Prefer an entry point that will accept the pairing, then the hub. Multiple members can answer in any order.
fn unique_groups(previews: &mut Vec<PairingPreview>) {
    let rank = |preview: &PairingPreview| {
        let hub = preview.group.as_ref().is_some_and(|group| group.hub == preview.name);
        (!preview.can_pair, !hub)
    };
    previews.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name)));
    let mut seen = std::collections::HashSet::new();
    previews.retain(|preview| preview.group.as_ref().is_none_or(|group| seen.insert(group.id)));
    previews.sort_by(|a, b| a.name.cmp(&b.name));
}

async fn call(
    protocol: u8,
    address: SocketAddr,
    own: &PrivateKey,
    hold: impl FnOnce(&PublicKey) -> Result<(), String>,
) -> Result<(TcpStream, snow::TransportState, PublicKey), String> {
    let failed = |error: io::Error| format!("pairing with the daemon at {address} failed: {error}");
    let mut stream = super::pairing::connect(address).await?;
    let mut handshake = noise::tailnet_handshake(protocol, own, true).map_err(failed)?;
    let second = noise::first_reply(&mut stream, protocol, &mut handshake).await.map_err(failed)?.ok_or_else(|| {
        super::pairing::no_reply(
            address,
            "Check that both machines use the same Tailscale account and the other accepts pairing requests.",
        )
    })?;
    read_handshake(&mut handshake, &second).map_err(failed)?;
    let target = remote(&handshake).map_err(failed)?;
    if target == own.public() {
        return Err(format!("the daemon at {address} is this machine's own"));
    }
    hold(&target)?;
    write_handshake(&mut stream, &mut handshake).await.map_err(failed)?;
    let transport = handshake.into_transport_mode().map_err(|error| failed(noise::failed(error)))?;
    Ok((stream, transport, target))
}
