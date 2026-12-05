//! A link to another machine's daemon runs through this machine's daemon. Only a daemon of this user's own account is
//! used, since whoever serves the socket reads every message. Errors are in words for the user.

use crate::machine::Machine;
use lithium_protocol::machines::{MACHINES_VERSION, MachinesAnswer, MachinesHello, MachinesRequest};
use lithium_protocol::{
    ClientMessage, DaemonMessage, DecodeError, Hello, LocalUser, PROTOCOL_VERSION, Project, Thread, ThreadId,
    ThreadSummary, decode, encode,
};
use opentui::app::{AppProxy, ProxyError};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

/// The daemon says hello as soon as it accepts.
pub const DROPPED: &str = "the link to the daemon dropped before it answered";

pub const UNREACHED: &str = "the daemon could not be reached";

const HELLO_WITHIN: Duration = Duration::from_secs(5);

const FIRST_WAIT: Duration = Duration::from_millis(250);

const LONGEST_WAIT: Duration = Duration::from_secs(4);

pub struct Link {
    lines: Lines<BufReader<OwnedReadHalf>>,
    /// Includes its hello.
    received: u64,
    writer: OwnedWriteHalf,
    /// The name this machine knows the other by; `None` for this machine's own daemon.
    on: Option<String>,
    /// Messages that came before the link was carried and answered nothing it asked, such as the list and its changes.
    /// The app is handed them first, in order.
    held: Vec<DaemonMessage>,
    listed: bool,
}

/// `reason` is in words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disconnected {
    pub reason: String,
    pub retrying: bool,
}

/// What a view of what the daemon has says of it while the link is down.
pub fn down_word(disconnected: &Disconnected) -> &'static str {
    if disconnected.retrying { "reconnecting" } else { "disconnected" }
}

/// The new connection follows no thread and not the list. What the app hands the outbox after this goes over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reconnected;

/// For this machine's daemon the app is told `said` bare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FromMachine<M> {
    pub machine: Machine,
    pub said: M,
}

pub trait Reach {
    fn link(&mut self, machine: Machine, name: &str);
    /// The app is told nothing more of it.
    fn unlink(&mut self, machine: Machine);
    /// Asks on a connection of its own. The answer reaches the app as [`MachinesReply`], numbered `request`.
    fn ask(&mut self, request: u64, asked: MachinesRequest);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachinesReply {
    pub request: u64,
    pub answer: Result<MachinesAnswer, String>,
}

#[derive(Clone)]
pub struct Links {
    path: PathBuf,
    proxy: AppProxy,
    carried: Rc<RefCell<HashMap<Machine, LinkTask>>>,
}

/// Aborting `task` ends the link.
struct LinkTask {
    outbox: Outbox,
    task: AbortHandle,
}

impl Links {
    pub fn new(path: PathBuf, proxy: AppProxy) -> Self {
        Self { path, proxy, carried: Rc::default() }
    }

    pub fn carry(&self, machine: Machine, link: Link) {
        let listed = link.listed();
        let carried = link.carry(machine, self.path.clone(), self.proxy.clone());
        if !listed {
            carried.outbox.send(ClientMessage::List);
        }
        self.carried.borrow_mut().insert(machine, carried);
    }

    /// The sender returns whether a connection took the message; none takes one for a machine not linked to.
    pub fn sender(&self) -> impl FnMut(Machine, ClientMessage) -> bool + 'static {
        let carried = self.carried.clone();
        move |machine, message| carried.borrow().get(&machine).is_some_and(|carried| carried.outbox.send(message))
    }
}

impl Reach for Links {
    fn link(&mut self, machine: Machine, name: &str) {
        let carried = Link::later(machine, name.to_owned(), self.path.clone(), self.proxy.clone());
        if let Some(before) = self.carried.borrow_mut().insert(machine, carried) {
            before.task.abort();
        }
    }

    fn unlink(&mut self, machine: Machine) {
        if let Some(carried) = self.carried.borrow_mut().remove(&machine) {
            carried.task.abort();
        }
    }

    fn ask(&mut self, request: u64, asked: MachinesRequest) {
        let (path, proxy) = (self.path.clone(), self.proxy.clone());
        tokio::spawn(async move {
            let answering = async { Link::connect_for_machines(&path).await?.ask(&asked).await };
            let answer = answering.await.map_err(|error| error.to_string());
            deliver(|| proxy.send(MachinesReply { request, answer: answer.clone() })).await;
        });
    }
}

/// Always the connection the app was last told of. A message is never carried over to the next connection, which
/// follows nothing yet; the app sends again what the daemon has yet to answer.
#[derive(Clone)]
pub struct Outbox(Arc<Mutex<mpsc::UnboundedSender<ClientMessage>>>);

impl Outbox {
    pub fn send(&self, message: ClientMessage) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).send(message).is_ok()
    }

    fn switch_to(&self, connection: mpsc::UnboundedSender<ClientMessage>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = connection;
    }
}

enum ConnectFailure {
    /// Worth trying again: a daemon starting, or an older one upgraded and restarted, changes it.
    Unanswered(io::Error),
    /// Answers the same however often it is asked, so it is not tried again.
    Refused(io::Error),
}

/// An older daemon is tried again, since upgrading and restarting it brings the two level; a newer one is not, since
/// only a newer `lithium` speaks to it.
fn unmatched(daemon: &str, on: Option<&str>, theirs: u32, ours: u32) -> ConnectFailure {
    let versions = format!("protocol {theirs}, where this lithium speaks {ours}");
    match theirs < ours {
        true => {
            let upgrade = match on {
                Some(on) => format!("update {on}, with lithium update there, and restart its daemon"),
                None => "restart it, with lithiumd service restart".to_owned(),
            };
            ConnectFailure::Unanswered(io::Error::other(format!(
                "{daemon} runs an older Lithium ({versions}): {upgrade}"
            )))
        }
        false => ConnectFailure::Refused(io::Error::other(format!(
            "{daemon} runs a newer Lithium ({versions}): quit lithium and open it again, once lithium update has \
             updated this machine"
        ))),
    }
}

impl From<ConnectFailure> for io::Error {
    fn from(failed: ConnectFailure) -> Self {
        match failed {
            ConnectFailure::Unanswered(error) | ConnectFailure::Refused(error) => error,
        }
    }
}

impl Link {
    pub async fn connect(path: &Path) -> io::Result<Self> {
        Ok(Self::connect_as(path, LocalUser::current(), HELLO_WITHIN).await?)
    }

    pub async fn connect_on(path: &Path, on: &str) -> io::Result<Self> {
        Ok(Self::reach(path, Some(on), LocalUser::current(), HELLO_WITHIN).await?)
    }

    pub async fn connect_for_machines(path: &Path) -> io::Result<Self> {
        Ok(Self::for_machines(path, LocalUser::current(), HELLO_WITHIN).await?)
    }

    async fn for_machines(path: &Path, user: LocalUser, hello_within: Duration) -> Result<Self, ConnectFailure> {
        let opening = encode(&MachinesHello::current());
        let mut link = Self::meet(path, user, hello_within, &opening).await?;
        let line = next_line(&mut link.lines).await.map_err(ConnectFailure::Unanswered)?;
        link.received += 1;
        let hello: MachinesHello =
            decode(&line).map_err(|error| ConnectFailure::Refused(unreadable(link.received, error)))?;
        if !hello.is_compatible() {
            return Err(unmatched("the daemon", None, hello.machines, MACHINES_VERSION));
        }
        Ok(link)
    }

    async fn reach(
        path: &Path,
        on: Option<&str>,
        user: LocalUser,
        hello_within: Duration,
    ) -> Result<Self, ConnectFailure> {
        let Some(on) = on else { return Self::connect_as(path, user, hello_within).await };
        let mut link = Self::for_machines(path, user, hello_within).await?;
        match link.ask(&MachinesRequest::Link { name: on.to_owned() }).await.map_err(ConnectFailure::Unanswered)? {
            MachinesAnswer::Done => {}
            MachinesAnswer::Unreachable { reason } => return Err(ConnectFailure::Unanswered(io::Error::other(reason))),
            MachinesAnswer::Refused { reason } => return Err(ConnectFailure::Refused(io::Error::other(reason))),
            _ => return Err(ConnectFailure::Refused(io::Error::other("the daemon answered with what was not asked"))),
        }
        let exchange = async {
            link.writer.write_all(&encode(&Hello::current())).await?;
            next_line(&mut link.lines).await
        };
        let line = tokio::time::timeout(hello_within, exchange)
            .await
            .map_err(|_| {
                ConnectFailure::Unanswered(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("the daemon on {on} did not say hello within {} seconds", hello_within.as_secs_f32()),
                ))
            })?
            .map_err(ConnectFailure::Unanswered)?;
        link.received += 1;
        let hello: Hello = decode(&line).map_err(|error| ConnectFailure::Refused(unreadable(link.received, error)))?;
        if !hello.is_compatible() {
            return Err(unmatched(&format!("the daemon on {on}"), Some(on), hello.protocol, PROTOCOL_VERSION));
        }
        link.on = Some(on.to_owned());
        Ok(link)
    }

    pub async fn ask(&mut self, request: &MachinesRequest) -> io::Result<MachinesAnswer> {
        self.writer.write_all(&encode(request)).await?;
        let line = next_line(&mut self.lines).await?;
        self.received += 1;
        decode(&line).map_err(|error| unreadable(self.received, error))
    }

    async fn connect_as(path: &Path, user: LocalUser, hello_within: Duration) -> Result<Self, ConnectFailure> {
        Self::meet(path, user, hello_within, &encode(&Hello::current())).await
    }

    async fn meet(
        path: &Path,
        user: LocalUser,
        hello_within: Duration,
        opening: &[u8],
    ) -> Result<Self, ConnectFailure> {
        let stream = UnixStream::connect(path).await.map_err(|error| match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => ConnectFailure::Unanswered(io::Error::new(
                error.kind(),
                format!(
                    "no daemon is listening at {}; start it as a service, from every login on, with `lithiumd service \
                     install`, or once, in a terminal, with `lithiumd`",
                    path.display()
                ),
            )),
            // The socket and the directories to it are this account's own wherever its daemon serves.
            io::ErrorKind::PermissionDenied => ConnectFailure::Refused(io::Error::new(
                error.kind(),
                format!(
                    "the socket at {} is not this account's to use, so another account may serve it: {error}",
                    path.display()
                ),
            )),
            _ => ConnectFailure::Unanswered(error),
        })?;
        let peer = stream.peer_cred().map_err(|error| {
            let reason = format!("cannot tell who serves the socket at {}: {error}", path.display());
            ConnectFailure::Unanswered(io::Error::new(error.kind(), reason))
        })?;
        user.check_peer(peer.uid()).map_err(|error| {
            ConnectFailure::Refused(io::Error::new(
                error.kind(),
                format!(
                    "the socket at {} is served by another account, so lithium will not use it: {error}",
                    path.display()
                ),
            ))
        })?;
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);

        let exchange = async {
            writer.write_all(opening).await?;
            let mut line = Vec::new();
            reader.read_until(b'\n', &mut line).await?;
            match line.pop() {
                Some(b'\n') => Ok(line),
                // As it does when a daemon stops partway, so it is worth trying again.
                _ => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the daemon closed the connection")),
            }
        };
        let line = tokio::time::timeout(hello_within, exchange)
            .await
            .map_err(|_| {
                ConnectFailure::Unanswered(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "the program listening at {} did not say hello within {} seconds, as a daemon does at once",
                        path.display(),
                        hello_within.as_secs_f32()
                    ),
                ))
            })?
            .map_err(ConnectFailure::Unanswered)?;
        let no_daemon = |why: String| {
            let reason = format!("the program listening at {} is no daemon of this kind: {why}", path.display());
            ConnectFailure::Refused(io::Error::new(io::ErrorKind::InvalidData, reason))
        };
        let line = String::from_utf8(line)
            .map_err(|_| no_daemon("its first line is not UTF-8, where a hello was due".to_owned()))?;
        let hello: Hello =
            decode(&line).map_err(|error| no_daemon(format!("its first line is {error}, where a hello was due")))?;
        if !hello.is_compatible() {
            return Err(unmatched("the daemon", None, hello.protocol, PROTOCOL_VERSION));
        }
        Ok(Self { lines: reader.lines(), received: 1, writer, on: None, held: Vec::new(), listed: false })
    }

    pub async fn open(&mut self, thread: ThreadId) -> io::Result<Thread> {
        match self
            .ask_daemon(ClientMessage::Open { thread }, |answer| matches!(answer, DaemonMessage::Opened { .. }))
            .await?
        {
            DaemonMessage::Opened { thread } => Ok(thread),
            _ => unreachable!("only an opened thread answers"),
        }
    }

    pub async fn list(&mut self) -> io::Result<(Vec<Project>, Vec<ThreadSummary>)> {
        let listed =
            self.ask_daemon(ClientMessage::List, |answer| matches!(answer, DaemonMessage::List { .. })).await?;
        let DaemonMessage::List { projects, threads, .. } = &listed else { unreachable!("only a list answers") };
        let listed_now = (projects.clone(), threads.clone());
        self.held.push(listed);
        self.listed = true;
        Ok(listed_now)
    }

    /// The daemon lists once per connection.
    pub fn listed(&self) -> bool {
        self.listed
    }

    pub async fn add_project(&mut self, folder: &str) -> io::Result<Project> {
        let asked = ClientMessage::AddProject { folder: folder.to_owned() };
        match self.ask_daemon(asked, |answer| matches!(answer, DaemonMessage::Project { .. })).await? {
            DaemonMessage::Project { project } => Ok(project),
            _ => unreachable!("only a project answers"),
        }
    }

    /// Only for a link never carried; read what comes of it with [`Self::next`].
    pub async fn tell(&mut self, message: &ClientMessage) -> io::Result<()> {
        self.writer.write_all(&encode(message)).await
    }

    /// Only for a link never carried. Held messages come first, in order.
    pub async fn next(&mut self) -> io::Result<DaemonMessage> {
        if !self.held.is_empty() {
            return Ok(self.held.remove(0));
        }
        let line = next_line(&mut self.lines).await?;
        self.received += 1;
        decode(&line).map_err(|error| unreadable(self.received, error))
    }

    /// Holds for the app every message that comes before the answer. A refusal answers whatever is asked.
    async fn ask_daemon(
        &mut self,
        message: ClientMessage,
        answers: impl Fn(&DaemonMessage) -> bool,
    ) -> io::Result<DaemonMessage> {
        self.writer.write_all(&encode(&message)).await?;
        loop {
            let line = next_line(&mut self.lines).await?;
            self.received += 1;
            match decode(&line).map_err(|error| unreadable(self.received, error))? {
                DaemonMessage::Refused { reason } => {
                    return Err(io::Error::other(format!("the daemon refused: {reason}")));
                }
                answer if answers(&answer) => return Ok(answer),
                unasked => self.held.push(unasked),
            }
        }
    }

    /// No timer runs while the link is up.
    fn carry(mut self, machine: Machine, path: PathBuf, proxy: AppProxy) -> LinkTask {
        let told = AppSender { machine, proxy };
        for held in std::mem::take(&mut self.held) {
            // Only an app that has ended refuses it, and then nothing is to be told.
            let _ = told.send(held);
        }
        let (connection, queue) = mpsc::unbounded_channel();
        let outbox = Outbox(Arc::new(Mutex::new(connection)));
        let on = self.on.clone();
        let task = tokio::spawn(keep(Some((self, queue)), path, on, outbox.clone(), told)).abort_handle();
        LinkTask { outbox, task }
    }

    /// Holds nothing up for a link not yet up: the app is told at once it is [`Disconnected`], as when a link drops.
    fn later(machine: Machine, on: String, path: PathBuf, proxy: AppProxy) -> LinkTask {
        let told = AppSender { machine, proxy };
        let (connection, _) = mpsc::unbounded_channel();
        let outbox = Outbox(Arc::new(Mutex::new(connection)));
        let reason = format!("lithium has yet to reach {on}");
        let _ = told.send(Disconnected { reason, retrying: true });
        let task = tokio::spawn(keep(None, path, Some(on), outbox.clone(), told)).abort_handle();
        LinkTask { outbox, task }
    }

    /// `None` when the app has ended. Once it returns, `queue` takes nothing more.
    async fn serve(self, mut queue: mpsc::UnboundedReceiver<ClientMessage>, told: &AppSender) -> Option<String> {
        let Self { mut lines, received, mut writer, .. } = self;
        let transmit = async {
            while let Some(message) = queue.recv().await {
                if let Err(error) = writer.write_all(&encode(&message)).await {
                    return format!("the connection to the daemon failed: {error}");
                }
            }
            // Only the app's end closes the queue, and `receive` reports that, so this side waits.
            std::future::pending().await
        };
        tokio::select! {
            reason = receive(&mut lines, received, told) => reason,
            reason = transmit => Some(reason),
        }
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
    mut link: Option<(Link, mpsc::UnboundedReceiver<ClientMessage>)>,
    path: PathBuf,
    on: Option<String>,
    outbox: Outbox,
    told: AppSender,
) {
    let mut waits = Backoff::new();
    loop {
        if let Some((up, queue)) = link.take() {
            let since = Instant::now();
            let Some(reason) = up.serve(queue, &told).await else { return };
            waits.dropped_after(since.elapsed());
            if !told.tell(Disconnected { reason, retrying: true }).await {
                return;
            }
        }
        tokio::time::sleep(waits.take()).await;
        let up = match Link::reach(&path, on.as_deref(), LocalUser::current(), HELLO_WITHIN).await {
            Ok(up) => up,
            Err(ConnectFailure::Unanswered(error)) => {
                if !told.tell(Disconnected { reason: error.to_string(), retrying: true }).await {
                    return;
                }
                continue;
            }
            Err(ConnectFailure::Refused(error)) => {
                told.tell(Disconnected { reason: error.to_string(), retrying: false }).await;
                return;
            }
        };
        let (connection, queue) = mpsc::unbounded_channel();
        // On the app's thread, in order with what the app is told, so that what it hands the outbox before it learns of
        // the new connection never goes over it.
        let switched = deliver(|| {
            let (outbox, connection) = (outbox.clone(), connection.clone());
            told.proxy.post(move |_| outbox.switch_to(connection))
        });
        if !switched.await || !told.tell(Reconnected).await {
            return;
        }
        link = Some((up, queue));
    }
}

struct AppSender {
    machine: Machine,
    proxy: AppProxy,
}

impl AppSender {
    fn send<M: Send + 'static>(&self, message: M) -> Result<(), ProxyError> {
        match self.machine {
            Machine::HERE => self.proxy.send(message),
            machine => self.proxy.send(FromMachine { machine, said: message }),
        }
    }

    async fn tell<M: Clone + Send + 'static>(&self, message: M) -> bool {
        deliver(|| self.send(message.clone())).await
    }
}

async fn deliver(mut push: impl FnMut() -> Result<(), ProxyError>) -> bool {
    loop {
        match push() {
            Ok(()) => return true,
            Err(ProxyError::Closed) => return false,
            Err(ProxyError::Full) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
}

async fn next_line(lines: &mut Lines<BufReader<OwnedReadHalf>>) -> io::Result<String> {
    lines
        .next_line()
        .await?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "the daemon closed the connection"))
}

/// Says where and how the line failed but not what it held, since the failure can reach stderr.
fn unreadable(number: u64, error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the daemon's line {number} is {error}"))
}

async fn receive(lines: &mut Lines<BufReader<OwnedReadHalf>>, mut received: u64, told: &AppSender) -> Option<String> {
    loop {
        let message = match lines.next_line().await {
            Ok(Some(line)) => {
                received += 1;
                match decode::<DaemonMessage>(&line) {
                    Ok(message) => message,
                    Err(error) => return Some(unreadable(received, error).to_string()),
                }
            }
            Ok(None) => return Some("the daemon closed the connection".to_owned()),
            Err(error) => return Some(format!("the connection to the daemon failed: {error}")),
        };
        match told.send(message) {
            Ok(()) => {}
            Err(ProxyError::Closed) => return None,
            // Dropping one message would leave the conversation silently wrong; a new connection catches up instead.
            Err(ProxyError::Full) => return Some("the interface fell behind the daemon".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestDirectory;

    use std::io::Read;

    #[test]
    fn the_waits_between_tries_grow_to_a_few_seconds_and_start_over_once_the_link_has_stayed_up() {
        let mut waits = Backoff::new();
        let millis = |waits: &mut Backoff, count| (0..count).map(|_| waits.take().as_millis()).collect::<Vec<_>>();

        let first = millis(&mut waits, 7);
        waits.dropped_after(LONGEST_WAIT - Duration::from_millis(1));
        let soon = millis(&mut waits, 1);
        waits.dropped_after(LONGEST_WAIT);
        let later = millis(&mut waits, 2);

        assert_eq!(first, [0, 250, 500, 1000, 2000, 4000, 4000]);
        assert_eq!((soon, later), (vec![4000], vec![0, 250]));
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

        // A client that trusted the listener would wait forever for a hello it never sends.
        let link = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), Link::connect_as(&path, expected, HELLO_WITHIN)).await
        });

        let Err(ConnectFailure::Refused(refused)) = link.expect("the interface refused at once") else {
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
            tokio::time::timeout(within * 10, Link::connect_as(&path, LocalUser::current(), within)).await
        });
        drop(listener);

        let Err(ConnectFailure::Unanswered(error)) = link.expect("the interface gave up in time") else {
            panic!("the interface took the listener, or would not try again");
        };
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        assert!(error.to_string().contains("did not say hello within 0.2 seconds"), "{error}");
    }

    fn socket_place(name: &str) -> (TestDirectory, PathBuf) {
        let directory = TestDirectory::new(name);
        let path = directory.socket("lithiumd.sock");
        (directory, path)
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
        let link = runtime.block_on(Link::connect_as(path, LocalUser::current(), HELLO_WITHIN));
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

        assert!(matches!(cut_off, Err(ConnectFailure::Unanswered(_))), "a hello cut off was not to be tried again");
        for (what, met) in [("not UTF-8", not_text), ("no hello", not_hello)] {
            let Err(ConnectFailure::Refused(error)) = met else { panic!("a first line {what} was to be tried again") };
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
            let mut refused = met(Hello { protocol: PROTOCOL_VERSION + 1 });
            // Open until the interface closes it, as a daemon holds a connection whose hello it refuses.
            refused.read_to_end(&mut Vec::new()).unwrap();
            listener.set_nonblocking(true).unwrap();
            listener.accept().map(|_| ())
        });
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let link = runtime.block_on(Link::connect_as(&path, LocalUser::current(), HELLO_WITHIN)).ok().unwrap();
        let (connection, queue) = mpsc::unbounded_channel();
        let outbox = Outbox(Arc::new(Mutex::new(connection)));
        let app = opentui::testing::TestApp::new(20, 5);
        let told = AppSender { machine: Machine::HERE, proxy: app.proxy() };

        let kept = runtime.block_on(async {
            tokio::time::timeout(LONGEST_WAIT * 2, keep(Some((link, queue)), path.clone(), None, outbox, told)).await
        });

        assert!(kept.is_ok(), "the link went on trying after the daemon was refused");
        let after = daemon.join().unwrap();
        assert_eq!(after.map_err(|error| error.kind()), Err(io::ErrorKind::WouldBlock), "the link tried again");
    }
}
