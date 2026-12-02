//! The group of machines this one belongs to, as the protocol crate's `machines` documentation describes it: the codes
//! this daemon makes, kept in memory alone, listed while they are good and unused, and revoked on request; the
//! listeners at which other machines pair with this one, link to it, and exchange rosters with it; the pairing this
//! daemon makes with another's code, and the pairing over Tailscale, as [`tailnet`] says, each of which makes the other
//! machine a member; the roster, kept in `machines` in the state directory, as [`files`] says, whose one rule
//! [`roster`] holds, and which changes here alone and only as [`Machines::rewrite`] changes it, which ends every link
//! to and from a machine that leaves the group, tells the clients following the list, and exchanges with each member
//! not yet given the change; the exchanges, as [`exchange`] says; the links, as [`link`] says, with whether one stands
//! now between each member and this machine; the switching of a member off, which leaves this daemon no link to it;
//! how other machines can reach this one, which has the daemon listen or not, and from which this machine's own
//! entry takes where it listens, as [`reachable`] says; and the group's agent links, each machine's kept by it alone and
//! read of a member, or set on it, only by asking it, as [`agent_links`] says.

mod agent_links;
mod exchange;
mod files;
mod link;
mod noise;
mod reachable;
mod roster;
mod tailnet;
#[cfg(test)]
mod tests;

pub(crate) use link::{Channel, NoLink, carry};
pub(crate) use reachable::stored_reachability;

use crate::tailscale;
use exchange::{Exchanges, Grouped};
use lithium_protocol::machines::{
    GRANTED, GROUP, HANDSHAKE_FRAME, LINK, MachinesAnswer, MachinesRequest, Member, PAIRING, PairingCode, REFUSED,
    SHARED_PORT, TAILNET_PAIRING, UnusedCode, name_fault,
};
use noise::{PrivateKey, PublicKey, pre_shared_key, read_frame, read_handshake, remote, write_handshake};
use roster::{Naming, Roster, TAKEN};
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

/// What a request that names no member is refused with.
const NOT_A_MEMBER: &str = "this machine's group has no machine by that name";

/// How long a code is good for once it is made.
const CODE_LIFETIME: Duration = Duration::from_secs(5 * 60);

/// How long a connection another machine opens has to finish its handshake, whatever its kind.
const HANDSHAKE_WITHIN: Duration = Duration::from_secs(5);

/// How long this daemon gives a pairing it makes, from dialing to the answer.
const PAIRED_WITHIN: Duration = Duration::from_secs(10);

/// How long the daemon waits before it tries again to listen at an address it could not, as one Tailscale has yet
/// to bring up.
const LISTEN_AGAIN_AFTER: Duration = Duration::from_secs(5);

/// This machine's group, the codes it has made, and its links.
pub(crate) struct Machines {
    directory: PathBuf,
    lifetime: Duration,
    /// The codes made and not yet used, each good until its time by the wall clock, which goes on while the machine
    /// sleeps.
    codes: Mutex<Vec<Code>>,
    /// The number of the last code made.
    coded: AtomicU64,
    /// Held while the key is made, and while the roster is read and written again.
    writing: Mutex<()>,
    /// The addresses the daemon listens at now.
    listening: Mutex<Vec<SocketAddr>>,
    /// The links members hold to this one, by the key of the member that holds each.
    links: Mutex<Vec<(PublicKey, JoinHandle<()>)>>,
    /// The links this daemon holds to members, and those it is making, by the key of the member each is to: what ends
    /// each once dropped, whoever carries it.
    held: Mutex<Vec<(PublicKey, oneshot::Sender<()>)>>,
    /// The members being switched off now, by their names, from before the tasks delegated to each are told to stop
    /// until it is off.
    going_off: Mutex<Vec<String>>,
    /// Each member a link stands with now, either way, with how many, kept nowhere else.
    seen: Mutex<Vec<link::Seen>>,
    /// Told each time the roster changes, a code is made, used, or revoked, and a link comes to stand with a member
    /// where none stood or the last that stood ends, so that a client following the list shows the group and the codes
    /// as they are.
    changed: watch::Sender<()>,
    /// How other machines can reach this one.
    reachable: reachable::Setting,
    exchanges: Exchanges,
    /// What the log last said of the links this daemon made to each member that failed, by the member's name.
    dialed: link::Failures,
    /// What the log last said of the connections other machines made to this one that failed, by the address each
    /// came from.
    answered: link::Failures,
}

/// What came of a client's request: an answer, or, for a link, the link made.
pub(crate) enum Answered {
    Said(MachinesAnswer),
    Linked(Channel),
}

/// What a change to the roster came to.
struct Rewritten<T> {
    /// What the change gave.
    value: T,
    /// The roster after it.
    roster: Roster,
    /// The number of the roster present after it.
    present: u64,
    /// Whether it changed anything kept.
    changed: bool,
}

/// What a connection another machine opened came to, once its handshake ended.
enum Heard {
    /// A link from a member, with its key.
    Link(Channel, PublicKey),
    /// A connection between members.
    Group(Grouped),
    /// A pairing, which ends with its handshake, or a connection refused.
    Nothing,
}

/// A member being switched off, which [`Machines::going_off`] says of it for as long as this lasts.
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
            changed: watch::channel(()).0,
            reachable: reachable::Setting::default(),
            exchanges: Exchanges::default(),
            dialed: link::Failures::default(),
            answered: link::Failures::default(),
        }
    }

    /// What tells of each change to what [`Self::told`] gives from now on.
    pub(crate) fn follow(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    /// The group, as the daemon tells its local clients of it, and as [`MachinesRequest::List`] answers it: each
    /// member, where the group dials this machine, and each code yet to be used; or why the roster cannot be read.
    pub(crate) fn told(&self) -> Result<lithium_protocol::DaemonMessage, String> {
        match self.list()? {
            MachinesAnswer::Machines { members, dialed_at, codes } => {
                Ok(lithium_protocol::DaemonMessage::Machines { members, dialed_at, codes })
            }
            _ => unreachable!("a list answers with the group"),
        }
    }

    /// Each other member of the group, as [`Self::told`] lists them.
    pub(crate) fn members(&self) -> Result<Vec<Member>, String> {
        match self.list()? {
            MachinesAnswer::Machines { members, .. } => Ok(members),
            _ => unreachable!("a list answers with the group"),
        }
    }

    /// Whether the member `name` is being switched off now: the tasks delegated to it are being told to stop, and it
    /// is not yet off.
    pub(crate) fn going_off(&self, name: &str) -> bool {
        lock(&self.going_off).iter().any(|going| going == name)
    }

    /// Carries out `request` from a local client. Before a member is switched off, `telling` tells it to stop the
    /// tasks delegated to it, given its name, and says how many it took the stop of and how many it did not, within a
    /// time it bounds.
    pub(crate) async fn answer(
        self: &Arc<Self>,
        request: MachinesRequest,
        telling: impl AsyncFnOnce(&str) -> (u32, u32),
    ) -> Answered {
        let answer = match request {
            MachinesRequest::Allow { name } => self.allow(name),
            MachinesRequest::Pair { name, address, code } => self.pair(name, address, &code).await,
            MachinesRequest::List => self.list(),
            MachinesRequest::Forget { name } => self.forget(&name),
            MachinesRequest::Link { name } => {
                return self.link(&name).await.map_or_else(|none| Answered::Said(none.for_user()), Answered::Linked);
            }
            MachinesRequest::Tailnet => self.tailnet().await,
            MachinesRequest::Refresh => {
                self.exchange_with_all(true);
                self.tailnet().await
            }
            MachinesRequest::PairTailnet { device, name, port } => {
                self.pair_tailnet(&device, name, port.unwrap_or(SHARED_PORT)).await
            }
            MachinesRequest::Reachability => Ok(self.reachability_answer()),
            MachinesRequest::SetReachability { by } => self.set_reachability(by).await,
            MachinesRequest::Switch { name, on: true } => {
                self.switch(&name, true).map(|()| MachinesAnswer::Switched { told: 0, not_told: 0 })
            }
            MachinesRequest::Switch { name, on: false } => {
                match self.roster().map(|roster| roster.member(&name).is_some()) {
                    Ok(true) => {
                        let _going = GoingOff::begin(self, &name);
                        let (told, not_told) = telling(&name).await;
                        self.switch(&name, false).map(|()| MachinesAnswer::Switched { told, not_told })
                    }
                    Ok(false) => Err(NOT_A_MEMBER.to_owned()),
                    Err(why) => Err(why),
                }
            }
            MachinesRequest::AgentLinks { machine } => self.agent_links(machine.as_deref()).await,
            MachinesRequest::SetAgentLink { from, to, on } => {
                self.set_agent_link(from.as_deref(), to.as_deref(), on).await
            }
            MachinesRequest::Revoke { code } => self.revoke(code),
        };
        Answered::Said(answer.unwrap_or_else(|reason| MachinesAnswer::Refused { reason }))
    }

    fn allow(&self, name: String) -> Result<MachinesAnswer, String> {
        named(&name)?;
        if self.roster()?.member(&name).is_some() {
            return Err(TAKEN.to_owned());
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

    /// Switches the member `name` on or off, ending, as it goes off, every link this daemon holds to it, and tells of
    /// it whether or not that changed anything, so that whoever asked hears how it stands.
    fn switch(&self, name: &str, on: bool) -> Result<(), String> {
        let key = self.change(|roster| {
            let (key, local) = roster.member_mut(name).ok_or(NOT_A_MEMBER)?;
            local.off = !on;
            Ok(key)
        })?;
        if !on {
            self.cut_links(key);
        }
        Ok(())
    }

    /// Whether this machine's agents may work on the member `name`, or `None` where no member is named so.
    pub(crate) fn agent_link(&self, name: &str) -> Result<Option<bool>, String> {
        Ok(self.roster()?.member(name).map(|(_, local)| local.agent_link))
    }

    async fn pair(&self, name: String, address: SocketAddr, code: &PairingCode) -> Result<MachinesAnswer, String> {
        named(&name)?;
        if address.port() == 0 {
            return Err("an address needs a port other than 0".to_owned());
        }
        if self.roster()?.member(&name).is_some() {
            return Err(TAKEN.to_owned());
        }
        let own = self.key()?;
        let target = tokio::time::timeout(PAIRED_WITHIN, call(address, &own, &pre_shared_key(code)))
            .await
            .map_err(|_| format!("the daemon at {address} did not finish pairing within ten seconds"))??;
        self.change(|roster| {
            roster.join(target, Naming::Typed(name), Some(address)).map_err(|_| {
                "the other machine keeps this one, and this machine came to have another machine by that name as it \
                 paired"
                    .to_owned()
            })
        })?;
        Ok(MachinesAnswer::Done)
    }

    /// The group as it stands: each member, with whether a link stands with it now, where the group dials this
    /// machine, and the codes yet to be used.
    fn list(&self) -> Result<MachinesAnswer, String> {
        let roster = self.roster()?;
        let members = roster
            .members()
            .map(|(entry, local)| Member {
                name: local.name.clone(),
                addresses: entry.dialed_at(),
                listens_nowhere: entry.listens_nowhere(),
                off: local.off,
                agent_link: local.agent_link,
                connected: self.standing(&entry.key),
                last_connected: local.last_connected,
            })
            .collect();
        let own = files::read_key(&self.directory).map_err(said)?.map(|key| key.public());
        let here = own.and_then(|own| roster.of(&own)).filter(|kept| !kept.entry.removed);
        let dialed_at = here.map_or_else(Vec::new, |kept| kept.entry.dialed_at());
        Ok(MachinesAnswer::Machines { members, dialed_at, codes: self.unused() })
    }

    /// Removes the member `name` from the group, and tells it so, once, where it can be dialed and is switched on.
    fn forget(&self, name: &str) -> Result<MachinesAnswer, String> {
        let (key, told_at) = self.change(|roster| {
            let (entry, local) = roster.member(name).ok_or(NOT_A_MEMBER)?;
            let (key, told_at) = (entry.key, if local.off { Vec::new() } else { entry.dialed_at() });
            roster.remove(key);
            Ok((key, told_at))
        })?;
        self.tell_removed(key, told_at);
        Ok(MachinesAnswer::Done)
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

    /// The roster as it is kept.
    fn roster(&self) -> Result<Roster, String> {
        files::read_group(&self.directory).map(Roster::new).map_err(said)
    }

    /// Changes the roster by `change`, the one way it changes: with this machine's own entry taking where it listens,
    /// as [`reachable`] says, kept where anything changed, and the clients following the list told, every link to and
    /// from a machine that is no longer a member ended, and, where an entry changed, an exchange asked for with each
    /// member yet to be given the roster now present. Where `change` refuses, or the roster cannot be kept, nothing
    /// changes.
    fn rewrite<T>(&self, change: impl FnOnce(&mut Roster) -> Result<T, String>) -> Result<Rewritten<T>, String> {
        let (rewritten, gone, revised) = {
            let _writing = lock(&self.writing);
            let before = self.roster()?;
            let mut roster = before.clone();
            let value = change(&mut roster)?;
            self.take_where_listening(&mut roster)?;
            let changed = roster != before;
            if changed {
                files::write_group(&self.directory, roster.kept()).map_err(said)?;
            }
            let revised = !roster.holds_exactly(&before.entries());
            let present = if revised { self.exchanges.revise() } else { self.exchanges.present() };
            let members = roster.member_keys();
            let gone: Vec<PublicKey> = before.member_keys().into_iter().filter(|key| !members.contains(key)).collect();
            (Rewritten { value, roster, present, changed }, gone, revised)
        };
        for key in gone {
            self.cut_links(key);
            self.end_links(key);
        }
        if rewritten.changed {
            self.changed.send_replace(());
        }
        if revised {
            self.exchange_with_all(false);
        }
        Ok(rewritten)
    }

    /// Changes the roster as [`Self::rewrite`] does, for a client's request, which tells the clients following the
    /// list whether or not it changed anything, so that whoever asked hears how it stands.
    fn change<T>(&self, change: impl FnOnce(&mut Roster) -> Result<T, String>) -> Result<T, String> {
        let rewritten = self.rewrite(change)?;
        if !rewritten.changed {
            self.changed.send_replace(());
        }
        Ok(rewritten.value)
    }

    /// Listens for other machines at `place`, as `first`, the first try at it, left it, until `stop` ends, trying again
    /// while it cannot be listened at, and answers each connection, handing `serve` the connection each link carries,
    /// to serve as a client's. Every connection it accepted and has yet to hand on is ended, whatever stage it is at,
    /// before it returns.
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
                    Ok((stream, from)) => {
                        let (machines, serve) = (self.clone(), serve.clone());
                        accepted.spawn(async move {
                            let from = from.ip().to_string();
                            // A connection that has not finished its handshake in time is dropped, which closes it.
                            let failed = match tokio::time::timeout(HANDSHAKE_WITHIN, machines.hear(stream)).await {
                                Ok(Ok(Heard::Link(channel, caller))) => {
                                    return machines.serve_link(channel, caller, &serve);
                                }
                                Ok(Ok(Heard::Group(grouped))) => return machines.serve_group(grouped).await,
                                Ok(Ok(Heard::Nothing)) => return,
                                Ok(Err(error)) => format!("a connection from {from} failed: {error}"),
                                Err(_) => format!(
                                    "a connection from {from} did not finish its handshake within {} seconds",
                                    HANDSHAKE_WITHIN.as_secs()
                                ),
                            };
                            machines.answered.failed(&from, failed);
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

    /// Hears a machine that pairs with this one, links to it, or exchanges with it, until its handshake ends.
    async fn hear(&self, mut stream: TcpStream) -> io::Result<Heard> {
        Ok(match stream.read_u8().await? {
            PAIRING => self.paired(stream).await.map(|()| Heard::Nothing)?,
            TAILNET_PAIRING if self.pairs_over_tailnet() => {
                self.paired_over_tailnet(stream).await.map(|()| Heard::Nothing)?
            }
            LINK => self.linked(stream).await?.map_or(Heard::Nothing, |(channel, caller)| Heard::Link(channel, caller)),
            GROUP => self.grouped(stream).await?.map_or(Heard::Nothing, Heard::Group),
            _ => Heard::Nothing,
        })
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

    /// Uses the code whose pre-shared key is `psk`, making `caller` a member under the name the code was made for, or
    /// that name numbered where a member has come to have it meanwhile, or by the name it has where it is a member
    /// already, and says whether it is one: not if the code was used meanwhile, or the roster could not be kept.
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
        // The code is used whatever came of it, which the change tells.
        let kept = self.change(|roster| roster.join(caller, Naming::Found(name), None).map_err(str::to_owned));
        kept.map(|_| true).unwrap_or_else(|error| {
            eprintln!("lithiumd: cannot keep the pairing another machine made: {error}");
            false
        })
    }
}

/// Pairs with the daemon at `address`, as the machine whose key is `own`, proving `psk`, and returns the far
/// machine's key once it keeps this one as a member.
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
            "the daemon at {address} refused the pairing: it could not keep this machine as a member of its group"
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
