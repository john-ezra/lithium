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
    /// it as `name`, or as Tailscale names it, to reach, and, `both_ways`, to allow, or, where this machine keeps it
    /// already, by the name it keeps it by.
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
        let back = match both_ways {
            false => None,
            true => Some(self.tailnet_port(&status.addresses).ok_or(
                "this machine does not listen at its IPv4 Tailscale address, so the other could not reach it back: \
                 start its daemon with LITHIUM_LISTEN=tailscale, or pair one way, with --one-way",
            )?),
        };
        let own = self.key()?;
        let address = SocketAddr::new(ip, port);
        // Whether this machine can keep the other is known once its key is, and settled before it is asked to keep this.
        let keepable = |target: &PublicKey| {
            let reaches = files::read_reaches(&self.directory).map_err(said)?;
            let allowed = files::read_allowed(&self.directory).map_err(said)?;
            unkept(&reaches, &allowed, &name, target, true, both_ways).map_or(Ok(()), |why| Err(why.to_owned()))
        };
        let target = tokio::time::timeout(PAIRED_WITHIN, call(address, &own, back, keepable))
            .await
            .map_err(|_| format!("the daemon at {address} did not finish pairing within ten seconds"))??;
        let kept = self.keep(&name, target, Some(address), both_ways).map_err(|error| {
            format!("the other machine keeps this one, and this machine could not keep it: {error}")
        })?;
        let Some(name) = kept else {
            return Err("this machine came to keep another machine by that name as it paired".to_owned());
        };
        Ok(MachinesAnswer::Paired { name, address })
    }

    /// The port at which this daemon listens at its IPv4 address among `addresses`, its own on the tailnet, or at
    /// every address: where the other machine, dialed over IPv4, reaches it back at the address it is dialed from.
    fn tailnet_port(&self, addresses: &[IpAddr]) -> Option<u16> {
        let listening = lock(&self.listening);
        let reached = |ip: IpAddr| ip.is_unspecified() || ip.is_ipv4() && addresses.contains(&ip);
        let at = listening.iter().find(|bound| reached(bound.ip()));
        at.map(SocketAddr::port)
    }

    /// Hears a machine that pairs with this one over Tailscale, whose first byte has been read, and keeps it if this
    /// machine's Tailscale says the connection came in at one of this machine's addresses on the tailnet, from a device
    /// of this machine's user. Any other is sent nothing.
    pub(super) async fn paired_over_tailnet(&self, mut stream: TcpStream) -> io::Result<()> {
        // A listener at an IPv6 address hears IPv4 connections at addresses mapped into IPv6, which Tailscale knows
        // by their IPv4 form.
        let canonical = |address: SocketAddr| SocketAddr::new(address.ip().to_canonical(), address.port());
        let source = canonical(stream.peer_addr()?);
        let local = canonical(stream.local_addr()?);
        // Each refusal is said in fixed words, naming no device, address, or user.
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
        let reach = match noise::read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME).await?[..] {
            [ONE_WAY] => None,
            [BOTH_WAYS, high, low] if u16::from_be_bytes([high, low]) != 0 => {
                Some(SocketAddr::new(source.ip(), u16::from_be_bytes([high, low])))
            }
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "its request is not a pairing's")),
        };
        let kept = self.keep(&name, caller, reach, true).unwrap_or_else(|error| {
            eprintln!("lithiumd: cannot keep the pairing another machine made over Tailscale: {error}");
            None
        });
        noise::write_transport(&mut stream, &mut transport, &[if kept.is_some() { GRANTED } else { REFUSED }]).await?;
        stream.shutdown().await
    }

    /// Keeps the machine whose key is `key`: among the machines this one reaches, at `reach`, if given, and among
    /// those it allows, if `allow`, in each list by the name it has there already, which the user may have chosen, or
    /// else as `name`. Returns the name it reaches it by, or `name` where it does not reach it, or `None`, keeping
    /// nothing, where [`unkept`] says it cannot keep it.
    fn keep(&self, name: &str, key: PublicKey, reach: Option<SocketAddr>, allow: bool) -> io::Result<Option<String>> {
        let _writing = lock(&self.writing);
        let mut reaches = files::read_reaches(&self.directory)?;
        let mut allowed = files::read_allowed(&self.directory)?;
        if unkept(&reaches, &allowed, name, &key, reach.is_some(), allow).is_some() {
            return Ok(None);
        }
        if allow && !allowed.iter().any(|allowed| allowed.key == key) {
            allowed.push(Allowed { name: name.to_owned(), key, access: Access::FullControl });
            files::write_allowed(&self.directory, allowed)?;
        }
        let mut kept = name.to_owned();
        if let Some(address) = reach {
            match reaches.iter_mut().find(|reach| reach.key == key) {
                Some(reach) => {
                    reach.addresses = vec![address];
                    kept.clone_from(&reach.name);
                }
                None => reaches.push(Reach { name: kept.clone(), addresses: vec![address], key }),
            }
            files::write_reaches(&self.directory, reaches)?;
        }
        self.changed.send_replace(());
        Ok(Some(kept))
    }
}

/// Why this machine cannot keep the machine whose key is `key` as `name` among `reaches`, those it reaches, if
/// `reach`, and among `allowed`, those it allows, if `allow`: where another machine has that name in a list that does
/// not keep this one already, as one kept already keeps the name it has.
fn unkept(
    reaches: &[Reach],
    allowed: &[Allowed],
    name: &str,
    key: &PublicKey,
    reach: bool,
    allow: bool,
) -> Option<&'static str> {
    let taken_in_reaches = !reaches.iter().any(|kept| kept.key == *key) && reaches.iter().any(|kept| kept.name == name);
    let taken_in_allowed = !allowed.iter().any(|kept| kept.key == *key) && allowed.iter().any(|kept| kept.name == name);
    if reach && taken_in_reaches {
        Some(
            "this machine already reaches another machine by that name: forget that one first, with lithium pair \
             --forget --reaches",
        )
    } else if allow && taken_in_allowed {
        Some(
            "this machine already allows another machine by that name: forget that one first, with lithium pair \
             --forget --allowed",
        )
    } else {
        None
    }
}

/// Pairs over Tailscale with the daemon at `address`, as the machine whose key is `own`, asking it to reach this one
/// back at `back`, its port, if given, and returns the far machine's key once it keeps this one. The far machine is
/// asked to keep this one only once `keepable` says this one can keep it.
async fn call(
    address: SocketAddr,
    own: &PrivateKey,
    back: Option<u16>,
    keepable: impl FnOnce(&PublicKey) -> Result<(), String>,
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
    keepable(&target)?;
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
