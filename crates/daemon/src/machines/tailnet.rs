//! Pairing over Tailscale, as the protocol crate's `machines` documentation describes it: the devices of the user's
//! own on the tailnet, as this machine's Tailscale lists them, the pairing this daemon makes with one, and the pairing
//! another machine makes with this one, which this daemon takes on its own Tailscale's word about the connection in
//! hand and nothing else. Once paired, each link is proven by the keys, and Tailscale is asked nothing more.

use super::files::{Access, Allowed, Reach};
use super::noise::{self, PrivateKey, PublicKey, read_frame, read_handshake, remote, write_handshake};
use super::{Machines, PAIRED_WITHIN, files, lock, named, said};
use crate::tailscale::{self, Owner};
use lithium_protocol::machines::{
    BOTH_WAYS, Entry, GRANTED, HANDSHAKE_FRAME, MachinesAnswer, ONE_WAY, ONLY_BACK, REFUSED, ReachableBy,
    TAILNET_PAIRING, TailnetDevice, Ways,
};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::Ordering;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

impl Machines {
    /// The devices of the user's own on the tailnet, each with the machine this one reaches at its address, if any,
    /// and where they reach this machine, if they can.
    pub(super) async fn tailnet(&self) -> Result<MachinesAnswer, String> {
        let status = tailscale::status().await.map_err(|why| why.to_string())?;
        let reaches = files::read_reaches(&self.directory).map_err(said)?;
        let ip = status.addresses.iter().copied().find(IpAddr::is_ipv4);
        let reached_at = ip.zip(self.tailnet_port(&status.addresses)).map(|(ip, port)| SocketAddr::new(ip, port));
        let devices = status.devices.into_iter().filter(|device| device.owner == Owner::Own).map(|device| {
            let at = |reach: &&Reach| reach.addresses.iter().any(|address| device.addresses.contains(&address.ip()));
            let reached = reaches.iter().find(at).map(|reach| reach.name.clone());
            TailnetDevice { name: device.name, addresses: device.addresses, online: device.online, reached }
        });
        Ok(MachinesAnswer::Tailnet { devices: devices.collect(), reached_at })
    }

    /// Pairs over Tailscale with `device`, named as Tailscale names it or by one of its addresses, at `port`, linking
    /// `ways`: keeping it as `name`, or as Tailscale names it, or, where this machine keeps it already, by the name it
    /// keeps it by, to reach if this machine is to reach it, and to allow if it is to reach this one. Where `known`
    /// says which machine kept already the ways are for, it goes on only with that machine's key.
    pub(super) async fn pair_tailnet(
        &self,
        device: &str,
        name: Option<String>,
        port: u16,
        ways: Ways,
        known: Option<Entry>,
    ) -> Result<MachinesAnswer, String> {
        let known = match known {
            None => None,
            Some(Entry { side, name }) => match self.key_of(side, &name)? {
                Some(key) => Some((key, name)),
                None => return Err(format!("this machine no longer keeps {name} in that list")),
            },
        };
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
        let back = match ways.back() {
            false => None,
            true if self.reachability().0 == ReachableBy::Nobody => {
                return Err(
                    "this machine can be reached by nobody, so the other could not reach it: let machines in, with \
                     lithium pair --reachable-by code or Can be reached by on the machines page, or link the other \
                     to this machine from the other"
                        .to_owned(),
                );
            }
            true => Some(self.tailnet_port(&status.addresses).ok_or(
                "this machine does not listen at its IPv4 Tailscale address, so the other could not reach it: start \
                 its daemon with LITHIUM_LISTEN=tailscale, or link the other to this machine from the other",
            )?),
        };
        let own = self.key()?;
        let address = SocketAddr::new(ip, port);
        // The other, to be reached by, is allowed in memory before it is asked, and kept only once it has granted.
        let mut awaited = None;
        // Whether this machine can keep the other is known once its key is, and settled before it is asked to keep this.
        let hold = |target: &PublicKey| {
            if let Some((key, known)) = &known
                && key != target
            {
                return Err(format!(
                    "another machine answers at {address}, not the one this machine knows as {known}: forget {known}, \
                     and link the machine at {address} afresh"
                ));
            }
            let reaches = files::read_reaches(&self.directory).map_err(said)?;
            let allowed = files::read_allowed(&self.directory).map_err(said)?;
            if let Some(why) = unkept(&reaches, &allowed, &name, target, ways.there(), ways.back()) {
                return Err(why.to_owned());
            }
            if ways.back() && !allowed.iter().any(|kept| kept.key == *target) {
                awaited = Some(self.await_machine(*target));
            }
            Ok(())
        };
        let asked = match back {
            None => vec![ONE_WAY],
            Some(port) => [&[if ways.there() { BOTH_WAYS } else { ONLY_BACK }][..], &port.to_be_bytes()].concat(),
        };
        let target = tokio::time::timeout(PAIRED_WITHIN, call(address, &own, &asked, hold))
            .await
            .map_err(|_| format!("the daemon at {address} did not finish pairing within ten seconds"))??;
        let reach = ways.there().then_some(address);
        let kept = self.keep(&name, target, reach, ways.back()).map_err(|error| {
            format!("the other machine keeps this one, and this machine could not keep it: {error}")
        })?;
        drop(awaited);
        let Some(name) = kept else {
            return Err("this machine came to keep another machine by that name as it paired".to_owned());
        };
        Ok(MachinesAnswer::Paired { name, address })
    }

    /// Allows the machine whose key is `key` in memory alone, until what this returns goes.
    fn await_machine(&self, key: PublicKey) -> Awaited<'_> {
        let number = self.awaits.fetch_add(1, Ordering::Relaxed);
        lock(&self.awaited).push((number, key));
        Awaited { machines: self, number, key }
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
        let (reach, allow) = match noise::read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME).await?[..] {
            [ONE_WAY] => (None, true),
            [ways @ (BOTH_WAYS | ONLY_BACK), high, low] if u16::from_be_bytes([high, low]) != 0 => {
                (Some(SocketAddr::new(source.ip(), u16::from_be_bytes([high, low]))), ways == BOTH_WAYS)
            }
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "its request is not a pairing's")),
        };
        let kept = self.keep(&name, caller, reach, allow).unwrap_or_else(|error| {
            eprintln!("lithiumd: cannot keep the pairing another machine made over Tailscale: {error}");
            None
        });
        noise::write_transport(&mut stream, &mut transport, &[if kept.is_some() { GRANTED } else { REFUSED }]).await?;
        stream.shutdown().await
    }

    /// Keeps the machine whose key is `key`: among the machines this one reaches, at `reach`, if given, and among
    /// those it allows, if `allow`, in each list by the name it has there already, which the user may have chosen, or
    /// else as `name`. Returns the name it reaches it by, or else the name it allows it under, or `None`, keeping
    /// nothing, where [`unkept`] says it cannot keep it.
    fn keep(&self, name: &str, key: PublicKey, reach: Option<SocketAddr>, allow: bool) -> io::Result<Option<String>> {
        let _writing = lock(&self.writing);
        let mut reaches = files::read_reaches(&self.directory)?;
        let mut allowed = files::read_allowed(&self.directory)?;
        if unkept(&reaches, &allowed, name, &key, reach.is_some(), allow).is_some() {
            return Ok(None);
        }
        let mut allowed_as = None;
        if allow {
            allowed_as = allowed.iter().find(|allowed| allowed.key == key).map(|allowed| allowed.name.clone());
            if allowed_as.is_none() {
                allowed.push(Allowed { name: name.to_owned(), key, access: Access::FullControl });
                files::write_allowed(&self.directory, allowed)?;
            }
        }
        let mut reached_as = None;
        if let Some(address) = reach {
            match reaches.iter_mut().find(|reach| reach.key == key) {
                Some(reach) => {
                    reach.addresses = vec![address];
                    reached_as = Some(reach.name.clone());
                }
                None => reaches.push(Reach { name: name.to_owned(), addresses: vec![address], key }),
            }
            files::write_reaches(&self.directory, reaches)?;
        }
        self.changed.send_replace(());
        let kept = if reach.is_some() { reached_as } else { allowed_as };
        Ok(Some(kept.unwrap_or_else(|| name.to_owned())))
    }
}

/// A machine this one allows in memory alone, while the pairing that asks it to reach this one waits on its answer, so
/// that its daemon, which may come to reach this one as soon as it keeps it, is never refused, and so that nothing of a
/// pairing that does not end granted is kept, nor told to a client, even where the daemon stops meanwhile. Once it
/// goes, every link that machine holds to this one ends, unless this one allows it by then, or awaits it for another
/// pairing.
struct Awaited<'a> {
    machines: &'a Machines,
    number: u64,
    key: PublicKey,
}

impl Drop for Awaited<'_> {
    fn drop(&mut self) {
        let still = {
            let mut awaited = lock(&self.machines.awaited);
            awaited.retain(|(number, _)| *number != self.number);
            awaited.iter().any(|(_, key)| *key == self.key)
        };
        let allowed = files::read_allowed(&self.machines.directory).unwrap_or_default();
        if !still && !allowed.iter().any(|allowed| allowed.key == self.key) {
            self.machines.end_links(self.key);
        }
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

/// Pairs over Tailscale with the daemon at `address`, as the machine whose key is `own`, asking it `asked`, the
/// pairing's one transport message, and returns the far machine's key once it keeps this one. The far machine is
/// asked to keep this one only once `hold`, given its key, has done what this one does first, as allowing it.
async fn call(
    address: SocketAddr,
    own: &PrivateKey,
    asked: &[u8],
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
    noise::write_transport(&mut stream, &mut transport, asked).await.map_err(failed)?;
    let answer = match noise::read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME).await {
        // A daemon that cannot read what it was asked closes the connection unanswered.
        Err(error) if asked[0] == ONLY_BACK && error.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(format!(
                "the daemon at {address} did not take a request to reach this machine: it may be of an older Lithium, \
                 which cannot be asked that. Update Lithium there, or link it to this machine from it"
            ));
        }
        answer => answer.map_err(failed)?,
    };
    match answer[..] {
        [GRANTED] => Ok(target),
        [REFUSED] => Err(format!(
            "the daemon at {address} refused the pairing: it keeps another machine by the name its Tailscale gives \
             this one, which lithium pair --forget forgets there, or could not keep the pairing"
        )),
        _ => Err(failed(io::Error::new(io::ErrorKind::InvalidData, "its answer is not a pairing's"))),
    }
}
