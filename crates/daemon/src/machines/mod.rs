//! Pairing this machine with others, and linking to them, as the protocol crate's `machines` documentation
//! describes: the codes this daemon makes, kept in memory alone, listed while they are good and unused, and revoked on
//! request, the listeners at which other machines pair with them and link to this one, the pairing this daemon makes
//! with another's code, the pairing over Tailscale, as [`tailnet`] says, the two lists, kept in `machines` in the state
//! directory, as [`files`] says, with whether each machine reached is switched off and whether this machine's agents
//! may work there, and when each machine allowed last connected, the links, as [`link`] says, with how many each other
//! machine holds to it now, the switching of a machine off, which leaves this daemon no link to it, and how other
//! machines can reach this one, which has the daemon listen or not, as [`reachable`] says.

mod files;
mod link;
mod noise;
mod reachable;
mod tailnet;
#[cfg(test)]
mod tests;

pub(crate) use link::{Channel, NoLink, carry};
pub(crate) use reachable::stored_reachability;

use crate::tailscale;
use files::{Access, Allowed, Reach};
use lithium_protocol::machines::{
    GRANTED, HANDSHAKE_FRAME, LINK, Linked, MachinesAnswer, MachinesRequest, PAIRING, PairingCode, REFUSED, Reached,
    SHARED_PORT, Side, TAILNET_PAIRING, UnusedCode, name_fault,
};
use noise::{PrivateKey, PublicKey, pre_shared_key, read_frame, read_handshake, remote, write_handshake};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

/// What a request that names a machine this one does not reach is refused with.
const NOT_REACHED: &str = "this machine reaches no machine by that name";

/// How long a code is good for once it is made.
const CODE_LIFETIME: Duration = Duration::from_secs(5 * 60);

/// How long a connection another machine opens has to finish its handshake, whether it pairs or links.
const HANDSHAKE_WITHIN: Duration = Duration::from_secs(5);

/// How long this daemon gives a pairing it makes, from dialing to the answer.
const PAIRED_WITHIN: Duration = Duration::from_secs(10);

/// How long the daemon waits before it tries again to listen at an address it could not, as one Tailscale has yet
/// to bring up.
const LISTEN_AGAIN_AFTER: Duration = Duration::from_secs(5);

/// The machines this daemon reaches and allows, and the codes it has made.
pub(crate) struct Machines {
    directory: PathBuf,
    lifetime: Duration,
    /// The codes made and not yet used, each good until its time by the wall clock, which goes on while the machine
    /// sleeps.
    codes: Mutex<Vec<Code>>,
    /// The number of the last code made.
    coded: AtomicU64,
    /// Held while the key is made, and while a list is read and written again.
    writing: Mutex<()>,
    /// The addresses the daemon listens at now.
    listening: Mutex<Vec<SocketAddr>>,
    /// The links the machines allowed hold to this one, by the key of the machine that holds each.
    links: Mutex<Vec<(PublicKey, JoinHandle<()>)>>,
    /// The links this daemon holds to the machines it reaches, and those it is making, by the key of the machine each
    /// is to: what ends each once dropped, whoever carries it.
    held: Mutex<Vec<(PublicKey, oneshot::Sender<()>)>>,
    /// The machines being switched off now, by the names they are reached by, from before the tasks delegated to each
    /// are told to stop until it is off.
    going_off: Mutex<Vec<String>>,
    /// Each machine that holds a link to this one now, with how many, kept nowhere else.
    seen: Mutex<Vec<link::Seen>>,
    /// The machines allowed in memory alone, each while a pairing that asks it to reach this one waits on its answer,
    /// by that pairing's number, as [`tailnet`] says.
    awaited: Mutex<Vec<(u64, PublicKey)>>,
    /// The number of the last pairing to await a machine.
    awaits: AtomicU64,
    /// Told each time a list is written, a code is made, used, or revoked, and a machine comes to hold a link to this
    /// one or to hold none, so that a client following the list shows the machines and the codes as they are.
    changed: watch::Sender<()>,
    /// How other machines can reach this one.
    reachable: reachable::Setting,
}

/// What came of a client's request: an answer, or, for a link, the link made.
pub(crate) enum Answered {
    Said(MachinesAnswer),
    Linked(Channel),
}

/// A machine being switched off, which [`Machines::going_off`] says of it for as long as this lasts.
struct GoingOff<'a> {
    machines: &'a Machines,
    name: &'a str,
}

impl<'a> GoingOff<'a> {
    fn begin(machines: &'a Machines, name: &'a str) -> Self {
        lock(&machines.going_off).push(name.to_owned());
        Self { machines, name }
    }
}

impl Drop for GoingOff<'_> {
    fn drop(&mut self) {
        let mut going_off = lock(&self.machines.going_off);
        if let Some(at) = going_off.iter().position(|going| going == self.name) {
            going_off.remove(at);
        }
    }
}

struct Code {
    id: u64,
    psk: [u8; 32],
    name: String,
    expires: SystemTime,
}

impl Machines {
    /// The machines kept in `directory`.
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            lifetime: CODE_LIFETIME,
            codes: Mutex::default(),
            coded: AtomicU64::default(),
            writing: Mutex::default(),
            listening: Mutex::default(),
            links: Mutex::default(),
            held: Mutex::default(),
            going_off: Mutex::default(),
            seen: Mutex::default(),
            awaited: Mutex::default(),
            awaits: AtomicU64::default(),
            changed: watch::channel(()).0,
            reachable: reachable::Setting::default(),
        }
    }

    /// What tells of each change to what [`Self::lists`] gives from now on.
    pub(crate) fn follow(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    /// Each machine this one is linked with, and each code yet to be used, as [`MachinesRequest::List`] answers them,
    /// or why the lists cannot be read.
    pub(crate) fn lists(&self) -> Result<(Vec<Linked>, Vec<UnusedCode>), String> {
        match self.list()? {
            MachinesAnswer::Machines { machines, codes } => Ok((machines, codes)),
            _ => unreachable!("a list answers with the lists"),
        }
    }

    /// Whether the machine reached as `name` is being switched off now: the tasks delegated to it are being told to
    /// stop, and it is not yet off.
    pub(crate) fn going_off(&self, name: &str) -> bool {
        lock(&self.going_off).iter().any(|going| going == name)
    }

    /// Carries out `request` from a local client. Before a machine is switched off, `telling` tells it to stop the
    /// tasks delegated to it, given its name, and says how many it took the stop of and how many it did not, within a
    /// time it bounds.
    pub(crate) async fn answer(
        &self,
        request: MachinesRequest,
        telling: impl AsyncFnOnce(&str) -> (u32, u32),
    ) -> Answered {
        let answer = match request {
            MachinesRequest::Allow { name } => self.allow(name),
            MachinesRequest::Pair { name, address, code } => self.pair(name, address, &code).await,
            MachinesRequest::List => self.list(),
            MachinesRequest::Forget { name, side, both_ways } => self.forget(&name, side, both_ways),
            MachinesRequest::Link { name } => {
                return self.link(&name).await.map_or_else(|none| Answered::Said(none.for_user()), Answered::Linked);
            }
            MachinesRequest::Tailnet => self.tailnet().await,
            MachinesRequest::PairTailnet { device, name, port, ways, known } => {
                self.pair_tailnet(&device, name, port.unwrap_or(SHARED_PORT), ways, known).await
            }
            MachinesRequest::Reachability => Ok(self.reachability_answer()),
            MachinesRequest::SetReachability { by } => self.set_reachability(by).await,
            MachinesRequest::Switch { name, on: true } => {
                self.switch(&name, true).map(|()| MachinesAnswer::Switched { told: 0, not_told: 0 })
            }
            MachinesRequest::Switch { name, on: false } => match self.key_of(Side::Reaches, &name) {
                Ok(Some(_)) => {
                    let _going = GoingOff::begin(self, &name);
                    let (told, not_told) = telling(&name).await;
                    self.switch(&name, false).map(|()| MachinesAnswer::Switched { told, not_told })
                }
                Ok(None) => Err(NOT_REACHED.to_owned()),
                Err(why) => Err(why),
            },
            MachinesRequest::SetAgentLink { name, on } => self.set_agent_link(&name, on).map(|()| MachinesAnswer::Done),
            MachinesRequest::Revoke { code } => self.revoke(code),
        };
        Answered::Said(answer.unwrap_or_else(|reason| MachinesAnswer::Refused { reason }))
    }

    fn allow(&self, name: String) -> Result<MachinesAnswer, String> {
        named(&name)?;
        if files::read_allowed(&self.directory).map_err(said)?.iter().any(|allowed| allowed.name == name) {
            return Err("this machine already allows a machine by that name: forget that one first, with lithium \
                        pair --forget --allowed"
                .to_owned());
        }
        self.key()?;
        let code = noise::new_code().map_err(said)?;
        let expires = SystemTime::now() + self.lifetime;
        let id = self.coded.fetch_add(1, Ordering::Relaxed) + 1;
        lock(&self.codes).push(Code { id, psk: pre_shared_key(&code), name, expires });
        self.changed.send_replace(());
        let listening = lock(&self.listening).clone();
        Ok(MachinesAnswer::Code { id, code, seconds: self.lifetime.as_secs(), listening })
    }

    /// The codes made that are good still and yet to be used, letting go of those run out.
    fn unused(&self) -> Vec<UnusedCode> {
        let mut codes = lock(&self.codes);
        let now = SystemTime::now();
        codes.retain(|code| code.expires > now);
        let unused =
            |code: &Code| UnusedCode { id: code.id, name: code.name.clone(), expires: since_epoch(code.expires) };
        codes.iter().map(unused).collect()
    }

    /// Revokes the code numbered `id`: a pairing that opened with it and has yet to end is refused, as one whose code
    /// was used meanwhile is.
    fn revoke(&self, id: u64) -> Result<MachinesAnswer, String> {
        let revoked = {
            let mut codes = lock(&self.codes);
            codes.iter().position(|code| code.id == id).map(|at| codes.remove(at))
        };
        if revoked.is_none() {
            return Err("this machine holds no such code: it was used or revoked, or it ran out".to_owned());
        }
        self.changed.send_replace(());
        Ok(MachinesAnswer::Done)
    }

    /// Switches the machine reached as `name` on or off, ending, as it goes off, every link this daemon holds to it,
    /// and tells of it whether or not that changed anything, so that whoever asked hears how it stands.
    fn switch(&self, name: &str, on: bool) -> Result<(), String> {
        let _writing = lock(&self.writing);
        let mut reaches = files::read_reaches(&self.directory).map_err(said)?;
        let Some(reach) = reaches.iter_mut().find(|reach| reach.name == name) else {
            return Err(NOT_REACHED.to_owned());
        };
        let key = reach.key;
        if reach.off == on {
            reach.off = !on;
            files::write_reaches(&self.directory, reaches).map_err(said)?;
        }
        if !on {
            self.cut_links(key);
        }
        self.changed.send_replace(());
        Ok(())
    }

    /// Turns the agent link to the machine reached as `name` on or off, and tells of it whether or not that changed
    /// anything, so that whoever asked hears how it stands. A task delegated there before is left to go on.
    fn set_agent_link(&self, name: &str, on: bool) -> Result<(), String> {
        let _writing = lock(&self.writing);
        let mut reaches = files::read_reaches(&self.directory).map_err(said)?;
        let Some(reach) = reaches.iter_mut().find(|reach| reach.name == name) else {
            return Err(NOT_REACHED.to_owned());
        };
        if reach.agent_link != on {
            reach.agent_link = on;
            files::write_reaches(&self.directory, reaches).map_err(said)?;
        }
        self.changed.send_replace(());
        Ok(())
    }

    /// Whether this machine's agents may work on the machine reached as `name`, or `None` where none is reached so.
    pub(crate) fn agent_link(&self, name: &str) -> Result<Option<bool>, String> {
        let reaches = files::read_reaches(&self.directory).map_err(said)?;
        Ok(reaches.into_iter().find(|reach| reach.name == name).map(|reach| reach.agent_link))
    }

    async fn pair(&self, name: String, address: SocketAddr, code: &PairingCode) -> Result<MachinesAnswer, String> {
        named(&name)?;
        if address.port() == 0 {
            return Err("an address needs a port other than 0".to_owned());
        }
        if files::read_reaches(&self.directory).map_err(said)?.iter().any(|reach| reach.name == name) {
            return Err("this machine already reaches a machine by that name: forget that one first, with lithium \
                        pair --forget --reaches"
                .to_owned());
        }
        let own = self.key()?;
        let target = tokio::time::timeout(PAIRED_WITHIN, call(address, &own, &pre_shared_key(code)))
            .await
            .map_err(|_| format!("the daemon at {address} did not finish pairing within ten seconds"))??;
        let _writing = lock(&self.writing);
        let mut reaches = files::read_reaches(&self.directory).map_err(said)?;
        if reaches.iter().any(|reach| reach.name == name) {
            return Err("this machine came to reach another machine by that name as it paired".to_owned());
        }
        reaches.retain(|reach| reach.key != target);
        reaches.push(Reach::new(name, address, target));
        files::write_reaches(&self.directory, reaches).map_err(|error| {
            format!("the other machine allows this one, and this machine could not keep it: {error}")
        })?;
        self.changed.send_replace(());
        Ok(MachinesAnswer::Done)
    }

    /// Each machine of either list once, by its key: those reached, in their order, each with the name it is allowed
    /// under if it is, and then those only allowed, each machine allowed with how its links to this one stand; and the
    /// codes yet to be used.
    fn list(&self) -> Result<MachinesAnswer, String> {
        let reaches = files::read_reaches(&self.directory).map_err(said)?;
        let mut allowed = files::read_allowed(&self.directory).map_err(said)?;
        let stands = |allowed: Allowed| self.stands(allowed);
        let mut machines: Vec<Linked> = reaches
            .into_iter()
            .map(|reach| {
                let also = allowed.iter().position(|allowed| allowed.key == reach.key).map(|at| allowed.remove(at));
                let Reach { name, addresses, off, agent_link, .. } = reach;
                let reached = Reached { name, addresses, off, agent_link };
                Linked { reaches: Some(reached), allowed: also.map(stands) }
            })
            .collect();
        machines.extend(allowed.into_iter().map(|allowed| Linked { reaches: None, allowed: Some(stands(allowed)) }));
        Ok(MachinesAnswer::Machines { machines, codes: self.unused() })
    }

    /// Forgets the machine kept as `name` in the list `side`, and, `both_ways`, the machine of the same key in the
    /// other list too.
    fn forget(&self, name: &str, side: Side, both_ways: bool) -> Result<MachinesAnswer, String> {
        let Some(key) = self.key_of(side, name)? else {
            return Err("this machine has no machine by that name in that list".to_owned());
        };
        self.forget_key(key, side == Side::Reaches || both_ways, side == Side::Allowed || both_ways).map_err(said)?;
        Ok(MachinesAnswer::Done)
    }

    /// The key of the machine kept as `name` in the list `side`, if one is.
    fn key_of(&self, side: Side, name: &str) -> Result<Option<PublicKey>, String> {
        Ok(match side {
            Side::Reaches => files::read_reaches(&self.directory)
                .map_err(said)?
                .into_iter()
                .find(|reach| reach.name == name)
                .map(|reach| reach.key),
            Side::Allowed => files::read_allowed(&self.directory)
                .map_err(said)?
                .into_iter()
                .find(|allowed| allowed.name == name)
                .map(|allowed| allowed.key),
        })
    }

    /// Forgets the machine whose key is `key` from the machines this one reaches, if `from_reaches`, and from those it
    /// allows, if `from_allowed`, ending every link it holds to this one once it is no longer allowed.
    fn forget_key(&self, key: PublicKey, from_reaches: bool, from_allowed: bool) -> io::Result<()> {
        let _writing = lock(&self.writing);
        let mut reaches = files::read_reaches(&self.directory)?;
        let mut allowed = files::read_allowed(&self.directory)?;
        let (reached, was_allowed) = (reaches.len(), allowed.len());
        if from_reaches {
            reaches.retain(|reach| reach.key != key);
        }
        if from_allowed {
            allowed.retain(|allowed| allowed.key != key);
        }
        if reaches.len() < reached {
            files::write_reaches(&self.directory, reaches)?;
        }
        if allowed.len() < was_allowed {
            files::write_allowed(&self.directory, allowed)?;
            self.end_links(key);
        }
        self.changed.send_replace(());
        Ok(())
    }

    /// This machine's key, made the first time it is needed.
    fn key(&self) -> Result<PrivateKey, String> {
        let _writing = lock(&self.writing);
        if let Some(key) = files::read_key(&self.directory).map_err(said)? {
            return Ok(key);
        }
        let key = PrivateKey::generate().map_err(said)?;
        files::write_key(&self.directory, &key).map_err(said)?;
        Ok(key)
    }

    /// Listens for other machines at `place`, as `first`, the first try at it, left it, until `stop` ends, trying again
    /// while it cannot be listened at, and answers each connection, handing `serve` the connection each link carries,
    /// to serve as a client's. Every connection it accepted and has yet to hand on is ended, whatever stage its
    /// handshake is at, before it returns.
    async fn listen(
        self: Arc<Self>,
        place: Listen,
        first: Bound,
        serve: mpsc::UnboundedSender<DuplexStream>,
        stop: impl Future<Output = ()>,
    ) {
        let mut accepted = JoinSet::new();
        tokio::select! {
            () = self.answer_at(place, first, &serve, &mut accepted) => {}
            () = stop => {}
        }
        accepted.shutdown().await;
    }

    /// Listens at `place`, as [`Self::listen`] does, answering each connection on a task among `accepted`, for as long
    /// as the future runs.
    async fn answer_at(
        self: &Arc<Self>,
        place: Listen,
        first: Bound,
        serve: &mpsc::UnboundedSender<DuplexStream>,
        accepted: &mut JoinSet<()>,
    ) {
        let listener = match first {
            Ok((listener, _)) => listener,
            Err(why) => {
                eprintln!("lithiumd: {why}");
                loop {
                    tokio::time::sleep(LISTEN_AGAIN_AFTER).await;
                    if let Ok((listener, bound)) = place.bind().await {
                        self.bound(bound);
                        break listener;
                    }
                }
            }
        };
        loop {
            tokio::select! {
                incoming = listener.accept() => match incoming {
                    Ok((stream, _)) => {
                        let (machines, serve) = (self.clone(), serve.clone());
                        accepted.spawn(async move {
                            // A connection that has not finished its handshake in time is dropped, which closes it.
                            if let Ok(Ok(Some((channel, caller)))) =
                                tokio::time::timeout(HANDSHAKE_WITHIN, machines.hear(stream)).await
                            {
                                machines.serve_link(channel, caller, &serve);
                            }
                        });
                    }
                    Err(error) => {
                        eprintln!("lithiumd: accepting another machine's connection failed: {error}");
                        // Such failures, like running out of file descriptors, last a while; do not spin on them.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
                Some(_) = accepted.join_next() => {}
            }
        }
    }

    /// Hears a machine that pairs or links with this one: the link, and the key of the machine that holds it, once
    /// its handshake ends.
    async fn hear(&self, mut stream: TcpStream) -> io::Result<Option<(Channel, PublicKey)>> {
        match stream.read_u8().await? {
            PAIRING => self.paired(stream).await.map(|()| None),
            TAILNET_PAIRING if self.pairs_over_tailnet() => self.paired_over_tailnet(stream).await.map(|()| None),
            LINK => self.linked(stream).await,
            _ => Ok(None),
        }
    }

    /// Hears a machine that pairs with one of the codes made here, and grants it if it proves one. One that proves
    /// none is sent nothing.
    async fn paired(&self, mut stream: TcpStream) -> io::Result<()> {
        let first = read_frame(&mut stream, HANDSHAKE_FRAME).await?;
        let Some((psk, mut handshake)) = self.opened(&first)? else { return Ok(()) };
        write_handshake(&mut stream, &mut handshake).await?;
        let third = read_frame(&mut stream, HANDSHAKE_FRAME).await?;
        read_handshake(&mut handshake, &third)?;
        let caller = remote(&handshake)?;
        let mut transport = handshake.into_transport_mode().map_err(noise::failed)?;
        let answer = if self.grant(&psk, caller) { GRANTED } else { REFUSED };
        noise::write_transport(&mut stream, &mut transport, &[answer]).await?;
        stream.shutdown().await
    }

    /// The pre-shared key of the code still good with which `first`, a caller's first message, was made, and the
    /// handshake that read it.
    fn opened(&self, first: &[u8]) -> io::Result<Option<([u8; 32], snow::HandshakeState)>> {
        let mut codes = lock(&self.codes);
        let now = SystemTime::now();
        codes.retain(|code| code.expires > now);
        if codes.is_empty() {
            return Ok(None);
        }
        let own = self.key().map_err(io::Error::other)?;
        for code in codes.iter() {
            let mut handshake = noise::handshake(PAIRING, &own, &code.psk, false)?;
            if read_handshake(&mut handshake, first).is_ok() {
                return Ok(Some((code.psk, handshake)));
            }
        }
        Ok(None)
    }

    /// Uses the code whose pre-shared key is `psk`, allowing `caller` under the name the code was made for, and says
    /// whether it was allowed: not if the code was used meanwhile, the name taken by another machine, or the list
    /// could not be written.
    fn grant(&self, psk: &[u8; 32], caller: PublicKey) -> bool {
        let code = {
            let mut codes = lock(&self.codes);
            codes.iter().position(|code| &code.psk == psk).map(|at| codes.remove(at))
        };
        let Some(Code { name, expires, .. }) = code else { return false };
        // The code may have run out while the handshake that opened with it went on.
        if expires <= SystemTime::now() {
            return false;
        }
        let _writing = lock(&self.writing);
        let kept = files::read_allowed(&self.directory).and_then(|mut allowed| {
            if allowed.iter().any(|allowed| allowed.name == name && allowed.key != caller) {
                return Ok(false);
            }
            allowed.retain(|allowed| allowed.key != caller && allowed.name != name);
            allowed.push(Allowed { name, key: caller, access: Access::FullControl, last_connected: None });
            files::write_allowed(&self.directory, allowed).map(|()| true)
        });
        // The code is used whatever came of it.
        self.changed.send_replace(());
        kept.unwrap_or_else(|error| {
            eprintln!("lithiumd: cannot keep the pairing another machine made: {error}");
            false
        })
    }
}

/// Pairs with the daemon at `address`, as the machine whose key is `own`, proving `psk`, and returns the far
/// machine's key once it has allowed this one.
async fn call(address: SocketAddr, own: &PrivateKey, psk: &[u8; 32]) -> Result<PublicKey, String> {
    let failed = |error: io::Error| format!("pairing with the daemon at {address} failed: {error}");
    let mut stream = TcpStream::connect(address).await.map_err(|error| format!("cannot reach {address}: {error}"))?;
    let mut handshake = noise::handshake(PAIRING, own, psk, true).map_err(failed)?;
    stream.write_all(&[PAIRING]).await.map_err(failed)?;
    write_handshake(&mut stream, &mut handshake).await.map_err(failed)?;
    let second = match read_frame(&mut stream, HANDSHAKE_FRAME).await {
        Err(error) if matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset) => {
            return Err(format!(
                "the daemon at {address} took no pairing with that code: a code is good once, for five minutes"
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
    match noise::read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME).await.map_err(failed)?[..] {
        [GRANTED] => Ok(target),
        [REFUSED] => Err(format!(
            "the daemon at {address} refused the pairing: it allows another machine by the name its code was made \
             for, or could not keep the pairing"
        )),
        _ => Err(failed(io::Error::new(io::ErrorKind::InvalidData, "its answer is not a pairing's"))),
    }
}

fn named(name: &str) -> Result<(), String> {
    name_fault(name).map_or(Ok(()), |fault| Err(fault.to_owned()))
}

fn said(error: io::Error) -> String {
    error.to_string()
}

/// `time` in seconds since the Unix epoch, as the protocol says a time.
fn since_epoch(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A place at which the daemon listens for other machines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listen {
    /// An IP address and a port.
    At(SocketAddr),
    /// This machine's address on the tailnet, as its Tailscale gives it, at a port.
    Tailscale { port: u16 },
}

/// The word `LITHIUM_LISTEN` takes for this machine's address on the tailnet, alone for [`SHARED_PORT`] or followed by
/// a colon and another port.
pub(crate) const TAILSCALE: &str = "tailscale";

impl From<SocketAddr> for Listen {
    fn from(address: SocketAddr) -> Self {
        Self::At(address)
    }
}

/// A listener, and where it listens, or, for the log, why there is none yet.
type Bound = Result<(TcpListener, SocketAddr), String>;

impl Listen {
    /// A listener at this place, as [`Bound`] says.
    async fn bind(self) -> Bound {
        let cannot = |why: &dyn std::fmt::Display| match self {
            Self::At(address) => {
                format!("cannot listen for other machines at {address} yet, and will try again: {why}")
            }
            Self::Tailscale { .. } => format!(
                "cannot listen for other machines at this machine's Tailscale address yet, and will try again: {why}"
            ),
        };
        let address = match self {
            Self::At(address) => address,
            Self::Tailscale { port } => {
                let status = tailscale::status().await.map_err(|why| cannot(&why))?;
                // Its IPv4 address, as T3 Code takes only those.
                let address = status.addresses.into_iter().find(IpAddr::is_ipv4);
                SocketAddr::new(address.ok_or_else(|| cannot(&tailscale::Unavailable::NoAddress))?, port)
            }
        };
        let listener = TcpListener::bind(address).await.map_err(|error| cannot(&error))?;
        let bound = listener.local_addr().unwrap_or(address);
        Ok((listener, bound))
    }
}

/// The places at which other machines pair with this one: those `LITHIUM_LISTEN` names, separated by spaces or
/// commas, each an IP address and a port or [`TAILSCALE`], or none where it is unset.
pub fn listen_addresses() -> Result<Vec<Listen>, String> {
    let Some(listen) = std::env::var_os("LITHIUM_LISTEN") else { return Ok(Vec::new()) };
    let listen = listen.into_string().map_err(|_| "LITHIUM_LISTEN is not UTF-8")?;
    listen.split([' ', ',']).filter(|place| !place.is_empty()).map(listen_place).collect()
}

fn listen_place(place: &str) -> Result<Listen, String> {
    let port = match place.strip_prefix(TAILSCALE) {
        Some("") => Some(Ok(SHARED_PORT)),
        Some(port) => port.strip_prefix(':').map(str::parse),
        None => None,
    };
    match port {
        Some(Ok(port)) => Ok(Listen::Tailscale { port }),
        _ => place.parse().map(Listen::At).map_err(|_| {
            format!(
                "LITHIUM_LISTEN holds {place:?}, which is not an IP address and a port, as 192.0.2.7:7300 or \
                 [2001:db8::7]:7300, nor {TAILSCALE} or {TAILSCALE}:<port>, for this machine's Tailscale address"
            )
        }),
    }
}
