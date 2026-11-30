//! Pairing over Tailscale, as the protocol crate's `machines` documentation describes it: the devices of the user's
//! own on the tailnet, as this machine's Tailscale lists them, the pairing this daemon makes with one, and the pairing
//! another machine makes with this one, which this daemon takes on its own Tailscale's word about the connection in
//! hand and nothing else. Once paired, each link is proven by the keys, and Tailscale is asked nothing more.

use super::files::{Access, Allowed, Reach};
use super::noise::{self, PrivateKey, PublicKey, read_frame, read_handshake, remote, write_handshake};
use super::{Machines, PAIRED_WITHIN, files, lock, named, said};
use crate::tailscale::{self, Owner};
use lithium_protocol::machines::{
    BOTH_WAYS, GRANTED, HANDSHAKE_FRAME, MachinesAnswer, ONE_WAY, REFUSED, TAILNET_PAIRING, TailnetDevice,
};
use std::io;
use std::net::{IpAddr, SocketAddr};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

impl Machines {
    /// The devices of the user's own on the tailnet, each with the machine this one reaches at its address, if any.
    pub(super) async fn tailnet(&self) -> Result<MachinesAnswer, String> {
        let status = tailscale::status().await.map_err(|why| why.to_string())?;
        let reaches = files::read_reaches(&self.directory).map_err(said)?;
        let devices = status.devices.into_iter().filter(|device| device.owner == Owner::Own).map(|device| {
            let at = |reach: &&Reach| reach.addresses.iter().any(|address| device.addresses.contains(&address.ip()));
            let reached = reaches.iter().find(at).map(|reach| reach.name.clone());
            TailnetDevice { name: device.name, addresses: device.addresses, online: device.online, reached }
        });
        Ok(MachinesAnswer::Tailnet { devices: devices.collect() })
    }

    /// Pairs over Tailscale with `device`, named as Tailscale names it or by one of its addresses, at `port`, keeping
    /// it as `name`, or as Tailscale names it, to reach, and, `both_ways`, to allow.
    pub(super) async fn pair_tailnet(
        &self,
        device: &str,
        name: Option<String>,
        port: u16,
        both_ways: bool,
    ) -> Result<MachinesAnswer, String> {
        let status = tailscale::status().await.map_err(|why| why.to_string())?;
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
        let name = name.unwrap_or(found.name);
        named(&name)?;
        if port == 0 {
            return Err("an address needs a port other than 0".to_owned());
        }
        if files::read_reaches(&self.directory).map_err(said)?.iter().any(|reach| reach.name == name) {
            return Err("this machine already reaches a machine by that name: forget that one first, with lithium \
                        pair --forget --reaches"
                .to_owned());
        }
        let back = match both_ways {
            false => None,
            true => {
                if files::read_allowed(&self.directory).map_err(said)?.iter().any(|allowed| allowed.name == name) {
                    return Err("this machine already allows a machine by that name: forget that one first, with \
                                lithium pair --forget --allowed"
                        .to_owned());
                }
                Some(self.tailnet_port(&status.addresses).ok_or(
                    "this machine does not listen at its Tailscale address, so the other could not reach it back: \
                     start its daemon with LITHIUM_LISTEN=tailscale, or pair one way, with --one-way",
                )?)
            }
        };
        let own = self.key()?;
        let address = SocketAddr::new(ip, port);
        let target = tokio::time::timeout(PAIRED_WITHIN, call(address, &own, back))
            .await
            .map_err(|_| format!("the daemon at {address} did not finish pairing within ten seconds"))??;
        let kept = self.keep(name.clone(), target, Some(address), both_ways).map_err(|error| {
            format!("the other machine keeps this one, and this machine could not keep it: {error}")
        })?;
        if !kept {
            return Err("this machine came to keep another machine by that name as it paired".to_owned());
        }
        Ok(MachinesAnswer::Paired { name, address })
    }

    /// The port at which this daemon listens at one of `addresses`, its own on the tailnet, or at every address.
    fn tailnet_port(&self, addresses: &[IpAddr]) -> Option<u16> {
        let listening = lock(&self.listening);
        let at = listening.iter().find(|bound| bound.ip().is_unspecified() || addresses.contains(&bound.ip()));
        at.map(SocketAddr::port)
    }

    /// Hears a machine that pairs with this one over Tailscale, whose first byte has been read, and keeps it if this
    /// machine's Tailscale says the connection comes from a device of this machine's user. Any other is sent nothing.
    pub(super) async fn paired_over_tailnet(&self, mut stream: TcpStream) -> io::Result<()> {
        let source = stream.peer_addr()?;
        // Each refusal is said in fixed words, naming no device, address, or user.
        let placed = match tailscale::whois(source).await {
            Ok(Some((name, Owner::Own))) if named(&name).is_ok() => Ok(name),
            Ok(Some((_, Owner::Own))) => Err("Tailscale's name for its device cannot name a machine".to_owned()),
            Ok(Some((_, owner))) => Err(format!("the device it comes from is {owner}")),
            Ok(None) => Err("Tailscale places no device of the tailnet at its address".to_owned()),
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
        let reach = match noise::read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME).await?[..] {
            [ONE_WAY] => None,
            [BOTH_WAYS, high, low] if u16::from_be_bytes([high, low]) != 0 => {
                Some(SocketAddr::new(source.ip(), u16::from_be_bytes([high, low])))
            }
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "its request is not a pairing's")),
        };
        let kept = self.keep(name, caller, reach, true).unwrap_or_else(|error| {
            eprintln!("lithiumd: cannot keep the pairing another machine made over Tailscale: {error}");
            false
        });
        noise::write_transport(&mut stream, &mut transport, &[if kept { GRANTED } else { REFUSED }]).await?;
        stream.shutdown().await
    }

    /// Keeps the machine whose key is `key` as `name`: among the machines this one reaches, at `reach`, if given, and
    /// among those it allows, if `allow`, in each list in place of any machine of that key or that name. Says whether
    /// it kept it: not where another machine has that name in either list, when it keeps nothing.
    fn keep(&self, name: String, key: PublicKey, reach: Option<SocketAddr>, allow: bool) -> io::Result<bool> {
        let _writing = lock(&self.writing);
        let mut reaches = files::read_reaches(&self.directory)?;
        let mut allowed = files::read_allowed(&self.directory)?;
        let taken = reach.is_some() && reaches.iter().any(|reach| reach.name == name && reach.key != key)
            || allow && allowed.iter().any(|allowed| allowed.name == name && allowed.key != key);
        if taken {
            return Ok(false);
        }
        if let Some(address) = reach {
            reaches.retain(|reach| reach.key != key && reach.name != name);
            reaches.push(Reach { name: name.clone(), addresses: vec![address], key });
            files::write_reaches(&self.directory, reaches)?;
        }
        if allow {
            allowed.retain(|allowed| allowed.key != key && allowed.name != name);
            allowed.push(Allowed { name, key, access: Access::FullControl });
            files::write_allowed(&self.directory, allowed)?;
        }
        Ok(true)
    }
}

/// Pairs over Tailscale with the daemon at `address`, as the machine whose key is `own`, asking it to reach this one
/// back at `back`, its port, if given, and returns the far machine's key once it keeps this one.
async fn call(address: SocketAddr, own: &PrivateKey, back: Option<u16>) -> Result<PublicKey, String> {
    let failed = |error: io::Error| format!("pairing with the daemon at {address} failed: {error}");
    let mut stream = TcpStream::connect(address).await.map_err(|error| format!("cannot reach {address}: {error}"))?;
    let mut handshake = noise::tailnet_handshake(own, true).map_err(failed)?;
    stream.write_all(&[TAILNET_PAIRING]).await.map_err(failed)?;
    write_handshake(&mut stream, &mut handshake).await.map_err(failed)?;
    let second = match read_frame(&mut stream, HANDSHAKE_FRAME).await {
        Err(error) if matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset) => {
            return Err(format!(
                "the daemon at {address} took no pairing over Tailscale: its Tailscale does not place this machine \
                 as a device of its own user, or the daemon there is of a Lithium that cannot pair so"
            ));
        }
        second => second.map_err(failed)?,
    };
    read_handshake(&mut handshake, &second).map_err(failed)?;
    let target = remote(&handshake).map_err(failed)?;
    if target == own.public() {
        return Err(format!("the daemon at {address} is this machine's own"));
    }
    write_handshake(&mut stream, &mut handshake).await.map_err(failed)?;
    let mut transport = handshake.into_transport_mode().map_err(|error| failed(noise::failed(error)))?;
    let asked = match back {
        None => vec![ONE_WAY],
        Some(port) => [&[BOTH_WAYS][..], &port.to_be_bytes()].concat(),
    };
    noise::write_transport(&mut stream, &mut transport, &asked).await.map_err(failed)?;
    match noise::read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME).await.map_err(failed)?[..] {
        [GRANTED] => Ok(target),
        [REFUSED] => Err(format!(
            "the daemon at {address} refused the pairing: it keeps another machine by the name its Tailscale gives \
             this one, which lithium pair --forget forgets there, or could not keep the pairing"
        )),
        _ => Err(failed(io::Error::new(io::ErrorKind::InvalidData, "its answer is not a pairing's"))),
    }
}
