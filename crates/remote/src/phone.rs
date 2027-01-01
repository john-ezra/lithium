//! How a phone pairs with a daemon and connects to it. The phone's half is here whole. The daemon's is its own, since
//! it decides which phones it takes.

use crate::dial::{DialTimes, Fault, dial, dial_any, handshake};
use crate::noise::{
    self, PrivateKey, PublicKey, pre_shared_key, read_handshake, read_transport, receive, remote, send,
    write_handshake, write_transport,
};
use lithium_protocol::machines::{GRANTED, HANDSHAKE_FRAME, PHONE, PHONE_LEAVING, PHONE_PAIRING, PairingLink, REFUSED};
use serde::{Deserialize, Serialize};
use std::io;
use std::net::SocketAddr;
use std::pin::pin;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};

/// What a phone that has proved the code sends.
#[derive(Serialize, Deserialize)]
pub struct Introduction {
    /// The phone's own name for itself.
    pub name: String,
}

/// What the daemon answers.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Introduced {
    Welcome(Welcome),
    /// Keeping nothing of the phone, though the code is used. The reason is for the phone to show.
    Refused {
        reason: String,
    },
}

/// Sent once the daemon keeps the phone's key.
#[derive(Serialize, Deserialize)]
pub struct Welcome {
    /// The machine's name, for the phone to show.
    pub name: String,
    /// Where the phone can reach it from now on.
    pub addresses: Vec<SocketAddr>,
}

/// What a phone keeps of a pairing. Its key is made for this daemon alone.
pub struct Paired {
    pub own: PrivateKey,
    pub daemon: PublicKey,
    pub welcome: Welcome,
}

pub enum Connected {
    Taken((TcpStream, snow::TransportState)),
    /// The daemon held this phone's key until its user removed the phone.
    Removed,
}

/// Every address that was tried, and what came of it.
pub type Tried = Vec<(SocketAddr, Fault)>;

pub enum Unpaired {
    Unreached(Tried),
    /// By the daemon, with its reason.
    Refused(String),
}

/// [`Fault::NotAllowed`] is a code that was used, or taken back, or ran out.
pub async fn pair(link: &PairingLink, name: String) -> Result<Paired, Unpaired> {
    let addresses: Vec<_> = std::iter::once(link.address).chain(link.alternates.iter().copied()).collect();
    let own =
        PrivateKey::generate().map_err(|error| Unpaired::Unreached(vec![(link.address, Fault::Failed(error))]))?;
    let introduction = Introduction { name };
    let psk = pre_shared_key(&link.code);
    let introduce = async |mut stream: TcpStream| {
        let mut handshake = noise::handshake(PHONE_PAIRING, &own, &psk, true)?;
        let Some(second) = noise::first_reply(&mut stream, PHONE_PAIRING, &mut handshake).await? else {
            return Ok(None);
        };
        read_handshake(&mut handshake, &second)?;
        let daemon = remote(&handshake)?;
        write_handshake(&mut stream, &mut handshake).await?;
        let mut transport = handshake.into_transport_mode().map_err(noise::failed)?;
        send(&mut stream, &mut transport, &introduction).await?;
        let answer = receive::<Introduced>(&mut stream, &mut transport).await?;
        Ok(Some((daemon, answer.ok_or_else(|| io::Error::other("its answer could not be read"))?)))
    };
    let introduce = |stream| async {
        let met: io::Result<_> = introduce(stream).await;
        met.map_err(Fault::Failed)?.ok_or(Fault::NotAllowed)
    };
    let (_, (daemon, answer)) = dial_any(&addresses, None, introduce).await.map_err(Unpaired::Unreached)?;
    match answer {
        Introduced::Welcome(welcome) => Ok(Paired { own, daemon, welcome }),
        Introduced::Refused { reason } => Err(Unpaired::Refused(reason)),
    }
}

/// A fresh socket can get through while the first waits for a lost packet to be sent again.
const SECOND_AFTER: Duration = Duration::from_millis(300);

pub struct ConnectionTimes {
    /// From the start of the first attempt. The two waits overlap.
    pub elapsed: Duration,
    pub first: DialTimes,
    pub second: Option<DialTimes>,
    pub result_from_second: bool,
}

/// Tries `last` before the other `addresses`. Only an already paired phone can try twice. The first authenticated
/// answer, including a removal, settles it. Both attempts end before the caller can open a stream.
pub async fn connect(
    own: &PrivateKey,
    daemon: &PublicKey,
    addresses: &[SocketAddr],
    last: Option<SocketAddr>,
) -> (Result<(SocketAddr, Connected), Tried>, ConnectionTimes) {
    let greet = |stream| async {
        let (mut stream, mut transport) = handshake(PHONE, stream, own, daemon).await?;
        let said = read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME).await.map_err(Fault::Failed)?;
        match said[..] {
            [GRANTED] => Ok(Connected::Taken((stream, transport))),
            [REFUSED] => Ok(Connected::Removed),
            _ => Err(Fault::Failed(io::Error::other("its answer could not be read"))),
        }
    };
    let start = Instant::now();
    let mut first = DialTimes::default();
    let mut second = None;
    let (result, result_from_second) = {
        let mut one = pin!(dial(addresses, last, greet, Some(&mut first)));
        if let Ok(result) = timeout(SECOND_AFTER, &mut one).await {
            (result, false)
        } else {
            let mut two = pin!(dial(addresses, last, greet, Some(second.insert(DialTimes::default()))));
            tokio::select! {
                biased;
                done = &mut one => if done.is_ok() { (done, false) } else { (two.await, true) },
                done = &mut two => if done.is_ok() { (done, true) } else { (one.await, false) },
            }
        }
    };
    (result, ConnectionTimes { elapsed: start.elapsed(), first, second, result_from_second })
}

/// Has the daemon remove this phone, which the handshake alone names. `Ok` once it has.
pub async fn leave(own: &PrivateKey, daemon: &PublicKey, addresses: &[SocketAddr]) -> Result<(), Tried> {
    let ask = |stream| async {
        let (mut stream, mut transport) = handshake(PHONE_LEAVING, stream, own, daemon).await?;
        write_transport(&mut stream, &mut transport, &[]).await.map_err(Fault::Failed)?;
        match read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME).await.map_err(Fault::Failed)?[..] {
            [GRANTED] => Ok(()),
            _ => Err(Fault::Failed(io::Error::other("its answer could not be read"))),
        }
    };
    dial_any(addresses, None, ask).await.map(|_| ())
}
