//! Reaching a daemon at one of the addresses it may have, and proving each side's key to the other.

use crate::noise::{self, PrivateKey, PublicKey, read_handshake};
use std::io;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::Instant;

/// For each address, from dialing to the end of the handshake.
pub const LINKED_WITHIN: Duration = Duration::from_secs(10);

/// How long an address has to connect before the next is tried beside it.
const BESIDE_AFTER: Duration = Duration::from_millis(150);

pub enum Fault {
    Unreached(io::Error),
    Failed(io::Error),
    /// As a machine does that does not allow this one.
    NotAllowed,
    /// The group can tell us about a member before it tells that member about us.
    Joining,
    /// Took longer than [`LINKED_WITHIN`].
    Silent,
}

/// The smallest message goes out as it is written. Otherwise the system holds one back until the other machine has
/// acknowledged the message before it, which it puts off for up to 40 ms.
pub fn send_at_once(stream: &TcpStream) {
    // Fails only on a connection already broken, which the next read or write says.
    let _ = stream.set_nodelay(true);
}

/// Makes a connection to one of a machine's addresses, each of which may answer or not from where this machine is now,
/// and gives the address with what `handshake` made of it, or why each address failed. A refusal is given alone.
///
/// `first` is tried before the rest of `listed`. Nothing is sent to an address but the one that connects first, so an
/// invitation goes to no other.
pub async fn dial_any<T, F: Future<Output = Result<T, Fault>>>(
    listed: &[SocketAddr],
    first: Option<SocketAddr>,
    handshake: impl Fn(TcpStream) -> F,
) -> Result<(SocketAddr, T), Vec<(SocketAddr, Fault)>> {
    dial(listed, first, handshake, None).await
}

/// Time spent waiting across all addresses. A race for the first TCP connection counts once, and every handshake
/// counts, even one that timed out before another address answered.
#[derive(Default)]
pub struct DialTimes {
    pub tcp: Duration,
    pub handshake: Duration,
    pub handshake_count: usize,
}

async fn measured<T>(total: Option<&mut Duration>, work: impl Future<Output = T>) -> T {
    let Some(total) = total else { return work.await };
    // Count the unfinished wait too when another attempt answers first.
    struct Wait<'a>(&'a mut Duration, Instant);
    impl Drop for Wait<'_> {
        fn drop(&mut self) {
            *self.0 += self.1.elapsed();
        }
    }
    let _wait = Wait(total, Instant::now());
    work.await
}

pub(crate) async fn dial<T, F: Future<Output = Result<T, Fault>>>(
    listed: &[SocketAddr],
    first: Option<SocketAddr>,
    handshake: impl Fn(TcpStream) -> F,
    mut times: Option<&mut DialTimes>,
) -> Result<(SocketAddr, T), Vec<(SocketAddr, Fault)>> {
    let mut untried = listed.to_vec();
    untried.sort_by_key(|address| Some(*address) != first);
    let (mut tried, mut refused) = (Vec::new(), None);
    loop {
        let tcp = times.as_deref_mut().map(|times| &mut times.tcp);
        let connecting = first_to_connect(&mut untried, &mut tried);
        let Some((address, stream, until)) = measured(tcp, connecting).await else { break };
        let greeting = times.as_deref_mut().map(|times| {
            times.handshake_count += 1;
            &mut times.handshake
        });
        let answer = tokio::time::timeout_at(until, handshake(stream));
        match measured(greeting, answer).await.unwrap_or(Err(Fault::Silent)) {
            Ok(linked) => return Ok((address, linked)),
            Err(Fault::NotAllowed) => {
                refused = Some(address);
                // The rest are the same machine, which would refuse again. But an address can have passed to another
                // machine, so one that was only quicker does not speak for those listed before it.
                let before = listed.iter().take_while(|listed| **listed != address);
                untried = before.filter(|address| untried.contains(address)).copied().collect();
            }
            Err(fault) => tried.push((address, fault)),
        }
    }
    Err(refused.map_or(tried, |address| vec![(address, Fault::NotAllowed)]))
}

/// The first of `untried` to connect, with the time its handshake has until. Each address is given a moment before the
/// next is tried beside it. Takes out of `untried` that one and those that failed, leaving those it gave up on.
async fn first_to_connect(
    untried: &mut Vec<SocketAddr>,
    tried: &mut Vec<(SocketAddr, Fault)>,
) -> Option<(SocketAddr, TcpStream, Instant)> {
    // Dropped, it closes every connection not returned.
    let mut connecting = JoinSet::new();
    loop {
        // Those being tried are always the first of them.
        let next = untried.get(connecting.len()).copied();
        if let Some(address) = next {
            connecting.spawn(async move {
                let until = Instant::now() + LINKED_WITHIN;
                let connected = tokio::time::timeout_at(until, TcpStream::connect(address)).await;
                (address, until, connected.map_or(Err(Fault::Silent), |made| made.map_err(Fault::Unreached)))
            });
        }
        let wait = if next.is_some() { BESIDE_AFTER } else { LINKED_WITHIN };
        let Ok(ended) = tokio::time::timeout(wait, connecting.join_next()).await else { continue };
        // An attempt is cancelled only as the daemon ends, when no connection is of use.
        let (address, until, connected) = ended?.ok()?;
        untried.retain(|untried| *untried != address);
        match connected {
            Ok(stream) => {
                send_at_once(&stream);
                return Some((address, stream, until));
            }
            Err(fault) => tried.push((address, fault)),
        }
    }
}

/// A machine that closes the handshake has not taken this one, as one of whose group this is not a member does, and as
/// one of an earlier Lithium that knows no such connection does.
pub async fn handshake(
    first: u8,
    mut stream: TcpStream,
    own: &PrivateKey,
    target: &PublicKey,
) -> Result<(TcpStream, snow::TransportState), Fault> {
    let mut handshake = noise::known_handshake(first, own, Some(target)).map_err(Fault::Failed)?;
    let second = noise::first_reply(&mut stream, first, &mut handshake)
        .await
        .map_err(Fault::Failed)?
        .ok_or(Fault::NotAllowed)?;
    read_handshake(&mut handshake, &second).map_err(Fault::Failed)?;
    let transport = handshake.into_transport_mode().map_err(|error| Fault::Failed(noise::failed(error)))?;
    Ok((stream, transport))
}
