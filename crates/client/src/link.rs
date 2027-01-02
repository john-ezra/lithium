//! The link to each machine's daemon, kept up in the background and brought back after a drop. A link to another
//! machine's daemon runs through this machine's daemon, or through the one a phone is paired with, which stands in for
//! it: [`Route`] says which. Only a daemon of this user's own account is used, since whoever serves the socket reads
//! every message. Errors are in words for the user.

use crate::machine::Machine;
use crate::phone::{Carrying, Remote};
use lithium_local::{LocalUser, connect, split};
use lithium_protocol::machines::{
    HubAction, MACHINES_VERSION, MachinesAnswer, MachinesHello, MachinesRequest, PAIRING_LINKS, ReleaseAction,
};
use lithium_protocol::{
    ADD_CHECKOUT, ASSIGN_CHECKOUT, Call, ClientLine, ClientMessage, DaemonLine, DecodeError, Ended, Failure, Hello,
    Incoming, PROTOCOL_VERSION, PROVIDER_SIGN_IN, Project, ProjectId, Replied, Replies, RequestId, ScheduleAct, SendId,
    StreamNumbers, Streamed, Thread, ThreadId, ThreadSummary, ThreadUpdate, WORKFLOW_AGENT, Workspace, WorkspaceUpdate,
    decode, encode, request,
};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;

/// The daemon says hello as soon as it accepts.
pub const DROPPED: &str = "the link to the daemon dropped before it answered";

pub const UNREACHED: &str = "the daemon could not be reached";

const HELLO_WITHIN: Duration = Duration::from_secs(5);

/// As long as a daemon that is reached takes to say hello, on a network a phone has just woken on.
const WAKE_WITHIN: Duration = Duration::from_secs(3);

const FIRST_WAIT: Duration = Duration::from_millis(250);

const LONGEST_WAIT: Duration = Duration::from_secs(4);

/// Drawn from for every request this process sends, over any connection, so that no two awaiting answers on one
/// connection ever share an id, whoever sent them.
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_request() -> RequestId {
    RequestId(NEXT_REQUEST.fetch_add(1, Ordering::Relaxed))
}

/// The line that asks, under an id of its own.
pub(crate) fn asking(message: impl Into<ClientMessage>) -> ClientLine {
    ClientLine { id: next_request(), message: message.into() }
}

type Reader = Box<dyn AsyncRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// How the library reaches the daemon it links through, which it asks of the group and which carries every other link.
#[derive(Clone)]
pub struct Route(Through);

#[derive(Clone)]
enum Through {
    /// This machine's daemon, at its socket, trusted where it is this user's.
    Local(PathBuf, LocalUser),
    Paired(Arc<Remote>),
}

impl<P: AsRef<Path> + ?Sized> From<&P> for Route {
    fn from(socket: &P) -> Self {
        Self(Through::Local(socket.as_ref().to_owned(), LocalUser::current()))
    }
}

impl From<Remote> for Route {
    fn from(remote: Remote) -> Self {
        Self(Through::Paired(Arc::new(remote)))
    }
}

impl Route {
    /// The socket of a daemon on this machine, which an app may start where nothing listens.
    pub(crate) fn socket(&self) -> Option<&Path> {
        match &self.0 {
            Through::Local(socket, _) => Some(socket),
            Through::Paired(_) => None,
        }
    }

    /// The name of the machine a phone is paired with.
    pub(crate) fn paired_with(&self) -> Option<&str> {
        match &self.0 {
            Through::Local(..) => None,
            Through::Paired(remote) => Some(&remote.name),
        }
    }

    fn hello(&self, linked: bool) -> Hello {
        let mut hello = if linked || self.paired_with().is_some() { Hello::over_network() } else { Hello::current() };
        if self.paired_with().is_some() {
            hello.capabilities.push(lithium_protocol::RESUME_LISTINGS.into());
        }
        hello
    }

    /// Who answers there, as an error names it.
    fn answerer(&self) -> String {
        match &self.0 {
            Through::Local(socket, _) => format!("the program listening at {}", socket.display()),
            Through::Paired(remote) => format!("Lithium on {}", remote.name),
        }
    }

    /// A stream on a phone's connection while it is up, without making one.
    async fn live(&self) -> Option<(Reader, Writer, Carrying)> {
        let Through::Paired(remote) = &self.0 else { return None };
        let (stream, carrying) = remote.live().await?;
        let (reader, writer) = tokio::io::split(stream);
        Some((Box::new(reader), Box::new(writer), carrying))
    }

    /// With what ends the connection the stream is on, where others share it.
    async fn open(&self) -> Result<(Reader, Writer, Option<Carrying>), ConnectFailure> {
        match &self.0 {
            Through::Local(socket, user) => {
                let (reader, writer) = open_local(socket, user).await?;
                Ok((reader, writer, None))
            }
            Through::Paired(remote) => {
                let (stream, carrying) = remote.open().await?;
                let (reader, writer) = tokio::io::split(stream);
                Ok((Box::new(reader), Box::new(writer), Some(carrying)))
            }
        }
    }
}

async fn open_local(path: &Path, user: &LocalUser) -> Result<(Reader, Writer), ConnectFailure> {
    let stream = connect(path).await.map_err(|error| match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => ConnectFailure::unanswered(io::Error::new(
            error.kind(),
            format!(
                "no daemon is listening at {}. Open Lithium on this machine or run `{} serve` in a terminal",
                path.display(),
                lithium_update::command_name()
            ),
        )),
        // The socket and the directories to it are this account's own wherever its daemon serves.
        io::ErrorKind::PermissionDenied => ConnectFailure::refused(io::Error::new(
            error.kind(),
            format!(
                "the socket at {} is not this account's to use, so another account may serve it: {error}",
                path.display()
            ),
        )),
        _ => ConnectFailure::unanswered(error),
    })?;
    let peer = LocalUser::of_peer(&stream).map_err(|error| {
        let reason = format!("cannot tell who serves the socket at {}: {error}", path.display());
        ConnectFailure::unanswered(io::Error::new(error.kind(), reason))
    })?;
    user.check_peer(&peer).map_err(|error| {
        ConnectFailure::refused(io::Error::new(
            error.kind(),
            format!(
                "the socket at {} is served by another account, so lithium will not use it: {error}",
                path.display()
            ),
        ))
    })?;
    let (reader, writer) = split(stream);
    Ok((Box::new(reader), Box::new(writer)))
}

/// The daemon's lines, each whole, whatever parts it came in.
struct Lines {
    read: tokio::io::Lines<BufReader<Reader>>,
    parts: Incoming,
}

impl Lines {
    async fn next_line(&mut self) -> io::Result<Option<String>> {
        while let Some(line) = self.read.next_line().await? {
            if let Some(line) = self.parts.take(line) {
                return Ok(Some(line));
            }
        }
        Ok(None)
    }
}

pub struct Link {
    lines: Lines,
    /// Includes its hello.
    received: u64,
    writer: Writer,
    /// The name this machine knows the other by; `None` for this machine's own daemon.
    on: Option<String>,
    threads: Hello,
    machines: Option<MachinesHello>,
    /// Lines that came before the link was carried and answered nothing it asked, such as a thread's events. The app is
    /// handed them first, in order.
    held: Vec<DaemonLine>,
    /// Each message sent and not yet replied to, by the request that sent it.
    sending: HashMap<RequestId, (ThreadId, SendId)>,
    numbering: StreamNumbers,
}

/// `reason` is in words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disconnected {
    pub reason: String,
    pub outage: Outage,
}

/// What a link that is down waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outage {
    /// No attempt to reach the daemon has ended since the link was last up, so nothing says whether it can be reached:
    /// as of a link whose connection has just ended, whose `reason` says how that connection ended and not why the
    /// daemon is out of reach.
    Untried,
    /// An attempt to reach the daemon failed, as `reason` says, and another follows.
    Retrying,
    /// The daemon speaks an older protocol. It is tried again, since updating its machine brings the two level.
    Older,
    /// The daemon speaks a newer protocol, which only a newer app speaks, so the link waits for the app to be replaced.
    Newer,
    /// Nothing that is expected brings it back.
    Refused,
    /// The daemon removed this phone, so only pairing again brings it back.
    Removed,
}

impl Outage {
    /// Whether the link, or the one an app that replaces this one makes, is still to come back, so that what the
    /// daemon had yet to show it took waits to be sent again.
    pub fn ends(self) -> bool {
        !matches!(self, Self::Refused | Self::Removed)
    }
}

/// The new connection follows no thread and not the workspace. What the app sends after it hears this goes over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reconnected;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachinesReply {
    pub request: u64,
    pub answer: Result<MachinesAnswer, String>,
}

/// A thread a link opened, and the stream that goes on with it.
#[derive(Clone, Debug, PartialEq)]
pub struct Opened {
    pub thread: Thread,
    pub stream: RequestId,
    /// Of the stream's last item that `thread` folds in.
    pub number: u64,
}

/// What [`Link::follow`] heard of a thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Followed {
    /// Folded into the thread.
    Changed,
    /// Deleted: nothing more of it comes.
    Gone,
    /// The thread does not hold the message sent under `send_id`.
    NotKept { send_id: SendId, reason: String },
}

/// What is heard of a machine's daemon, in the order it happened.
#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    Said(Box<DaemonLine>),
    Dropped(Disconnected),
    Reconnected,
    /// The answer to [`Transport::ask_machines`], always of this machine's daemon.
    Machines(MachinesReply),
}

pub enum Hearing {
    Taken,
    /// Taken by nothing: the app is behind, and may take it once it catches up.
    Full,
    /// The app has ended, and is told nothing more.
    Ended,
}

/// Called on the links' own tasks, in the order heard: [`crate::inbox::Inbox`], or a test's own.
pub trait Listener: Send + Sync {
    fn hear(&self, machine: Machine, heard: Heard) -> Hearing;
}

/// How [`crate::daemons::Daemons`] reaches the daemons: [`Links`], or a test's stand-in for them.
pub trait Transport {
    /// Whether a connection took the line; none takes one for a machine not linked to, or while its link is down.
    fn send(&mut self, machine: Machine, line: ClientLine) -> bool;
    /// Includes a link dialing or waiting to reconnect. Test transports usually carry every machine.
    fn carries(&self, _machine: Machine) -> bool {
        true
    }
    /// Whether the daemon that the machine's current connection reached said it offers the capability. Not known of
    /// a connection still being made, and a test transport offers none unless it says so.
    fn offers(&self, _machine: Machine, _capability: &str) -> bool {
        false
    }
    fn link(&mut self, machine: Machine, name: &str);
    /// Nothing more is heard of it.
    fn unlink(&mut self, machine: Machine);
    /// The machine's link is heard to be back, so what is sent from now goes over the new connection.
    fn reconnected(&mut self, machine: Machine);
    /// Asks on a connection of its own. The answer is heard as [`Heard::Machines`], numbered `request`.
    fn ask_machines(&mut self, request: u64, asked: MachinesRequest);
    /// Withdraw a pending Tailscale pairing by closing its dedicated connection.
    fn cancel_pairing(&mut self, _request: u64) {}
    /// The app is in front again after the system held it still, which can break a connection without a word.
    fn woke(&mut self) {}
}

/// Its links run on the runtime it owns, on threads of the runtime's own, which end with it.
pub struct Links {
    runtime: Runtime,
    route: Route,
    listener: Arc<dyn Listener>,
    carried: HashMap<Machine, LinkTask>,
    pairings: HashMap<u64, AbortHandle>,
}

/// Aborting `task` ends the link.
struct LinkTask {
    outbox: Outbox,
    task: AbortHandle,
    /// Wakes this link without replacing a healthy connection or starting a second attempt.
    refresh: watch::Sender<()>,
}

impl LinkTask {
    fn start(link: Option<Link>, route: Route, on: Option<String>, told: Told) -> Self {
        let (connection, queue) = mpsc::unbounded_channel();
        let outbox = Outbox::new(connection, link.as_ref());
        let (refresh, requested) = watch::channel(());
        let task = tokio::spawn(keep((link, queue), route, on, outbox.clone(), told, requested)).abort_handle();
        Self { outbox, task, refresh }
    }
}

impl Links {
    /// `runtime` is the one any link to be carried was made on.
    pub fn new(runtime: Runtime, route: Route, listener: Arc<dyn Listener>) -> Self {
        Self { runtime, route, listener, carried: HashMap::new(), pairings: HashMap::new() }
    }

    /// Of a link made before the app began.
    pub fn carry(&mut self, machine: Machine, link: Link) {
        let _on = self.runtime.enter();
        let carried = link.carry(machine, self.route.clone(), self.listener.clone());
        self.carried.insert(machine, carried);
    }
}

impl Transport for Links {
    fn send(&mut self, machine: Machine, line: ClientLine) -> bool {
        self.carried.get(&machine).is_some_and(|carried| carried.outbox.send(line))
    }

    fn carries(&self, machine: Machine) -> bool {
        self.carried.contains_key(&machine)
    }

    fn offers(&self, machine: Machine, capability: &str) -> bool {
        self.carried.get(&machine).is_some_and(|carried| carried.outbox.offers(capability))
    }

    fn link(&mut self, machine: Machine, name: &str) {
        if let Some(link) = self.carried.get(&machine) {
            link.refresh.send_replace(());
            return;
        }
        let _on = self.runtime.enter();
        let told = Told { machine, listener: self.listener.clone() };
        let link = LinkTask::start(None, self.route.clone(), Some(name.to_owned()), told);
        self.carried.insert(machine, link);
    }

    fn unlink(&mut self, machine: Machine) {
        if let Some(carried) = self.carried.remove(&machine) {
            carried.task.abort();
        }
    }

    fn reconnected(&mut self, machine: Machine) {
        if let Some(carried) = self.carried.get(&machine) {
            carried.outbox.take_parked();
        }
    }

    fn ask_machines(&mut self, request: u64, asked: MachinesRequest) {
        if matches!(asked, MachinesRequest::Refresh) {
            for (machine, link) in &self.carried {
                if *machine != Machine::HERE {
                    link.refresh.send_replace(());
                }
            }
        }
        let (route, listener) = (self.route.clone(), self.listener.clone());
        let pairing = asked.waits_for_approval();
        let task = self.runtime.spawn(async move {
            let told = Told { machine: Machine::HERE, listener };
            let answer = ask_machine(&route, &asked, Some((&told, request))).await.map_err(|error| error.to_string());
            told.tell(Heard::Machines(MachinesReply { request, answer })).await;
        });
        if pairing {
            self.pairings.retain(|_, task| !task.is_finished());
            self.pairings.insert(request, task.abort_handle());
        }
    }

    fn cancel_pairing(&mut self, request: u64) {
        if let Some(task) = self.pairings.remove(&request) {
            task.abort();
        }
    }

    /// Each link waiting to try again tries at once, and a phone's connection that is up is checked.
    fn woke(&mut self) {
        let route = self.route.clone();
        self.runtime.spawn(async move { still_answers(&route).await });
        for link in self.carried.values() {
            link.refresh.send_replace(());
        }
    }
}

/// A phone's links share one connection, which can look up after the phone slept though its machine ended it long
/// before, as the timer that ends a silent connection stood still with the phone. One that has gone unheard for longer
/// than [`lithium_protocol::machines::SILENT_FOR`] by the clock on the wall is ended at once. Any other is asked for a
/// hello, and ended where none comes within [`WAKE_WITHIN`]. Either way the links make another. Where no connection is
/// up, nothing is dialed: the links are already making one.
async fn still_answers(route: &Route) {
    let Some((reader, mut writer, carrying)) = route.live().await else { return };
    if let Some(lost) = carrying.lost() {
        return carrying.end(&format!("{lost} when the app came to the front"));
    }
    let mut reader = BufReader::new(reader);
    let said = tokio::time::timeout(WAKE_WITHIN, greet(&mut reader, &mut writer, &encode(&Hello::current()))).await;
    if !matches!(said, Ok(Ok(_))) {
        carrying.end(&format!(
            "It did not answer within {} seconds of the app coming to the front",
            WAKE_WITHIN.as_secs_f32()
        ));
    }
}

/// Says `opening` and reads the first line said back.
async fn greet(reader: &mut BufReader<Reader>, writer: &mut Writer, opening: &[u8]) -> io::Result<Vec<u8>> {
    writer.write_all(opening).await?;
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line).await?;
    match line.pop() {
        Some(b'\n') => Ok(line),
        // As it does when a daemon stops partway, so it is worth trying again.
        _ => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the daemon closed the connection")),
    }
}

/// Command-line updates use the same confirmation and version verification as Settings.
pub async fn local_release(path: &Path, action: ReleaseAction) -> io::Result<crate::data::ReleaseStatus> {
    match ask_machine(&path.into(), &MachinesRequest::Release { machine: None, action }, None).await? {
        MachinesAnswer::Release { status } => Ok(status),
        MachinesAnswer::Refused { reason } => Err(io::Error::other(reason)),
        _ => Err(answered_otherwise()),
    }
}

/// Losing the service connection is expected during a restart. Only a fresh daemon
/// reporting the selected version confirms it. Never repeat the install request.
async fn ask_machine(
    route: &Route,
    asked: &MachinesRequest,
    progress: Option<(&Told, u64)>,
) -> io::Result<MachinesAnswer> {
    let mut link = Link::for_request(route, asked).await?;
    let answer = link.ask(asked).await;
    if let (Ok(pending @ MachinesAnswer::PairingPending { .. }), Some((told, request))) = (&answer, progress) {
        let reply = MachinesReply { request, answer: Ok(pending.clone()) };
        if !told.tell(Heard::Machines(reply)).await {
            return Err(io::Error::other("Pairing cancelled."));
        }
        return link.machine_answer().await;
    }
    let MachinesRequest::Release { machine, action: ReleaseAction::Install { target, changes, .. } } = asked else {
        return answer;
    };
    if matches!(answer, Ok(MachinesAnswer::Refused { .. })) {
        return answer;
    }
    // Interface updates keep this connection. The unchanged daemon version alone proves nothing.
    let matches = |status: &crate::data::ReleaseStatus| {
        status.running == *target && changes.iter().all(|package| status.installed.contains(package))
    };
    if let Ok(MachinesAnswer::Release { status }) = &answer
        && matches(status)
    {
        return answer;
    }
    let query = MachinesRequest::Release { machine: machine.clone(), action: ReleaseAction::Status };
    let verify = async {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if let Ok(mut link) = Link::for_request(route, &query).await
                && let Ok(MachinesAnswer::Release { status }) = link.ask(&query).await
                && matches(&status)
            {
                return MachinesAnswer::Release { status };
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(60), verify)
        .await
        .map_err(|_| io::Error::other(format!("Could not confirm Lithium {target}. Refresh to check.")))
}

/// Always the connection the app was last told of. A message is never carried over to the next connection, which
/// follows nothing yet; the app sends again what the daemon has yet to answer. A new connection waits, parked, until
/// the app has heard of it.
#[derive(Clone)]
struct Outbox(Arc<Mutex<Connections>>);

struct Connections {
    current: Connection,
    /// In the order made, each taken as the app hears of it.
    parked: VecDeque<Connection>,
}

struct Connection {
    lines: mpsc::UnboundedSender<ClientLine>,
    /// What its daemon said it offers, and nothing until it has said.
    offered: Vec<String>,
}

impl Outbox {
    fn new(lines: mpsc::UnboundedSender<ClientLine>, met: Option<&Link>) -> Self {
        let current = Connection { lines, offered: met.map(Link::offered).unwrap_or_default() };
        Self(Arc::new(Mutex::new(Connections { current, parked: VecDeque::new() })))
    }

    fn connections(&self) -> std::sync::MutexGuard<'_, Connections> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, line: ClientLine) -> bool {
        self.connections().current.lines.send(line).is_ok()
    }

    fn offers(&self, capability: &str) -> bool {
        self.connections().current.offered.iter().any(|offered| offered == capability)
    }

    /// The first connection, which takes what was sent while it was being made, has reached its daemon.
    fn met(&self, link: &Link) {
        self.connections().current.offered = link.offered();
    }

    fn park(&self, lines: mpsc::UnboundedSender<ClientLine>, link: &Link) {
        self.connections().parked.push_back(Connection { lines, offered: link.offered() });
    }

    fn take_parked(&self) {
        let mut connections = self.connections();
        if let Some(next) = connections.parked.pop_front() {
            connections.current = next;
        }
    }
}

/// `outage` says what ends it.
#[derive(Debug)]
pub(crate) struct ConnectFailure {
    pub(crate) outage: Outage,
    pub(crate) error: io::Error,
}

impl ConnectFailure {
    /// Worth trying again: a daemon starting changes it.
    pub(crate) fn unanswered(error: io::Error) -> Self {
        Self { outage: Outage::Retrying, error }
    }

    /// Answers the same however often it is asked, so it is not tried again.
    fn refused(error: io::Error) -> Self {
        Self { outage: Outage::Refused, error }
    }
}

/// `paired` is the machine a phone is paired with, and `on` the one asked for through this machine's daemon or that.
fn unmatched(paired: Option<&str>, on: Option<&str>, theirs: u32, ours: u32) -> ConnectFailure {
    let daemon = on.or(paired).map_or_else(|| "the daemon".to_owned(), |name| format!("the daemon on {name}"));
    let versions = format!("protocol {theirs}, where this lithium speaks {ours}");
    let (outage, reason) = match theirs < ours {
        true => {
            let upgrade = match (on, paired) {
                (on, Some(paired)) => format!("update Lithium on {}", on.unwrap_or(paired)),
                (Some(on), None) => format!("open Settings > Updates and update {on}"),
                (None, None) => "finish active work, then run lithium update or restart the updated daemon".to_owned(),
            };
            (Outage::Older, format!("{daemon} runs an older Lithium ({versions}): {upgrade}"))
        }
        false => {
            let upgrade = match paired {
                Some(_) => "update the Lithium app on this phone".to_owned(),
                None => format!("update the {} on this machine", crate::reopen::interface()),
            };
            (Outage::Newer, format!("{daemon} runs a newer Lithium ({versions}): {upgrade}"))
        }
    };
    ConnectFailure { outage, error: io::Error::other(reason) }
}

impl From<ConnectFailure> for io::Error {
    fn from(failed: ConnectFailure) -> Self {
        failed.error
    }
}

impl Link {
    pub async fn connect(route: impl Into<Route>) -> io::Result<Self> {
        Ok(Self::connect_within(&route.into(), HELLO_WITHIN).await?)
    }

    pub async fn connect_on(route: impl Into<Route>, on: &str) -> io::Result<Self> {
        Ok(Self::reach(&route.into(), Some(on)).await?)
    }

    /// As [`Link::connect`], or [`Link::connect_on`] where `on` names a member, saying why it could not as a drop is
    /// told: whether trying again can bring it; and whether nothing listens there at all, as
    /// [`crate::startup::absent`] tells.
    pub async fn reach_told(route: &Route, on: Option<&str>) -> Result<Self, (Disconnected, bool)> {
        Self::reach(route, on).await.map_err(|failed| {
            let absent = crate::startup::absent(&failed.error);
            (Disconnected { reason: failed.error.to_string(), outage: failed.outage }, absent)
        })
    }

    pub async fn connect_for_machines(route: impl Into<Route>) -> io::Result<Self> {
        Ok(Self::for_machines(&route.into(), None).await?)
    }

    pub fn supports_machine(&self, name: &str) -> bool {
        self.machines.as_ref().is_some_and(|hello| hello.supports(name))
    }

    fn offered(&self) -> Vec<String> {
        self.threads.capabilities.clone()
    }

    async fn for_request(route: &Route, request: &MachinesRequest) -> io::Result<Self> {
        Ok(Self::for_machines(route, Some(request)).await?)
    }

    async fn for_machines(route: &Route, request: Option<&MachinesRequest>) -> Result<Self, ConnectFailure> {
        let opening = encode(&MachinesHello::current());
        // A restart can change the thread protocol. Machine requests only need MachinesHello.
        let mut link = Self::meet(route, HELLO_WITHIN, &opening).await?;
        let line = next_line(&mut link.lines).await.map_err(ConnectFailure::unanswered)?;
        link.received += 1;
        let hello: MachinesHello =
            decode(&line).map_err(|error| ConnectFailure::refused(unreadable(link.received, error)))?;
        if !hello.is_compatible() && !request.is_some_and(|asked| hello.accepts(asked)) {
            return Err(unmatched(route.paired_with(), None, hello.machines, MACHINES_VERSION));
        }
        link.machines = Some(hello);
        Ok(link)
    }

    async fn reach(route: &Route, on: Option<&str>) -> Result<Self, ConnectFailure> {
        let Some(on) = on else { return Self::connect_within(route, HELLO_WITHIN).await };
        let mut link = Self::for_machines(route, None).await?;
        match link.ask(&MachinesRequest::Link { name: on.to_owned() }).await.map_err(ConnectFailure::unanswered)? {
            MachinesAnswer::Done => {}
            MachinesAnswer::Unreachable { reason } => return Err(ConnectFailure::unanswered(io::Error::other(reason))),
            MachinesAnswer::Refused { reason } => return Err(ConnectFailure::refused(io::Error::other(reason))),
            _ => return Err(ConnectFailure::refused(io::Error::other("the daemon answered with what was not asked"))),
        }
        let exchange = async {
            link.writer.write_all(&encode(&route.hello(true))).await?;
            next_line(&mut link.lines).await
        };
        let line = tokio::time::timeout(HELLO_WITHIN, exchange)
            .await
            .map_err(|_| {
                ConnectFailure::unanswered(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("the daemon on {on} did not say hello within {} seconds", HELLO_WITHIN.as_secs_f32()),
                ))
            })?
            .map_err(ConnectFailure::unanswered)?;
        link.received += 1;
        let hello: Hello = decode(&line).map_err(|error| ConnectFailure::refused(unreadable(link.received, error)))?;
        if !hello.is_compatible() {
            return Err(unmatched(route.paired_with(), Some(on), hello.protocol, PROTOCOL_VERSION));
        }
        link.threads = hello;
        link.machines = None;
        link.on = Some(on.to_owned());
        Ok(link)
    }

    pub(crate) async fn ask(&mut self, request: &MachinesRequest) -> io::Result<MachinesAnswer> {
        if request.concerns_phones() && !self.supports_machine(lithium_protocol::machines::PHONES) {
            return Ok(MachinesAnswer::Refused {
                reason: "Update this machine’s Lithium daemon to pair a phone with it.".into(),
            });
        }
        if request.concerns_member_phones() && !self.supports_machine(lithium_protocol::machines::MEMBER_PHONES) {
            return Ok(MachinesAnswer::Refused {
                reason: "Update this machine’s Lithium daemon to manage another machine’s phones.".into(),
            });
        }
        if matches!(
            request,
            MachinesRequest::Discover | MachinesRequest::InspectPairing { .. } | MachinesRequest::ConfirmPairing { .. }
        ) && !self.supports_machine(lithium_protocol::machines::REVIEW_PAIRING)
        {
            return Ok(MachinesAnswer::Refused {
                reason: "Update this machine’s Lithium daemon to review a group before pairing.".into(),
            });
        }
        let mut legacy;
        let request = if self.supports_machine(PAIRING_LINKS) {
            request
        } else {
            match request {
                MachinesRequest::SetLan { .. } => {
                    return Ok(MachinesAnswer::Refused {
                        reason: "Update this machine’s Lithium daemon to enable local network pairing.".into(),
                    });
                }
                MachinesRequest::Pair { alternates, .. }
                | MachinesRequest::Hub { action: HubAction::Rejoin { alternates, .. } }
                    if !alternates.is_empty() =>
                {
                    legacy = request.clone();
                    if let MachinesRequest::Pair { alternates, .. }
                    | MachinesRequest::Hub { action: HubAction::Rejoin { alternates, .. } } = &mut legacy
                    {
                        alternates.clear();
                    }
                    &legacy
                }
                _ => request,
            }
        };
        self.writer.write_all(&encode(request)).await?;
        self.machine_answer().await
    }

    pub(crate) async fn machine_answer(&mut self) -> io::Result<MachinesAnswer> {
        let line = next_line(&mut self.lines).await?;
        self.received += 1;
        decode(&line).map_err(|error| unreadable(self.received, error))
    }

    async fn connect_within(route: &Route, hello_within: Duration) -> Result<Self, ConnectFailure> {
        let link = Self::meet(route, hello_within, &encode(&route.hello(false))).await?;
        if !link.threads.is_compatible() {
            return Err(unmatched(route.paired_with(), None, link.threads.protocol, PROTOCOL_VERSION));
        }
        Ok(link)
    }

    async fn meet(route: &Route, hello_within: Duration, opening: &[u8]) -> Result<Self, ConnectFailure> {
        let (reader, mut writer, shared) = route.open().await?;
        let mut reader = BufReader::new(reader);

        let line = tokio::time::timeout(hello_within, greet(&mut reader, &mut writer, opening))
            .await
            .map_err(|_| {
                // As when the phone slept or changed networks, which breaks a connection without a word of it.
                let unheard = format!(
                    "{} did not say hello within {} seconds, as a daemon does at once",
                    route.answerer(),
                    hello_within.as_secs_f32()
                );
                if let Some(shared) = &shared {
                    shared.end(&unheard);
                }
                ConnectFailure::unanswered(io::Error::new(io::ErrorKind::TimedOut, unheard))
            })?
            .map_err(ConnectFailure::unanswered)?;
        let no_daemon = |why: String| {
            let reason = format!("{} is no daemon of this kind: {why}", route.answerer());
            ConnectFailure::refused(io::Error::new(io::ErrorKind::InvalidData, reason))
        };
        let line = String::from_utf8(line)
            .map_err(|_| no_daemon("its first line is not UTF-8, where a hello was due".to_owned()))?;
        let hello: Hello =
            decode(&line).map_err(|error| no_daemon(format!("its first line is {error}, where a hello was due")))?;
        let lines = Lines { read: reader.lines(), parts: Incoming::default() };
        let (held, sending, numbering) = (Vec::new(), HashMap::new(), StreamNumbers::default());
        Ok(Self { lines, received: 1, writer, on: None, threads: hello, machines: None, held, sending, numbering })
    }

    /// Only for a link never carried: the thread as it stands, and the stream that goes on with it, which the app reads
    /// once the link is carried, or [`Self::follow`] reads. Every other line before the thread is held for the app.
    pub async fn open(&mut self, thread: ThreadId) -> io::Result<Opened> {
        let asked = asking(request::Open { thread, held: None });
        self.writer.write_all(&encode(&asked)).await?;
        loop {
            match self.read().await? {
                DaemonLine::Reply(replied) if replied.request == asked.id => {
                    replied.read::<()>().map_err(|refused| refusal(&refused.message))?;
                }
                DaemonLine::Stream { stream, line } if stream == asked.id => {
                    let number = line.number().unwrap_or(0);
                    return match line.read::<ThreadUpdate, ()>() {
                        Ok(Streamed::Item(ThreadUpdate::Snapshot { thread })) => {
                            Ok(Opened { thread: *thread, stream, number })
                        }
                        Ok(Streamed::End(Ended::Failed(refused))) | Err(refused) => Err(refusal(&refused.message)),
                        Ok(_) => Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "the daemon's stream of the thread did not begin with the thread",
                        )),
                    };
                }
                line => self.held.push(line),
            }
        }
    }

    /// What the daemon lists, read whole from the workspace's stream, which is left at once: the app opens its own once
    /// the link is carried. Every other line before it is held for the app.
    pub async fn list(&mut self) -> io::Result<(Vec<Project>, Vec<ThreadSummary>)> {
        let asked = asking(request::Workspace::default());
        self.writer.write_all(&encode(&asked)).await?;
        let first = loop {
            match self.read().await? {
                DaemonLine::Reply(replied) if replied.request == asked.id => {
                    replied.read::<()>().map_err(|refused| refusal(&refused.message))?;
                }
                DaemonLine::Stream { stream, line } if stream == asked.id => break line.read::<WorkspaceUpdate, ()>(),
                line => self.held.push(line),
            }
        };
        self.writer.write_all(&encode(&asking(request::LeaveStream { stream: asked.id }))).await?;
        match first {
            Ok(Streamed::Item(
                WorkspaceUpdate::Snapshot { workspace } | WorkspaceUpdate::Resumable { workspace, .. },
            )) => {
                let Workspace { projects, threads, .. } = *workspace;
                Ok((projects, threads))
            }
            Ok(Streamed::End(Ended::Failed(refused))) | Err(refused) => Err(refusal(&refused.message)),
            Ok(_) => Err(io::Error::new(io::ErrorKind::InvalidData, "the daemon's workspace did not begin whole")),
        }
    }

    pub async fn add_project(&mut self, folder: &str) -> io::Result<ProjectId> {
        self.call(request::AddProject { folder: folder.to_owned() }).await
    }

    /// Only for a link never carried, and to a thread it opened: what comes of it is read with [`Self::follow`].
    pub async fn send_message(&mut self, thread: ThreadId, text: String, send_id: SendId) -> io::Result<()> {
        let attachments = Vec::new();
        let asked =
            asking(request::Send { agent: None, thread, text, send_id, selection: None, steer: None, attachments });
        self.writer.write_all(&encode(&asked)).await?;
        self.sending.insert(asked.id, (thread, send_id));
        Ok(())
    }

    /// Only for a link never carried, and a thread it opened. Waits for the next word of the thread, folding it in.
    /// Held lines come first, in order.
    pub async fn follow(&mut self, opened: &mut Opened) -> io::Result<Followed> {
        let Opened { thread, stream, number } = opened;
        loop {
            let line = if self.held.is_empty() { self.read().await? } else { self.held.remove(0) };
            match line {
                DaemonLine::Stream { stream: of, line } if of == *stream => match line.read::<ThreadUpdate, ()>() {
                    Ok(Streamed::Item(item)) => {
                        *number = line.number().unwrap_or(*number);
                        thread
                            .take(item)
                            .map_err(|failure| io::Error::new(io::ErrorKind::InvalidData, failure.message))?;
                        return Ok(Followed::Changed);
                    }
                    Ok(Streamed::End(Ended::Deleted)) => return Ok(Followed::Gone),
                    Ok(Streamed::End(Ended::Failed(failure))) | Err(failure) => {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, failure.message));
                    }
                    Ok(Streamed::End(_)) => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "the daemon ended the thread's stream",
                        ));
                    }
                },
                DaemonLine::Stream { .. } => {}
                DaemonLine::Reply(Replied { request, result, .. }) => {
                    let Some((of, send_id)) = self.sending.remove(&request) else { continue };
                    if let Err(refused) = result
                        && of == thread.id
                    {
                        return Ok(Followed::NotKept { send_id, reason: refused.message });
                    }
                }
            }
        }
    }

    /// Only for a link never carried: what the daemon replies, which a refusal makes an error. Every line before the
    /// reply is held for the app.
    pub async fn call<C: Call>(&mut self, asked: C) -> io::Result<C::Reply> {
        let asked = asking(asked);
        if let Some(reply) = unsupported(&self.threads, &asked) {
            return reply.read().map_err(|failed| refusal(&failed.message));
        }
        self.writer.write_all(&encode(&asked)).await?;
        loop {
            match self.read().await? {
                DaemonLine::Reply(replied) if replied.request == asked.id => {
                    return replied.read::<C::Reply>().map_err(|refused| refusal(&refused.message));
                }
                line => self.held.push(line),
            }
        }
    }

    async fn read(&mut self) -> io::Result<DaemonLine> {
        let line = next_line(&mut self.lines).await?;
        self.received += 1;
        let line = decode(&line).map_err(|error| unreadable(self.received, error))?;
        self.numbering.check(&line).map_err(|skipped| io::Error::new(io::ErrorKind::InvalidData, skipped))?;
        Ok(line)
    }

    /// No timer runs while the link is up.
    fn carry(mut self, machine: Machine, route: Route, listener: Arc<dyn Listener>) -> LinkTask {
        let told = Told { machine, listener };
        for held in std::mem::take(&mut self.held) {
            // Only an app that has ended refuses it, and then nothing is to be told.
            told.listener.hear(machine, Heard::Said(Box::new(held)));
        }
        let on = self.on.clone();
        LinkTask::start(Some(self), route, on, told)
    }

    /// `None` when the app has ended. Once it returns, `queue` takes nothing more.
    async fn serve(self, mut queue: mpsc::UnboundedReceiver<ClientLine>, told: &Told) -> Option<String> {
        let Self { mut lines, received, mut writer, numbering, threads, .. } = self;
        let transmit = async {
            while let Some(line) = queue.recv().await {
                if let Some(reply) = unsupported(&threads, &line) {
                    if !told.tell(Heard::Said(Box::new(DaemonLine::Reply(reply)))).await {
                        break;
                    }
                    continue;
                }
                if let Err(error) = writer.write_all(&encode(&line)).await {
                    return format!("the connection to the daemon failed: {error}");
                }
            }
            // Only the app's end closes the queue, and `receive` reports that, so this side waits.
            std::future::pending().await
        };
        tokio::select! {
            reason = receive(&mut lines, received, numbering, told) => reason,
            reason = transmit => Some(reason),
        }
    }
}

/// An unknown request would close an older daemon's connection, including its running conversations.
fn unsupported(hello: &Hello, line: &ClientLine) -> Option<Replied> {
    let login = || hello.capabilities.iter().any(|name| name == lithium_protocol::PROVIDER_LOGIN);
    let update = || Failure::refused("Update this machine's daemon to manage sign-ins.");
    let browser = || Failure::refused("The browser needs an up-to-date Linux or macOS daemon on the thread’s machine.");
    match &line.message {
        ClientMessage::OpenBrowser(ask) if !hello.offers(lithium_protocol::BROWSER) => {
            Some(ask.replier(line.id).reply(Err(browser())))
        }
        ClientMessage::BrowserInput(ask) if !hello.offers(lithium_protocol::BROWSER) => {
            Some(ask.replier(line.id).reply(Err(browser())))
        }
        ClientMessage::PullRequestImage(ask) if !hello.offers(lithium_protocol::PULL_REQUEST_IMAGES) => {
            let reason = Failure::refused("Update this machine’s daemon to see pull request images.");
            Some(ask.replier(line.id).reply(Err(reason)))
        }
        ClientMessage::ProjectWorkflows(ask) if !hello.offers(lithium_protocol::WORKFLOWS) => {
            let reason = Failure::refused("Update Lithium on that machine to manage its workflows from here.");
            Some(ask.replier(line.id).reply(Err(reason)))
        }
        ClientMessage::SetRemoveWorktreesOnArchive(ask) if !hello.offers(lithium_protocol::ARCHIVE_WORKTREE) => {
            let reason = Failure::refused("Update this machine’s daemon to remove worktrees on archive.");
            Some(ask.replier(line.id).reply((Err(reason), Default::default())))
        }
        ClientMessage::Schedule(ask)
            if matches!(&ask.act, ScheduleAct::Add { task } if task.agent.as_deref() == Some(WORKFLOW_AGENT))
                && !hello.offers(lithium_protocol::SCHEDULED_WORKFLOWS) =>
        {
            let reason = Failure::refused("Update Lithium on that machine to schedule a workflow there.");
            Some(ask.replier(line.id).reply((Err(reason), Default::default())))
        }
        ClientMessage::ResumeRun(ask) if !hello.offers(lithium_protocol::RESUME_RUNS) => {
            let reason = Failure::refused("Update Lithium on that machine to resume a run there.");
            Some(ask.replier(line.id).reply((Err(reason), Default::default())))
        }
        ClientMessage::SetKeepAwake(ask) if !hello.offers(lithium_protocol::KEEP_AWAKE) => {
            let reason = Failure::refused("Keeping this machine awake is unavailable.");
            Some(ask.replier(line.id).reply((Err(reason), Default::default())))
        }
        ClientMessage::ProviderLoginStatus(ask) if !login() => Some(ask.replier(line.id).reply(Err(update()))),
        ClientMessage::ProviderLogin(ask) if !login() => Some(ask.replier(line.id).reply(Err(update()))),
        ClientMessage::ProviderLoginInput(ask) if !login() => Some(ask.replier(line.id).reply(Err(update()))),
        ClientMessage::ChangeAccount(ask)
            if matches!(ask.change, lithium_protocol::AccountChange::SetPreference { .. })
                && !hello.capabilities.iter().any(|name| name == lithium_protocol::PROVIDER_PREFERENCES) =>
        {
            let reason = Failure::refused("Update Lithium on that machine to change provider preferences.");
            Some(ask.replier(line.id).reply((Err(reason), Default::default())))
        }
        ClientMessage::ChangeAccount(ask)
            if matches!(ask.change, lithium_protocol::AccountChange::AddProfile { .. })
                && !hello.capabilities.iter().any(|name| name == lithium_protocol::PROVIDER_PROFILES) =>
        {
            let reason = Failure::refused("Update Lithium on that machine to add separate accounts.");
            Some(ask.replier(line.id).reply((Err(reason), Default::default())))
        }
        ClientMessage::ChangeProxy(ask) if !hello.capabilities.iter().any(|name| name == lithium_protocol::PROXIES) => {
            let reason = Failure::refused("Update Lithium on that machine to connect it to a proxy.");
            Some(ask.replier(line.id).reply((Err(reason), Default::default())))
        }
        ClientMessage::ChangeProxy(ask)
            if matches!(ask.change, lithium_protocol::ProxyChange::SetRouting { .. })
                && !hello.capabilities.iter().any(|name| name == lithium_protocol::PROXY_ROUTING) =>
        {
            let reason = Failure::refused("Update Lithium on that machine to change proxy routing.");
            Some(ask.replier(line.id).reply((Err(reason), Default::default())))
        }
        ClientMessage::PooledAccounts(ask)
            if !hello.capabilities.iter().any(|name| name == lithium_protocol::PROXIES) =>
        {
            let reason = Failure::refused("Update Lithium on that machine to connect it to a proxy.");
            Some(ask.replier(line.id).reply(Err(reason)))
        }
        ClientMessage::ProviderSignIn(ask) if !hello.capabilities.iter().any(|name| name == PROVIDER_SIGN_IN) => {
            let reason = Failure::refused("Update this machine's daemon to check accounts.");
            Some(ask.replier(line.id).reply(Err(reason)))
        }
        ClientMessage::StopCheckout(ask) if ask.copy_to.is_some() && !hello.offers(lithium_protocol::DIRECT_COPY) => {
            Some(ask.replier(line.id).reply(Err(Failure::refused("This machine cannot copy current files."))))
        }
        ClientMessage::AddCheckout(ask) if ask.copy_to.is_some() && !hello.offers(lithium_protocol::DIRECT_COPY) => {
            let reason = Failure::refused("Update Lithium on the source machine to copy current files.");
            Some(ask.replier(line.id).reply(Err(reason)))
        }
        ClientMessage::AddCheckout(ask)
            if ask.register && !hello.capabilities.iter().any(|name| name == lithium_protocol::PROJECT_IDENTITY) =>
        {
            let reason = Failure::refused("Update Lithium on that machine to link an existing folder.");
            Some(ask.replier(line.id).reply(Err(reason)))
        }
        ClientMessage::AddCheckout(ask)
            if !hello
                .capabilities
                .iter()
                .any(|name| name == if ask.assign_to.is_some() { ASSIGN_CHECKOUT } else { ADD_CHECKOUT }) =>
        {
            let reason = Failure::refused("Update Lithium on that machine to add a project to it from here.");
            Some(ask.replier(line.id).reply(Err(reason)))
        }
        _ => None,
    }
}

/// A link that drops again soon after it came back goes on from the wait reached, so a daemon that keeps dropping it is
/// tried no more often than [`LONGEST_WAIT`]; one that stayed up that long starts over.
struct Backoff {
    next: Duration,
}

impl Backoff {
    fn new() -> Self {
        Self { next: Duration::ZERO }
    }

    fn take(&mut self) -> Duration {
        let wait = self.next;
        self.next = if wait.is_zero() { FIRST_WAIT } else { (wait * 2).min(LONGEST_WAIT) };
        wait
    }

    fn dropped_after(&mut self, up: Duration) {
        if up >= LONGEST_WAIT {
            *self = Self::new();
        }
    }
}

async fn keep(
    (start, queue): (Option<Link>, mpsc::UnboundedReceiver<ClientLine>),
    route: Route,
    on: Option<String>,
    outbox: Outbox,
    told: Told,
    mut refresh: watch::Receiver<()>,
) {
    // A first dial already has a workspace subscription and the action that asked for it. Only the
    // first connection may take that queue. A failure must settle its tickets before any retry.
    let (mut link, mut first) = match start {
        Some(up) => (Some((up, queue)), None),
        None => (None, Some(queue)),
    };
    let mut waits = Backoff::new();
    loop {
        if let Some((up, queue)) = link.take() {
            let since = Instant::now();
            let Some(reason) = up.serve(queue, &told).await else { return };
            refresh.mark_unchanged();
            waits.dropped_after(since.elapsed());
            if !told.tell(Heard::Dropped(Disconnected { reason, outage: Outage::Untried })).await {
                return;
            }
        }
        tokio::select! {
            () = tokio::time::sleep(waits.take()) => {},
            changed = refresh.changed() => {
                if changed.is_err() { return; }
                waits = Backoff::new();
            }
        }
        let up = match Link::reach(&route, on.as_deref()).await {
            Ok(up) => up,
            Err(failed) => {
                drop(first.take());
                let (outage, reason) = (failed.outage, failed.error.to_string());
                if !told.tell(Heard::Dropped(Disconnected { reason, outage })).await {
                    return;
                }
                if matches!(outage, Outage::Newer | Outage::Refused | Outage::Removed) {
                    if on.is_none() || refresh.changed().await.is_err() {
                        return;
                    }
                    waits = Backoff::new();
                }
                continue;
            }
        };
        if let Some(queue) = first.take() {
            outbox.met(&up);
            link = Some((up, queue));
            continue;
        }
        let (connection, queue) = mpsc::unbounded_channel();
        // Taken as the app hears of it, in order with what it hears, so that what it sent before it learned of the new
        // connection never goes over it.
        outbox.park(connection, &up);
        if !told.tell(Heard::Reconnected).await {
            return;
        }
        link = Some((up, queue));
    }
}

struct Told {
    machine: Machine,
    listener: Arc<dyn Listener>,
}

impl Told {
    /// Whether the app took it, waiting while it is behind; `false` once it has ended.
    async fn tell(&self, heard: Heard) -> bool {
        loop {
            match self.listener.hear(self.machine, heard.clone()) {
                Hearing::Taken => return true,
                Hearing::Ended => return false,
                Hearing::Full => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    }
}

async fn next_line(lines: &mut Lines) -> io::Result<String> {
    lines
        .next_line()
        .await?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "the daemon closed the connection"))
}

fn refusal(reason: &str) -> io::Error {
    io::Error::other(format!("the daemon refused: {reason}"))
}

pub(crate) fn answered_otherwise() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "the daemon answered with what was not asked")
}

/// Says where and how the line failed but not what it held, since the failure can reach stderr.
fn unreadable(number: u64, error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the daemon's line {number} is {error}"))
}

async fn receive(lines: &mut Lines, mut received: u64, mut numbering: StreamNumbers, told: &Told) -> Option<String> {
    loop {
        let said = match lines.next_line().await {
            Ok(Some(line)) => {
                received += 1;
                let said = match decode::<DaemonLine>(&line) {
                    Ok(said) => said,
                    Err(error) => return Some(unreadable(received, error).to_string()),
                };
                if let Err(skipped) = numbering.check(&said) {
                    return Some(skipped);
                }
                said
            }
            Ok(None) => return Some("the daemon closed the connection".to_owned()),
            Err(error) => return Some(format!("the connection to the daemon failed: {error}")),
        };
        match told.listener.hear(told.machine, Heard::Said(Box::new(said))) {
            Hearing::Taken => {}
            Hearing::Ended => return None,
            // Dropping one message would leave the conversation silently wrong; a new connection catches up instead.
            Hearing::Full => return Some("the interface fell behind the daemon".to_owned()),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::phone::PairedDaemon;
    use lithium_protocol::machines::{GRANTED, HANDSHAKE_FRAME, PHONE, QUIET_FOR, SILENT_FOR};
    use lithium_remote::noise::{self, PrivateKey, hex};
    use lithium_testing::TestFolder;
    use std::io::Read;
    use std::time::SystemTime;
    use tokio::io::AsyncReadExt;

    /// Takes everything, as an app keeping up does.
    struct Taking;

    impl Listener for Taking {
        fn hear(&self, _: Machine, _: Heard) -> Hearing {
            Hearing::Taken
        }
    }

    #[test]
    fn the_interface_refuses_a_daemon_of_another_account_without_sending_a_byte() {
        // Private, so that only who serves the socket can be the reason to refuse.
        let (_directory, path) = socket_place("stranger");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        // Expecting another account makes this process, which runs the listener, the stranger.
        let expected = LocalUser(LocalUser::current().0.wrapping_add(1));
        let stranger = Route(Through::Local(path.clone(), expected));

        // A client that trusted the listener would wait forever for a hello it never sends.
        let link = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), Link::connect_within(&stranger, HELLO_WITHIN)).await
        });

        let Err(ConnectFailure { outage: Outage::Refused, error: refused }) =
            link.expect("the interface refused at once")
        else {
            panic!("the interface took the stranger, or would try it again");
        };
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied, "{refused}");
        let mut received = Vec::new();
        if let Ok((mut connection, _)) = listener.accept() {
            connection.set_nonblocking(false).unwrap();
            connection.read_to_end(&mut received).unwrap();
        }
        assert!(received.is_empty(), "the interface sent {:?}", String::from_utf8_lossy(&received));
    }

    #[test]
    fn the_interface_gives_up_on_a_listener_that_accepts_and_never_says_hello_and_says_so() {
        let (_directory, path) = socket_place("silent");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let within = Duration::from_millis(200);

        let link = runtime.block_on(async {
            tokio::time::timeout(within * 10, Link::connect_within(&Route::from(&path), within)).await
        });
        drop(listener);

        let Err(ConnectFailure { outage: Outage::Retrying, error }) = link.expect("the interface gave up in time")
        else {
            panic!("the interface took the listener, or would not try again");
        };
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        assert!(error.to_string().contains("did not say hello within 0.2 seconds"), "{error}");
    }

    fn socket_place(name: &str) -> (TestFolder, PathBuf) {
        let folder = TestFolder::new(&format!("lithium-{name}"), "/lithiumd.sock".len());
        let path = folder.socket("lithiumd.sock");
        (folder, path)
    }

    fn met_saying(path: &Path, first: &'static [u8]) -> Result<Link, ConnectFailure> {
        let listener = std::os::unix::net::UnixListener::bind(path).unwrap();
        let listening = std::thread::spawn(move || {
            use std::io::{BufRead, Write};
            let (mut connection, _) = listener.accept().unwrap();
            // Read, so that closing leaves nothing unread, which would reset the connection instead.
            std::io::BufReader::new(&connection).read_line(&mut String::new()).unwrap();
            connection.write_all(first).unwrap();
        });
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let link = runtime.block_on(Link::connect_within(&path.into(), HELLO_WITHIN));
        listening.join().unwrap();
        link
    }

    #[test]
    fn a_hello_cut_off_is_tried_again_and_a_whole_first_line_that_is_no_hello_is_not() {
        let (_directory, path) = socket_place("framing");
        let cut_off = met_saying(&path, br#"{"protocol":"#);
        std::fs::remove_file(&path).unwrap();
        let not_text = met_saying(&path, b"\xff\xfe\n");
        std::fs::remove_file(&path).unwrap();
        let not_hello = met_saying(&path, b"SSH-2.0-OpenSSH\n");

        assert!(
            matches!(cut_off, Err(ConnectFailure { outage: Outage::Retrying, .. })),
            "a hello cut off was not to be tried again"
        );
        for (what, met) in [("not UTF-8", not_text), ("no hello", not_hello)] {
            let Err(ConnectFailure { outage: Outage::Refused, error }) = met else {
                panic!("a first line {what} was to be tried again")
            };
            assert!(error.to_string().contains("is no daemon of this kind"), "{error}");
        }
    }

    #[test]
    fn a_daemon_refused_on_bringing_the_link_back_ends_the_trying() {
        let (_directory, path) = socket_place("refused");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let daemon = std::thread::spawn(move || {
            use std::io::{BufRead, Write};
            let met = |hello: Hello| {
                let (mut connection, _) = listener.accept().unwrap();
                std::io::BufReader::new(&connection).read_line(&mut String::new()).unwrap();
                connection.write_all(&encode(&hello)).unwrap();
                connection
            };
            drop(met(Hello::current()));
            let mut refused = met(Hello { protocol: PROTOCOL_VERSION + 1, capabilities: Vec::new() });
            // Open until the interface closes it, as a daemon holds a connection whose hello it refuses.
            refused.read_to_end(&mut Vec::new()).unwrap();
            listener.set_nonblocking(true).unwrap();
            listener.accept().map(|_| ())
        });
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let link = runtime.block_on(Link::connect_within(&Route::from(&path), HELLO_WITHIN)).ok().unwrap();
        let (connection, queue) = mpsc::unbounded_channel();
        let outbox = Outbox::new(connection, Some(&link));
        let told = Told { machine: Machine::HERE, listener: Arc::new(Taking) };

        let kept = runtime.block_on(async {
            tokio::time::timeout(
                LONGEST_WAIT * 2,
                keep((Some(link), queue), Route::from(&path), None, outbox, told, watch::channel(()).1),
            )
            .await
        });

        assert!(kept.is_ok(), "the link went on trying after the daemon was refused");
        let after = daemon.join().unwrap();
        assert_eq!(after.map_err(|error| error.kind()), Err(io::ErrorKind::WouldBlock), "the link tried again");
    }

    /// A machine a phone is paired with, which takes each connection the phone makes and is never heard on it again,
    /// closing nothing: as one is to a phone whose network slept with it.
    async fn silent_machine() -> PairedDaemon {
        let (key, phone) = (PrivateKey::generate().unwrap(), PrivateKey::generate().unwrap());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let paired = PairedDaemon {
            name: "Studio".to_owned(),
            addresses: vec![listener.local_addr().unwrap().to_string()],
            daemon_key: hex(&key.public().0),
            private_key: hex(&phone.0),
        };
        tokio::spawn(async move {
            let mut taken = Vec::new();
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                assert_eq!(stream.read_u8().await.unwrap(), PHONE);
                let mut handshake = noise::known_handshake(PHONE, &key, None).unwrap();
                let first = noise::read_frame(&mut stream, HANDSHAKE_FRAME).await.unwrap();
                noise::read_handshake(&mut handshake, &first).unwrap();
                noise::write_handshake(&mut stream, &mut handshake).await.unwrap();
                let mut transport = handshake.into_transport_mode().unwrap();
                noise::write_transport(&mut stream, &mut transport, &[GRANTED]).await.unwrap();
                taken.push(stream);
            }
        });
        paired
    }

    /// How long the phone has slept, which the clock on the wall counts and tokio's does not.
    static SLEPT: AtomicU64 = AtomicU64::new(0);

    fn wall_clock() -> SystemTime {
        SystemTime::now() + Duration::from_secs(SLEPT.load(Ordering::Relaxed))
    }

    /// The fault this catches shows nothing wrong: the app comes back three seconds later than it could, each time its
    /// phone has slept.
    #[tokio::test]
    async fn a_phone_that_slept_through_the_silence_a_connection_lasts_ends_it_on_waking_without_asking_for_a_hello() {
        let mut remote = Remote::try_from(silent_machine().await).unwrap();
        remote.clock = wall_clock;
        let route = Route::from(remote);
        // How long tokio's clock ran from the phone's waking to the end of its connection. It stands still while
        // paused, as it does while a phone sleeps, and passes only the time something waits for.
        let woke_after = async |slept: Duration| {
            let _link = route.open().await.map_err(|failed| failed.error).unwrap();
            tokio::time::pause();
            SLEPT.fetch_add(slept.as_secs(), Ordering::Relaxed);
            let woke = tokio::time::Instant::now();
            still_answers(&route).await;
            let took = woke.elapsed();
            assert!(route.live().await.is_none(), "the connection is still up");
            tokio::time::resume();
            took
        };

        let heard_lately = woke_after(QUIET_FOR).await;
        let lost_asleep = woke_after(SILENT_FOR + Duration::from_secs(1)).await;

        assert!(heard_lately >= WAKE_WITHIN, "a connection heard {QUIET_FOR:?} before was ended in {heard_lately:?}");
        assert!(lost_asleep < WAKE_WITHIN, "a connection lost while the phone slept was kept for {lost_asleep:?}");
    }
}
