//! An app on a phone, which has no daemon of its own. It pairs with one machine's daemon and works through it, over one
//! encrypted connection that every link and every request shares as a stream of its own.
//!
//! Nothing here starts a program or looks for a daemon on the phone.

use crate::connection_log::ConnectionLog;
use crate::link::{ConnectFailure, Outage};
use crate::search::capitalized;
use lithium_protocol::machines::{name_fault, read_phone_link};
use lithium_remote::dial::Fault;
use lithium_remote::noise::{PrivateKey, PublicKey, hex, parse_hex};
use lithium_remote::phone::{self, Connected, Paired, Tried, Unpaired};
use lithium_remote::streams::{LastHeard, Streams, carry_heard};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant, SystemTime};
use tokio::io::DuplexStream;
use tokio::sync::Mutex;
use tokio::task::AbortHandle;

/// What the phone's app says, so that every app on a phone says it alike.
pub mod said {
    pub const PAIR: &str = "Pair this phone";
    pub const PAIR_HOW: &str = "On the machine to work through, run this command. Scan the code it prints with the \
                                Camera, or copy the link it prints and paste it here.";
    pub const PAIR_COMMAND: &str = "lithium pair --phone";
    pub const PAIRING: &str = "Pairing…";
    /// Where the phone paired, and could not keep the pairing.
    pub const NOT_KEPT: &str = "This phone could not keep the pairing. Make another link and try again.";
    /// Where the phone has been removed, or its pairing cannot be used.
    pub const PAIR_AGAIN: &str = "Pair again";
    /// The menu on the list of projects, as a screen reader names it.
    pub const MENU: &str = "More";
    pub const FORGET: &str = "Forget this machine";
    pub const FORGET_CONFIRM: &str = "Forget";
    pub const CANCEL: &str = "Cancel";
    /// Closes what was said, where there is nothing to choose.
    pub const OK: &str = "OK";
    /// The button that gives a thread the title typed.
    pub const RENAME: &str = "Rename";
    /// The button that pairs with the machine a link opened while paired came from.
    pub const REPLACE_CONFIRM: &str = "Pair";

    /// While the thread a conversation is of has yet to come from its machine.
    pub const OPENING: &str = "Opening the conversation";
    /// A conversation in which nothing has been said.
    pub const NOTHING_SAID: &str = "Nothing has been said here yet.";
    /// In a conversation's place once the machine no longer has it.
    pub const DELETED: &str = "This conversation was deleted.";
    pub const NO_LONGER_HAS: &str = "The machine no longer has this conversation.";
    /// The button that goes back to the list, and the one that goes to the end of the conversation, as a screen reader
    /// names them.
    pub const BACK: &str = "Back";
    pub const TO_END: &str = "Go to the end";
    pub const COPY: &str = "Copy";
    pub const COPIED: &str = "Copied";
    /// After a step's line, where the step failed.
    pub const FAILED: &str = "failed";
    /// Gives an answer of the user's own that they emptied, so that the question has none.
    pub const CLEAR_ANSWER: &str = "Clear answer";
    /// What sends why an approval is denied, what goes on from a question that takes several, and what is said once an
    /// answer is on its way.
    pub const SEND_DENIAL: &str = "Send denial";
    pub const NEXT: &str = "Next";
    pub const ANSWERING: &str = "Sending your answer…";
    /// Reads an approval's details again, where they could not be read.
    pub const TRY_AGAIN: &str = "Try again";
    /// Under a private request, which the app cannot answer yet.
    pub const ANSWER_ELSEWHERE: &str = "Answer it at a machine.";
    /// Closes why a message was not sent, as a screen reader names it.
    pub const CLOSE: &str = "Close";

    /// The page that lists what became of the phone's connection, and what it says of how long that is kept.
    pub const LOG: &str = "Connection log";
    pub const LOG_KEPT: &str = "Kept on this phone while the app runs, and sent nowhere.";

    /// Of one of Lithium's own slash commands, as `/model`, sent from a phone, which carries out none of them yet.
    pub fn command_elsewhere(typed: &str) -> String {
        format!("This phone cannot carry out {typed} yet. Use it at a machine.")
    }

    /// Where a new thread cannot start, as its machine has no agent and a phone sets none up.
    pub fn no_agent(machine: &str) -> String {
        format!("No agent is set up on {machine}. Set one up there to start a thread.")
    }

    pub fn version(version: &str) -> String {
        format!("Version {version}")
    }

    /// Asked before the phone forgets the machine it is paired with, which still has it.
    pub fn forget_asked(name: &str) -> String {
        format!("Forget {name}?")
    }

    pub fn forget_says(name: &str) -> String {
        format!("This phone stops working through {name} until it is paired again, and {name} is asked to remove it.")
    }

    /// Said once where the phone forgot a machine that could not be told to remove it.
    pub fn untold(name: &str) -> String {
        format!(
            "{name} could not be told to remove this phone. To remove it there, find its name with lithium pair \
             --phones and run lithium pair --forget-phone with it."
        )
    }

    /// Asked where a pairing link is opened while the phone is paired with a machine that still has it.
    pub const REPLACE_ASKED: &str = "Pair with another machine?";

    pub fn replace_says(name: &str) -> String {
        format!("This phone works through one machine at a time. Once the new pairing works, it forgets {name}.")
    }
}

/// What the connection log says, so that every entry of a kind reads alike.
pub mod logged {
    use super::sentence;
    use lithium_remote::dial::DialTimes;
    use lithium_remote::phone::ConnectionTimes;
    use std::io;
    use std::net::SocketAddr;
    use std::time::Duration;

    pub const FRONT: &str = "The app came to the front.";
    pub const BACKGROUND: &str = "The app went to the background.";

    pub fn dialing(name: &str) -> String {
        format!("Dialing {name}.")
    }

    pub fn connected(name: &str, at: SocketAddr, times: &ConnectionTimes) -> String {
        format!("Connected to {name} at {at} after {}.", elapsed(times))
    }

    /// `why` is what came of the dial, without what the page advises.
    pub fn not_connected(times: &ConnectionTimes, why: &str) -> String {
        format!("Not connected after {}. {}", elapsed(times), sentence(why))
    }

    /// Of a connection that ended with nothing of the phone's asking it to: what the network said of it.
    pub fn ended(name: &str, ended: &io::Result<()>) -> String {
        match ended {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => format!("{name} closed the connection."),
            Err(error) => format!("The connection to {name} ended. {}", sentence(&error.to_string())),
            Ok(()) => format!("The connection to {name} ended."),
        }
    }

    /// Of a connection the phone gave up on, where its machine went unheard: `why` says what it waited for, and how
    /// long.
    pub fn given_up(name: &str, why: &str) -> String {
        format!("This phone ended the connection to {name}. {}", sentence(why))
    }

    /// Without the page's reason, which says a daemon closed a connection whoever ended it: the entries of the
    /// connection itself say what became of it.
    pub fn link_down(name: &str) -> String {
        format!("The link to {name} is down.")
    }

    pub fn link_back(name: &str) -> String {
        format!("The link to {name} is back.")
    }

    /// Of the app's start, where it did not: `reason` is what the page says of it.
    pub fn not_started(reason: &str) -> String {
        format!("Not started. {}", sentence(reason))
    }

    fn elapsed(times: &ConnectionTimes) -> String {
        let first = attempt(&times.first);
        let Some(second) = &times.second else { return first };
        let total = duration(times.elapsed);
        let which = if times.result_from_second { "second" } else { "first" };
        format!("{total} on the {which} attempt. The first ran for {first}. The second ran for {}", attempt(second))
    }

    fn attempt(times: &DialTimes) -> String {
        let tcp = duration(times.tcp);
        let handshakes = match times.handshake_count {
            0 => return format!("{tcp} (TCP only, no handshake)"),
            1 => "encrypted handshake".to_owned(),
            count => format!("{count} encrypted handshakes"),
        };
        let total = duration(times.tcp + times.handshake);
        format!("{total} (TCP {tcp}, {handshakes} {})", duration(times.handshake))
    }

    fn duration(took: Duration) -> String {
        match took.as_millis() {
            0 => "<1 ms".to_owned(),
            ms if ms < 1000 => format!("{ms} ms"),
            _ => format!("{:.2} s", took.as_secs_f64()),
        }
    }
}

/// A reason as the phone's app shows it: a sentence of its own.
pub fn sentence(reason: &str) -> String {
    let reason = capitalized(reason.trim());
    match reason.ends_with(['.', '?', '!', '…']) {
        true => reason,
        false => format!("{reason}."),
    }
}

const DAMAGED: &str = "What this phone kept of its pairing cannot be read. Pair it again.";

/// What the phone keeps of a pairing, in its keychain, and gives [`crate::client::Client::start_paired`] each time it
/// starts. Its `Debug` shows neither key.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDaemon {
    /// The machine's name, as it gave it.
    pub name: String,
    /// Each an IP address and a port, tried in order.
    pub addresses: Vec<String>,
    pub daemon_key: String,
    /// The phone's own, made for this daemon alone. Whoever has it can work as this phone.
    pub private_key: String,
}

impl PairedDaemon {
    /// As the phone keeps it: whole, with both keys, so that it is kept as a secret is.
    pub fn kept(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// What [`Self::kept`] wrote, or why it cannot be read, in words for the user.
    pub fn from_kept(kept: &str) -> Result<Self, String> {
        serde_json::from_str(kept).map_err(|_| DAMAGED.to_owned())
    }
}

impl fmt::Debug for PairedDaemon {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { name, addresses, .. } = self;
        formatter.debug_struct("PairedDaemon").field("name", name).field("addresses", addresses).finish_non_exhaustive()
    }
}

/// Pairs with the machine that made `link`, with `lithium pair --phone`, telling it the phone's own `name`, which the
/// machine keeps it under where its user gave it no other. Waits for the machine, so an app calls it away from the
/// thread it draws on. The error is a sentence for the user, and never holds the link.
pub fn pair(link: &str, name: &str) -> Result<PairedDaemon, String> {
    paired(link, name).map_err(|reason| sentence(&reason))
}

fn paired(link: &str, name: &str) -> Result<PairedDaemon, String> {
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
    log: ConnectionLog,
    /// Reads the clock on the wall, which keeps time while the phone sleeps.
    pub(crate) clock: fn() -> SystemTime,
}

#[derive(Default)]
struct Connection {
    live: Option<(Streams, Carrying)>,
    last: Option<SocketAddr>,
    /// When the last attempt failed, and why. Where the daemon removed the phone, that answer stands for good.
    failed: Option<(Instant, Outage, String)>,
}

/// Ends the whole connection a stream is on, where the daemon has stopped answering on it. The next stream asked for
/// makes another.
#[derive(Clone)]
pub(crate) struct Carrying {
    task: AbortHandle,
    heard: LastHeard,
    name: String,
    log: ConnectionLog,
}

impl Carrying {
    /// Why the connection is lost already, where the daemon went unheard on it for longer than a connection lasts
    /// while the phone slept, which the timer that would have ended it did not count.
    pub(crate) fn lost(&self) -> Option<io::Error> {
        self.heard.lost()
    }

    /// `why` is what went unanswered, for the log, which says nothing of a connection that had ended already.
    pub(crate) fn end(&self, why: &str) {
        if !self.task.is_finished() {
            self.log.note(logged::given_up(&self.name, why));
        }
        self.task.abort();
    }
}

impl TryFrom<PairedDaemon> for Remote {
    type Error = String;

    fn try_from(kept: PairedDaemon) -> Result<Self, String> {
        Self::logging(kept, ConnectionLog::default())
    }
}

impl Remote {
    /// What becomes of its connection is written to `log`.
    pub(crate) fn logging(kept: PairedDaemon, log: ConnectionLog) -> Result<Self, String> {
        let damaged = || DAMAGED.to_owned();
        let PairedDaemon { name, addresses, daemon_key, private_key } = kept;
        let addresses: Result<Vec<_>, _> = addresses.iter().map(|address| address.parse()).collect();
        Ok(Self {
            name,
            own: PrivateKey(parse_hex(&private_key).ok_or_else(damaged)?),
            daemon: PublicKey(parse_hex(&daemon_key).ok_or_else(damaged)?),
            addresses: addresses.map_err(|_| damaged())?,
            connection: Mutex::default(),
            log,
            clock: SystemTime::now,
        })
    }

    /// Whoever asks while another is dialing waits for that attempt and shares what comes of it, so that a daemon out of
    /// reach is dialed once and not once for each link. A phone the daemon removed is never dialed again.
    pub(crate) async fn open(&self) -> Result<(DuplexStream, Carrying), ConnectFailure> {
        let asked = Instant::now();
        let mut connection = self.connection.lock().await;
        if let Some((streams, carrying)) = &connection.live
            && let Ok(stream) = streams.open().await
        {
            return Ok((stream, carrying.clone()));
        }
        connection.live = None;
        if let Some((at, outage, reason)) = &connection.failed
            && (*at >= asked || *outage == Outage::Removed)
        {
            return Err(ConnectFailure { outage: *outage, error: io::Error::other(reason.clone()) });
        }
        self.log.note(logged::dialing(&self.name));
        let (dialed, times) = phone::connect(&self.own, &self.daemon, &self.addresses, connection.last).await;
        let dialed = match dialed {
            Ok((address, Connected::Taken(secured))) => Ok((address, secured)),
            Ok((_, Connected::Removed)) => {
                let reason = format!("This phone was removed from {}. Pair it again to use it", self.name);
                Err((Outage::Removed, reason, "it removed this phone".to_owned()))
            }
            Err(tried) => Err((Outage::Retrying, self.not_connected(&tried), why(&tried))),
        };
        let (address, secured) = dialed.map_err(|(outage, reason, why)| {
            self.log.note(logged::not_connected(&times, &why));
            connection.failed = Some((Instant::now(), outage, reason.clone()));
            ConnectFailure { outage, error: io::Error::other(reason) }
        })?;
        self.log.note(logged::connected(&self.name, address, &times));
        connection.last = Some(address);
        let (streams, driver) = Streams::pair(true);
        // The daemon opens none.
        let refused = |_| Err(io::ErrorKind::InvalidData.into());
        let heard = LastHeard::new(self.clock);
        let (name, log, hearing) = (self.name.clone(), self.log.clone(), heard.clone());
        // A connection this phone ends is dropped where it stands, and whoever ended it says why.
        let carried =
            async move { log.note(logged::ended(&name, &carry_heard(driver, secured, refused, &hearing).await)) };
        let task = tokio::spawn(carried).abort_handle();
        let carrying = Carrying { task, heard, name: self.name.clone(), log: self.log.clone() };
        connection.live = Some((streams.clone(), carrying.clone()));
        drop(connection);
        let stream = streams.open().await.map_err(ConnectFailure::unanswered)?;
        Ok((stream, carrying))
    }

    /// A stream on the connection that is up, where one is: none is made, and none being made is waited for.
    pub(crate) async fn live(&self) -> Option<(DuplexStream, Carrying)> {
        let connection = self.connection.try_lock().ok()?;
        let (streams, carrying) = connection.live.as_ref()?;
        let stream = streams.open().await.ok()?;
        Some((stream, carrying.clone()))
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
    format!(
        "Cannot reach {name} ({}). Check that it is awake and running Lithium, and that this phone is on the same \
         Tailscale account or local network",
        why(tried)
    )
}

/// What came of dialing the first address tried, in a few words.
fn why(tried: &Tried) -> String {
    match tried.first() {
        Some((_, Fault::Unreached(error) | Fault::Failed(error))) => error.to_string(),
        Some((_, Fault::NotAllowed)) => "it did not take this phone's connection".to_owned(),
        _ => "no answer after ten seconds".to_owned(),
    }
}
