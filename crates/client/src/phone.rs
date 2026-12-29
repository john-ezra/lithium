//! An app on a phone, which has no daemon of its own. It pairs with one machine's daemon and works through it, over one
//! encrypted connection that every link and every request shares as a stream of its own.
//!
//! Nothing here starts a program or looks for a daemon on the phone.

use crate::link::{ConnectFailure, Outage};
use lithium_protocol::machines::{name_fault, read_phone_link};
use lithium_remote::dial::Fault;
use lithium_remote::noise::{PrivateKey, PublicKey, hex, parse_hex};
use lithium_remote::phone::{self, Connected, Paired, Tried, Unpaired};
use lithium_remote::streams::{Streams, carry};
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::io::DuplexStream;
use tokio::sync::Mutex;
use tokio::task::AbortHandle;

/// What the phone keeps of a pairing, in its keychain, and gives [`crate::client::Client::start_paired`] each time it
/// starts. Its `Debug` shows neither key.
#[derive(Clone, PartialEq, Eq)]
pub struct PairedDaemon {
    /// The machine's name, as it gave it.
    pub name: String,
    /// Each an IP address and a port, tried in order.
    pub addresses: Vec<String>,
    pub daemon_key: String,
    /// The phone's own, made for this daemon alone. Whoever has it can work as this phone.
    pub private_key: String,
}

impl fmt::Debug for PairedDaemon {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { name, addresses, .. } = self;
        formatter.debug_struct("PairedDaemon").field("name", name).field("addresses", addresses).finish_non_exhaustive()
    }
}

/// Pairs with the machine that made `link`, with `lithium pair --phone`, telling it the phone's own `name`, which the
/// machine keeps it under where its user gave it no other. Waits for
/// the machine, so an app calls it away from the thread it draws on. The error is in words for the user, and never
/// holds the link.
pub fn pair(link: &str, name: &str) -> Result<PairedDaemon, String> {
    let link = read_phone_link(link)?;
    let name = name.trim();
    if let Some(fault) = name_fault(name) {
        return Err(fault.to_owned());
    }
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
    let runtime = runtime.map_err(|error| error.to_string())?;
    let Paired { own, daemon, welcome } =
        runtime.block_on(phone::pair(&link, name.to_owned())).map_err(|unpaired| match unpaired {
            Unpaired::Refused(reason) => reason,
            Unpaired::Unreached(tried) if matches!(tried.first(), Some((_, Fault::NotAllowed))) => {
                "The machine did not take this link. Each works once, for five minutes. Make another with lithium pair \
                 --phone."
                    .to_owned()
            }
            Unpaired::Unreached(tried) => unreached("the machine", &tried),
        })?;
    // The addresses in the link, one of which worked, where the machine names none.
    let linked = || std::iter::once(link.address).chain(link.alternates.iter().copied()).collect();
    let addresses: Vec<_> = if welcome.addresses.is_empty() { linked() } else { welcome.addresses };
    Ok(PairedDaemon {
        name: welcome.name,
        addresses: addresses.iter().map(SocketAddr::to_string).collect(),
        daemon_key: hex(&daemon.0),
        private_key: hex(&own.0),
    })
}

/// The user is waiting for the phone to forget the machine, and it does whatever the machine says.
const FORGOTTEN_WITHIN: Duration = Duration::from_secs(5);

/// Has the machine remove this phone, as `lithium pair --forget-phone` there does, where the phone's user forgets it:
/// whether the machine said it has. Where it did not within a few seconds, as when it is out of reach, it may go on
/// listing the phone, and the app forgets it all the same. Waits for the machine, as [`pair`] does. An app closes its
/// [`crate::client::Client`] first, which would otherwise be told that the phone was removed.
pub fn tell_forgotten(paired: &PairedDaemon) -> bool {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
    let (Ok(remote), Ok(runtime)) = (Remote::try_from(paired.clone()), runtime) else { return false };
    let told = phone::leave(&remote.own, &remote.daemon, &remote.addresses);
    runtime.block_on(async { tokio::time::timeout(FORGOTTEN_WITHIN, told).await }).is_ok_and(|told| told.is_ok())
}

/// The one connection to the paired daemon, made when a stream is first asked for and again after it breaks.
pub(crate) struct Remote {
    pub(crate) name: String,
    own: PrivateKey,
    daemon: PublicKey,
    addresses: Vec<SocketAddr>,
    connection: Mutex<Connection>,
}

#[derive(Default)]
struct Connection {
    live: Option<(Streams, AbortHandle)>,
    last: Option<SocketAddr>,
    /// When the last attempt failed, and why.
    failed: Option<(Instant, Outage, String)>,
}

/// Ends the whole connection a stream is on, where the daemon has stopped answering on it. The next stream asked for
/// makes another.
pub(crate) struct Carrying(AbortHandle);

impl Carrying {
    pub(crate) fn end(&self) {
        self.0.abort();
    }
}

impl TryFrom<PairedDaemon> for Remote {
    type Error = String;

    fn try_from(kept: PairedDaemon) -> Result<Self, String> {
        let damaged = || "What this phone kept of its pairing cannot be read. Pair it again.".to_owned();
        let PairedDaemon { name, addresses, daemon_key, private_key } = kept;
        let addresses: Result<Vec<_>, _> = addresses.iter().map(|address| address.parse()).collect();
        Ok(Self {
            name,
            own: PrivateKey(parse_hex(&private_key).ok_or_else(damaged)?),
            daemon: PublicKey(parse_hex(&daemon_key).ok_or_else(damaged)?),
            addresses: addresses.map_err(|_| damaged())?,
            connection: Mutex::default(),
        })
    }
}

impl Remote {
    /// Whoever asks while another is dialing waits for that attempt and shares what comes of it, so that a daemon out of
    /// reach is dialed once and not once for each link.
    pub(crate) async fn open(&self) -> Result<(DuplexStream, Carrying), ConnectFailure> {
        let asked = Instant::now();
        let mut connection = self.connection.lock().await;
        if let Some((streams, task)) = &connection.live
            && let Ok(stream) = streams.open().await
        {
            return Ok((stream, Carrying(task.clone())));
        }
        connection.live = None;
        if let Some((at, outage, reason)) = &connection.failed
            && *at >= asked
        {
            return Err(ConnectFailure { outage: *outage, error: io::Error::other(reason.clone()) });
        }
        let dialed = match phone::connect(&self.own, &self.daemon, &self.addresses, connection.last).await {
            Ok((address, Connected::Taken(secured))) => Ok((address, secured)),
            Ok((_, Connected::Removed)) => {
                let reason = format!("This phone was removed from {}. Pair it again to use it", self.name);
                Err((Outage::Removed, reason))
            }
            Err(tried) => Err((Outage::Retrying, self.not_connected(&tried))),
        };
        let (address, secured) = dialed.map_err(|(outage, reason)| {
            connection.failed = Some((Instant::now(), outage, reason.clone()));
            ConnectFailure { outage, error: io::Error::other(reason) }
        })?;
        connection.last = Some(address);
        let (streams, driver) = Streams::pair(true);
        // The daemon opens none.
        let refused = |_| Err(io::ErrorKind::InvalidData.into());
        let task = tokio::spawn(carry(driver, secured, refused)).abort_handle();
        connection.live = Some((streams.clone(), task.clone()));
        drop(connection);
        let stream = streams.open().await.map_err(ConnectFailure::unanswered)?;
        Ok((stream, Carrying(task)))
    }

    fn not_connected(&self, tried: &Tried) -> String {
        match tried.first() {
            // A daemon that is starting, or is from before phones, closes the connection as well.
            Some((_, Fault::NotAllowed)) => format!(
                "{} did not take this phone's connection. Check that its Lithium is up to date, or pair this phone \
                 again",
                self.name
            ),
            _ => unreached(&self.name, tried),
        }
    }
}

fn unreached(name: &str, tried: &Tried) -> String {
    let why = match tried.first() {
        Some((_, Fault::Unreached(error) | Fault::Failed(error))) => error.to_string(),
        _ => "no answer after ten seconds".to_owned(),
    };
    format!(
        "Cannot reach {name} ({why}). Check that it is awake and running Lithium, and that this phone is on the same \
         Tailscale account or local network"
    )
}
