//! A pairing another machine makes is taken on this machine's own Tailscale's word about the connection in hand and
//! nothing else. Once paired, each link is proven by the keys, and Tailscale is asked nothing more.

use super::noise::{self, PrivateKey, PublicKey, read_frame, read_handshake, remote, write_handshake};
use super::roster::{MemberName, TAKEN};
use super::{Machines, PAIRED_WITHIN, lock, named};
use crate::tailscale::{self, Owner};
use lithium_protocol::machines::{
    GRANTED, HANDSHAKE_FRAME, JOIN, JOIN_AT, MachinesAnswer, ONLY_BACK, REFUSED, TAILNET_PAIRING, TailnetDevice,
};
use std::io;
use std::net::SocketAddr;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

impl Machines {
    pub(super) async fn tailnet(&self) -> Result<MachinesAnswer, String> {
        let status = tailscale::status().await.map_err(|why| why.to_string())?;
        let roster = self.roster()?;
        let devices = status.devices.into_iter().filter(|device| device.owner == Owner::Own).map(|device| {
            let at = |(entry, _): &(&super::roster::Entry, &super::roster::Local)| {
                entry.found_or_listening().iter().any(|address| device.addresses.contains(&address.ip()))
            };
            let member = roster.members().find(at).map(|(_, local)| local.name.clone());
            TailnetDevice { name: device.name, addresses: device.addresses, online: device.online, member }
        });
        Ok(MachinesAnswer::Tailnet { devices: devices.collect() })
    }

    pub(super) async fn pair_tailnet(
        &self,
        device: &str,
        name: Option<String>,
        port: u16,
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
        let target = tokio::time::timeout(PAIRED_WITHIN, call(address, &own, back, hold))
            .await
            .map_err(|_| format!("the daemon at {address} did not finish pairing within ten seconds"))??;
        let name = self.change(|roster| {
            roster.join(target, naming, Some(address)).map_err(|_| {
                "the other machine keeps this one, and this machine came to have another machine by that name as it \
                 paired"
                    .to_owned()
            })
        })?;
        Ok(MachinesAnswer::Paired { name, address })
    }

    /// A machine refused is sent nothing.
    pub(super) async fn paired_over_tailnet(&self, mut stream: TcpStream) -> io::Result<()> {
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
                Ok(Some((name, Owner::Own))) if named(&name).is_ok() => Ok(name),
                Ok(Some((_, Owner::Own))) => Err("Tailscale's name for its device cannot name a machine".to_owned()),
                Ok(Some((_, owner))) => Err(format!("the device it comes from is {owner}")),
                Ok(None) => Err("Tailscale places no device of the tailnet at its address".to_owned()),
                Err(why) => Err(why.to_string()),
            },
            Err(why) => Err(why.to_string()),
        };
        let name = match placed {
            Ok(name) => name,
            Err(why) => {
                eprintln!("lithiumd: refused a pairing over Tailscale: {why}");
                return Ok(());
            }
        };
        let own = self.key().map_err(io::Error::other)?;
        let mut handshake = noise::tailnet_handshake(&own, false)?;
        let first = read_frame(&mut stream, HANDSHAKE_FRAME).await?;
        read_handshake(&mut handshake, &first)?;
        write_handshake(&mut stream, &mut handshake).await?;
        let third = read_frame(&mut stream, HANDSHAKE_FRAME).await?;
        read_handshake(&mut handshake, &third)?;
        let caller = remote(&handshake)?;
        let mut transport = handshake.into_transport_mode().map_err(noise::failed)?;
        let address = match noise::read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME).await?[..] {
            [JOIN] => None,
            [JOIN_AT | ONLY_BACK, high, low] if u16::from_be_bytes([high, low]) != 0 => {
                Some(SocketAddr::new(source.ip(), u16::from_be_bytes([high, low])))
            }
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "its request is not a pairing's")),
        };
        let kept = self.change(|roster| roster.join(caller, MemberName::Found(name), address).map_err(str::to_owned));
        if let Err(error) = &kept {
            eprintln!("lithiumd: cannot keep the pairing another machine made over Tailscale: {error}");
        }
        noise::write_transport(&mut stream, &mut transport, &[if kept.is_ok() { GRANTED } else { REFUSED }]).await?;
        stream.shutdown().await
    }
}

/// `back` is the port this machine listens at, on the address the connection comes from. The far machine is asked to
/// keep this one only once `hold`, given its key, has found nothing to refuse it for.
async fn call(
    address: SocketAddr,
    own: &PrivateKey,
    back: Option<u16>,
    hold: impl FnOnce(&PublicKey) -> Result<(), String>,
) -> Result<PublicKey, String> {
    let failed = |error: io::Error| format!("pairing with the daemon at {address} failed: {error}");
    let mut stream = TcpStream::connect(address).await.map_err(|error| format!("cannot reach {address}: {error}"))?;
    let mut handshake = noise::tailnet_handshake(own, true).map_err(failed)?;
    stream.write_all(&[TAILNET_PAIRING]).await.map_err(failed)?;
    write_handshake(&mut stream, &mut handshake).await.map_err(failed)?;
    let second = match read_frame(&mut stream, HANDSHAKE_FRAME).await {
        Err(error) if matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset) => {
            return Err(format!(
                "the daemon at {address} took no pairing over Tailscale: it is set to be reached by code only, its \
                 Tailscale does not place this machine as a device of its own user, or the daemon there is of a \
                 Lithium that cannot pair so"
            ));
        }
        second => second.map_err(failed)?,
    };
    read_handshake(&mut handshake, &second).map_err(failed)?;
    let target = remote(&handshake).map_err(failed)?;
    if target == own.public() {
        return Err(format!("the daemon at {address} is this machine's own"));
    }
    hold(&target)?;
    write_handshake(&mut stream, &mut handshake).await.map_err(failed)?;
    let mut transport = handshake.into_transport_mode().map_err(|error| failed(noise::failed(error)))?;
    let asked = match back {
        Some(port) => [&[JOIN_AT][..], &port.to_be_bytes()].concat(),
        None => vec![JOIN],
    };
    noise::write_transport(&mut stream, &mut transport, &asked).await.map_err(failed)?;
    match noise::read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME).await.map_err(failed)?[..] {
        [GRANTED] => Ok(target),
        [REFUSED] => Err(format!(
            "the daemon at {address} refused the pairing: it could not keep this machine as a member of its group"
        )),
        _ => Err(failed(io::Error::new(io::ErrorKind::InvalidData, "its answer is not a pairing's"))),
    }
}
