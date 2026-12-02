//! The interface's link to its daemon: a connection, and once the app runs, a new connection each time one drops. A
//! link may be to another machine's daemon, which the interface's own daemon links it to, over the same connection.
//! The interface holds a link to each machine, in [`Links`], which gains one as a machine joins the group and ends one
//! as a machine is removed or switched off, and the app is told what comes over each, and what becomes of it, as the bare message
//! for this machine's and inside [`On`] for another's.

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

/// How long the daemon has to say hello once it accepts the connection, which it does at once.
const HELLO_WITHIN: Duration = Duration::from_secs(5);

/// The wait before the second try to bring a dropped link back, the first being at once. Each wait after it is
/// twice the one before, up to [`LONGEST_WAIT`].
const FIRST_WAIT: Duration = Duration::from_millis(250);

/// The longest wait between tries to bring a dropped link back.
const LONGEST_WAIT: Duration = Duration::from_secs(4);

/// A connection to the daemon that has exchanged hellos.
pub struct Link {
    lines: Lines<BufReader<OwnedReadHalf>>,
    /// How many lines the daemon has sent, its hello included.
    received: u64,
    writer: OwnedWriteHalf,
    /// The machine whose daemon the connection is linked to, by the name this one knows it by, if it is linked.
    on: Option<String>,
    /// What the daemon sent before the link was carried that answered no question the link asked then: the list,
    /// if it was asked for, which the daemon gives once on a connection, and each change to it since. The app is handed
    /// them first, in order.
    held: Vec<DaemonMessage>,
    /// Whether the list was asked for before the link was carried.
    listed: bool,
}

/// The link to the daemon is down, for `reason`, in words for the user: its connection ended, or the latest try to
/// bring it back failed. It is tried again if `retrying`, and else it stays down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disconnected {
    pub reason: String,
    pub retrying: bool,
}

/// The link to the daemon is back, on a new connection that follows no thread and not the list. What the app is sent
/// after this comes over it, and what the app hands the outbox after this goes over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reconnected;

/// What the daemon of the member `machine` said, or what became of the link to it, `said`, which for this
/// machine's daemon the app is told bare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct On<M> {
    pub machine: Machine,
    pub said: M,
}

/// What the screen has the links do as the members of this machine's group change, and what it asks this machine's
/// daemon of them, beside the messages it hands each machine's daemon.
pub trait Reach {
    /// Links to the daemon of `machine`, newly a member known as `name`, as a dropped link is brought back.
    fn link(&mut self, machine: Machine, name: &str);
    /// Ends the link to the daemon of `machine`, no longer linked to, of which the app is told nothing more.
    fn unlink(&mut self, machine: Machine);
    /// Asks this machine's daemon `asked`, on a connection of its own, the app being told its answer as [`Answered`],
    /// numbered `request`.
    fn ask(&mut self, request: u64, asked: MachinesRequest);
}

/// What this machine's daemon answered the request of [`Reach::ask`] numbered `request`, or why it did not, in words
/// for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answered {
    pub request: u64,
    pub answer: Result<MachinesAnswer, String>,
}

/// The links to the daemon of each machine the interface links to, on the current Tokio runtime, through the daemon
/// at `path`, telling the app by `proxy` what comes over each.
#[derive(Clone)]
pub struct Links {
    path: PathBuf,
    proxy: AppProxy,
    carried: Rc<RefCell<HashMap<Machine, Carried>>>,
}

/// A link being carried, and the task that carries it, which ends it.
struct Carried {
    outbox: Outbox,
    task: AbortHandle,
}

impl Links {
    pub fn new(path: PathBuf, proxy: AppProxy) -> Self {
        Self { path, proxy, carried: Rc::default() }
    }

    /// Carries `link`, made to the daemon of `machine` before the app ran, asking it for the list if it was not.
    pub fn carry(&self, machine: Machine, link: Link) {
        let listed = link.listed();
        let carried = link.carry(machine, self.path.clone(), self.proxy.clone());
        if !listed {
            carried.outbox.send(ClientMessage::List);
        }
        self.carried.borrow_mut().insert(machine, carried);
    }

    /// What hands a message to the daemon of a machine, and says whether its connection took it: one to a machine not
    /// linked to is taken by none.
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
            deliver(|| proxy.send(Answered { request, answer: answer.clone() })).await;
        });
    }
}

/// Where the app hands the daemon its messages: always to the connection it was last told of, by the link's start or a
/// [`Reconnected`]. A message is never carried over to the next connection, since the app could not yet know it was
/// for a connection that follows nothing: one handed after the connection ended is not taken, and the app sends again
/// what the daemon has yet to answer.
#[derive(Clone)]
pub struct Outbox(Arc<Mutex<mpsc::UnboundedSender<ClientMessage>>>);

impl Outbox {
    /// Hands `message` to the connection, and says whether it took it: one that has ended takes nothing.
    pub fn send(&self, message: ClientMessage) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).send(message).is_ok()
    }

    fn switch_to(&self, connection: mpsc::UnboundedSender<ClientMessage>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = connection;
    }
}

/// Why there is no connection to the daemon, in words for the user.
enum Failed {
    /// Nothing answered as a daemon does, which a daemon starting changes: there is no socket, nothing listens, the
    /// connection closed, even partway through a hello, or no hello came in time; or a daemon of an older protocol
    /// answered, which one upgraded and restarted changes.
    Unanswered(io::Error),
    /// What answered is no daemon this interface may use, and answers the same however often it is asked: it is of
    /// another account, or the kernel keeps this account from its socket, it speaks a newer protocol, or its whole
    /// first line is no hello, so it is no daemon of this kind.
    Refused(io::Error),
}

/// Why there is no connection to `daemon`, the one of the machine this one knows as `on`, if any, else this machine's,
/// which speaks the protocol `theirs` where this lithium speaks `ours`. A daemon the older of the two is tried again,
/// since upgrading and restarting it brings the two level with no new interface; one the newer is not, since only a
/// newer lithium speaks to it.
fn unmatched(daemon: &str, on: Option<&str>, theirs: u32, ours: u32) -> Failed {
    let versions = format!("protocol {theirs}, where this lithium speaks {ours}");
    match theirs < ours {
        true => {
            let upgrade = match on {
                Some(on) => format!("update {on}, with lithium update there, and restart its daemon"),
                None => "restart it, with lithiumd service restart".to_owned(),
            };
            Failed::Unanswered(io::Error::other(format!("{daemon} runs an older Lithium ({versions}): {upgrade}")))
        }
        false => Failed::Refused(io::Error::other(format!(
            "{daemon} runs a newer Lithium ({versions}): quit lithium and open it again, once lithium update has \
             updated this machine"
        ))),
    }
}

impl From<Failed> for io::Error {
    fn from(failed: Failed) -> Self {
        match failed {
            Failed::Unanswered(error) | Failed::Refused(error) => error,
        }
    }
}

impl Link {
    /// Connects to the daemon listening at `path`, if this user's own account runs it. The error says, for the
    /// user, why there is no connection.
    pub async fn connect(path: &Path) -> io::Result<Self> {
        Ok(Self::connect_as(path, LocalUser::current(), HELLO_WITHIN).await?)
    }

    /// Connects through the daemon listening at `path`, if this user's own account runs it, to the daemon of the
    /// machine it knows as `on`. The error says, for the user, why there is no connection.
    pub async fn connect_on(path: &Path, on: &str) -> io::Result<Self> {
        Ok(Self::reach(path, Some(on), LocalUser::current(), HELLO_WITHIN).await?)
    }

    /// Connects to the daemon at `path` as [`Self::connect`] does, to speak the machines protocol in its place.
    pub async fn connect_for_machines(path: &Path) -> io::Result<Self> {
        Ok(Self::for_machines(path, LocalUser::current(), HELLO_WITHIN).await?)
    }

    async fn for_machines(path: &Path, user: LocalUser, hello_within: Duration) -> Result<Self, Failed> {
        let opening = encode(&MachinesHello::current());
        let mut link = Self::meet(path, user, hello_within, &opening).await?;
        let line = next_line(&mut link.lines).await.map_err(Failed::Unanswered)?;
        link.received += 1;
        let hello: MachinesHello = decode(&line).map_err(|error| Failed::Refused(unreadable(link.received, error)))?;
        if !hello.is_compatible() {
            return Err(unmatched("the daemon", None, hello.machines, MACHINES_VERSION));
        }
        Ok(link)
    }

    /// Connects to the daemon at `path`, run by `user`, or through it to the daemon of the machine it knows as `on`,
    /// and exchanges hellos, each daemon given `hello_within` to say its own.
    async fn reach(path: &Path, on: Option<&str>, user: LocalUser, hello_within: Duration) -> Result<Self, Failed> {
        let Some(on) = on else { return Self::connect_as(path, user, hello_within).await };
        let mut link = Self::for_machines(path, user, hello_within).await?;
        match link.ask(&MachinesRequest::Link { name: on.to_owned() }).await.map_err(Failed::Unanswered)? {
            MachinesAnswer::Done => {}
            MachinesAnswer::Unreachable { reason } => return Err(Failed::Unanswered(io::Error::other(reason))),
            MachinesAnswer::Refused { reason } => return Err(Failed::Refused(io::Error::other(reason))),
            _ => return Err(Failed::Refused(io::Error::other("the daemon answered with what was not asked"))),
        }
        let exchange = async {
            link.writer.write_all(&encode(&Hello::current())).await?;
            next_line(&mut link.lines).await
        };
        let line = tokio::time::timeout(hello_within, exchange)
            .await
            .map_err(|_| {
                Failed::Unanswered(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("the daemon on {on} did not say hello within {} seconds", hello_within.as_secs_f32()),
                ))
            })?
            .map_err(Failed::Unanswered)?;
        link.received += 1;
        let hello: Hello = decode(&line).map_err(|error| Failed::Refused(unreadable(link.received, error)))?;
        if !hello.is_compatible() {
            return Err(unmatched(&format!("the daemon on {on}"), Some(on), hello.protocol, PROTOCOL_VERSION));
        }
        link.on = Some(on.to_owned());
        Ok(link)
    }

    /// Asks the daemon `request`, over a link [`Self::connect_for_machines`] made, and returns its answer.
    pub async fn ask(&mut self, request: &MachinesRequest) -> io::Result<MachinesAnswer> {
        self.writer.write_all(&encode(request)).await?;
        let line = next_line(&mut self.lines).await?;
        self.received += 1;
        decode(&line).map_err(|error| unreadable(self.received, error))
    }

    async fn connect_as(path: &Path, user: LocalUser, hello_within: Duration) -> Result<Self, Failed> {
        Self::meet(path, user, hello_within, &encode(&Hello::current())).await
    }

    /// Connects to the daemon at `path`, run by `user`, and exchanges hellos, the client's first line being `opening`.
    async fn meet(path: &Path, user: LocalUser, hello_within: Duration, opening: &[u8]) -> Result<Self, Failed> {
        let stream = UnixStream::connect(path).await.map_err(|error| match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => Failed::Unanswered(io::Error::new(
                error.kind(),
                format!(
                    "no daemon is listening at {}; start it as a service, from every login on, with `lithiumd service \
                     install`, or once, in a terminal, with `lithiumd`",
                    path.display()
                ),
            )),
            // The socket and the directories to it are this account's own wherever its daemon serves.
            io::ErrorKind::PermissionDenied => Failed::Refused(io::Error::new(
                error.kind(),
                format!(
                    "the socket at {} is not this account's to use, so another account may serve it: {error}",
                    path.display()
                ),
            )),
            _ => Failed::Unanswered(error),
        })?;
        let peer = stream.peer_cred().map_err(|error| {
            let reason = format!("cannot tell who serves the socket at {}: {error}", path.display());
            Failed::Unanswered(io::Error::new(error.kind(), reason))
        })?;
        user.check_peer(peer.uid()).map_err(|error| {
            Failed::Refused(io::Error::new(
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
                // The connection closed before the line ended, as it does when a daemon stops partway.
                _ => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the daemon closed the connection")),
            }
        };
        let line = tokio::time::timeout(hello_within, exchange)
            .await
            .map_err(|_| {
                Failed::Unanswered(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "the program listening at {} did not say hello within {} seconds, as a daemon does at once",
                        path.display(),
                        hello_within.as_secs_f32()
                    ),
                ))
            })?
            .map_err(Failed::Unanswered)?;
        let no_daemon = |why: String| {
            let reason = format!("the program listening at {} is no daemon of this kind: {why}", path.display());
            Failed::Refused(io::Error::new(io::ErrorKind::InvalidData, reason))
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

    /// Follows the daemon's thread `thread`, and returns it as it stands. The error says, for the user, why there is
    /// none.
    pub async fn open(&mut self, thread: ThreadId) -> io::Result<Thread> {
        match self
            .ask_daemon(ClientMessage::Open { thread }, |answer| matches!(answer, DaemonMessage::Opened { .. }))
            .await?
        {
            DaemonMessage::Opened { thread } => Ok(thread),
            _ => unreachable!("only an opened thread answers"),
        }
    }

    /// The daemon's projects and its threads, as it lists them, each change to which then comes on the link, and
    /// which the app is handed whole once the link is carried.
    pub async fn list(&mut self) -> io::Result<(Vec<Project>, Vec<ThreadSummary>)> {
        let listed =
            self.ask_daemon(ClientMessage::List, |answer| matches!(answer, DaemonMessage::List { .. })).await?;
        let DaemonMessage::List { projects, threads, .. } = &listed else { unreachable!("only a list answers") };
        let listed_now = (projects.clone(), threads.clone());
        self.held.push(listed);
        self.listed = true;
        Ok(listed_now)
    }

    /// Whether the daemon has listed its projects and threads on the connection, which it does once.
    pub fn listed(&self) -> bool {
        self.listed
    }

    /// The project of `folder`, which the daemon adds if it has none, making the folder if it is not there. The
    /// error says, for the user, why there is none.
    pub async fn add_project(&mut self, folder: &str) -> io::Result<Project> {
        let asked = ClientMessage::AddProject { folder: folder.to_owned() };
        match self.ask_daemon(asked, |answer| matches!(answer, DaemonMessage::Project { .. })).await? {
            DaemonMessage::Project { project } => Ok(project),
            _ => unreachable!("only a project answers"),
        }
    }

    /// Sends `message`, for a link never carried, whose holder reads what comes of it by [`Self::next`].
    pub async fn tell(&mut self, message: &ClientMessage) -> io::Result<()> {
        self.writer.write_all(&encode(message)).await
    }

    /// The next message from the daemon, for a link never carried: first each the link held, in order. The error says,
    /// for the user, why there is none.
    pub async fn next(&mut self) -> io::Result<DaemonMessage> {
        if !self.held.is_empty() {
            return Ok(self.held.remove(0));
        }
        let line = next_line(&mut self.lines).await?;
        self.received += 1;
        decode(&line).map_err(|error| unreadable(self.received, error))
    }

    /// Sends `message`, before the link is carried, and returns the daemon's answer, the first message that
    /// `answers`, holding for the app each that comes before it, as a change to the list does once it is asked for.
    /// The error says, for the user, why there is none, a refusal among them, which answers whatever is asked.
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

    /// Starts carrying messages on the current Tokio runtime, until the app ends or the task returned is ended: each
    /// later message from the daemon reaches `proxy` as a [`DaemonMessage`], inside [`On`] if the link is to the daemon
    /// of `machine`, another than this one, as everything the app is told of it is, and each message handed to the
    /// outbox returned goes to the daemon, in order. When the connection ends the app is told it is [`Disconnected`],
    /// and the link tries at once to bring it back from the daemon at `path`, or through it from the same machine's,
    /// and then again after each wait, the waits growing to [`LONGEST_WAIT`], telling the app why each try failed,
    /// until one is [`Reconnected`]. A daemon that answers as no daemon this interface may use, or a machine that does
    /// not allow this one, is not tried again. A connection that stayed up as long as the longest wait starts the waits
    /// over, so that a daemon that keeps dropping it is tried no more often than the longest wait allows. No timer
    /// runs while the link is up.
    fn carry(mut self, machine: Machine, path: PathBuf, proxy: AppProxy) -> Carried {
        let told = Told { machine, proxy };
        for held in std::mem::take(&mut self.held) {
            // Only an app that has ended refuses it, and then nothing is to be told.
            let _ = told.send(held);
        }
        let (connection, queue) = mpsc::unbounded_channel();
        let outbox = Outbox(Arc::new(Mutex::new(connection)));
        let on = self.on.clone();
        let task = tokio::spawn(keep(Some((self, queue)), path, on, outbox.clone(), told)).abort_handle();
        Carried { outbox, task }
    }

    /// Carries messages as [`Self::carry`] does, over a link to the daemon of the machine this one knows as `on`, which
    /// is not yet up, without holding anything up for it: the app is told at once that it is [`Disconnected`], as it is
    /// when a link drops, and the link is then brought up as a dropped one is brought back.
    fn later(machine: Machine, on: String, path: PathBuf, proxy: AppProxy) -> Carried {
        let told = Told { machine, proxy };
        let (connection, _) = mpsc::unbounded_channel();
        let outbox = Outbox(Arc::new(Mutex::new(connection)));
        let reason = format!("lithium has yet to reach {on}");
        let _ = told.send(Disconnected { reason, retrying: true });
        let task = tokio::spawn(keep(None, path, Some(on), outbox.clone(), told)).abort_handle();
        Carried { outbox, task }
    }

    /// Carries messages over the connection until it ends, and says why it ended, or nothing if the app has ended.
    /// Once it has ended, `queue` takes nothing more.
    async fn serve(self, mut queue: mpsc::UnboundedReceiver<ClientMessage>, told: &Told) -> Option<String> {
        let Self { mut lines, received, mut writer, .. } = self;
        let transmit = async {
            while let Some(message) = queue.recv().await {
                if let Err(error) = writer.write_all(&encode(&message)).await {
                    return format!("the connection to the daemon failed: {error}");
                }
            }
            // Only the app's end closes the queue, which the receiving side then finds.
            std::future::pending().await
        };
        tokio::select! {
            reason = receive(&mut lines, received, told) => reason,
            reason = transmit => Some(reason),
        }
    }
}

/// The waits before each try to bring a dropped link back: none before the first, then [`FIRST_WAIT`], each after it
/// twice the one before, up to [`LONGEST_WAIT`]. A link that drops again soon after it came back goes on from the wait
/// reached, so that a daemon that keeps dropping it is tried no more often than the longest wait allows; one that
/// stayed up as long as the longest wait starts them over.
struct Waits {
    next: Duration,
}

impl Waits {
    fn new() -> Self {
        Self { next: Duration::ZERO }
    }

    /// The wait before the next try.
    fn take(&mut self) -> Duration {
        let wait = self.next;
        self.next = if wait.is_zero() { FIRST_WAIT } else { (wait * 2).min(LONGEST_WAIT) };
        wait
    }

    /// Takes it that the link dropped after it was `up` for so long.
    fn dropped_after(&mut self, up: Duration) {
        if up >= LONGEST_WAIT {
            *self = Self::new();
        }
    }
}

/// Carries messages over `link`, if it is up, and over a new connection to the daemon at `path`, or through it to the
/// daemon of the machine it knows as `on`, each time one ends, switching `outbox` to each, until the app ends or a
/// daemon is refused.
async fn keep(
    mut link: Option<(Link, mpsc::UnboundedReceiver<ClientMessage>)>,
    path: PathBuf,
    on: Option<String>,
    outbox: Outbox,
    told: Told,
) {
    let mut waits = Waits::new();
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
            Err(Failed::Unanswered(error)) => {
                if !told.tell(Disconnected { reason: error.to_string(), retrying: true }).await {
                    return;
                }
                continue;
            }
            Err(Failed::Refused(error)) => {
                told.tell(Disconnected { reason: error.to_string(), retrying: false }).await;
                return;
            }
        };
        let (connection, queue) = mpsc::unbounded_channel();
        // On the app's thread, in order with what the app is told, so that what it hands the outbox before it learns
        // of the new connection never goes over it.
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

/// The app, as a link to the daemon of `machine` tells it what comes over the link and what becomes of it.
struct Told {
    machine: Machine,
    proxy: AppProxy,
}

impl Told {
    /// Hands `message` to the app, bare for this machine's daemon and inside [`On`] for another's.
    fn send<M: Send + 'static>(&self, message: M) -> Result<(), ProxyError> {
        match self.machine {
            Machine::HERE => self.proxy.send(message),
            machine => self.proxy.send(On { machine, said: message }),
        }
    }

    /// Hands `message` to the app as [`Self::send`] does, waiting while its queue is full, and says whether the app is
    /// still there to take it.
    async fn tell<M: Clone + Send + 'static>(&self, message: M) -> bool {
        deliver(|| self.send(message.clone())).await
    }
}

/// Pushes what `push` does to the app, again while the app's queue is full, and says whether the app is still there.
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

/// The failure of the daemon's line `number`, counting its hello as the first, which says where and how it failed
/// but not what it held, since the failure can reach stderr.
fn unreadable(number: u64, error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the daemon's line {number} is {error}"))
}

/// Hands each message from the daemon to the app until the connection ends, and says why it ended, or nothing if the
/// app has ended.
async fn receive(lines: &mut Lines<BufReader<OwnedReadHalf>>, mut received: u64, told: &Told) -> Option<String> {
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

    /// A dropped link is tried again at once, then after waits that double to a few seconds and stay there; one that
    /// drops again soon after it came back goes on from the wait it reached, and one that stayed up starts over.
    #[test]
    fn the_waits_between_tries_grow_to_a_few_seconds_and_start_over_once_the_link_has_stayed_up() {
        let mut waits = Waits::new();
        let millis = |waits: &mut Waits, count| (0..count).map(|_| waits.take().as_millis()).collect::<Vec<_>>();

        let first = millis(&mut waits, 7);
        waits.dropped_after(LONGEST_WAIT - Duration::from_millis(1));
        let soon = millis(&mut waits, 1);
        waits.dropped_after(LONGEST_WAIT);
        let later = millis(&mut waits, 2);

        assert_eq!(first, [0, 250, 500, 1000, 2000, 4000, 4000]);
        assert_eq!((soon, later), (vec![4000], vec![0, 250]));
    }

    /// Whoever serves the socket reads every message, so only a daemon of this user's own account may.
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

        let Err(Failed::Refused(refused)) = link.expect("the interface refused at once") else {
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

    /// A daemon says hello as soon as it accepts, so a listener that accepts and says nothing is stuck or no daemon,
    /// and waiting on it would leave the interface hanging with nothing on the screen.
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

        let Err(Failed::Unanswered(error)) = link.expect("the interface gave up in time") else {
            panic!("the interface took the listener, or would not try again");
        };
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        assert!(error.to_string().contains("did not say hello within 0.2 seconds"), "{error}");
    }

    /// A private directory for one test, with the path of a socket in it.
    fn socket_place(name: &str) -> (TestDirectory, PathBuf) {
        let directory = TestDirectory::new(name);
        let path = directory.socket("lithiumd.sock");
        (directory, path)
    }

    /// What the interface makes of a listener at `path` that, once it has accepted and read the interface's hello,
    /// writes `first` and closes.
    fn met_saying(path: &Path, first: &'static [u8]) -> Result<Link, Failed> {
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

    /// A hello cut off by the connection closing is an exchange that ended, as one with a daemon stopping does, and
    /// is tried again; a whole first line that cannot be a hello is from no daemon of this kind, and is not.
    #[test]
    fn a_hello_cut_off_is_tried_again_and_a_whole_first_line_that_is_no_hello_is_not() {
        let (_directory, path) = socket_place("framing");
        let cut_off = met_saying(&path, br#"{"protocol":"#);
        std::fs::remove_file(&path).unwrap();
        let not_text = met_saying(&path, b"\xff\xfe\n");
        std::fs::remove_file(&path).unwrap();
        let not_hello = met_saying(&path, b"SSH-2.0-OpenSSH\n");

        assert!(matches!(cut_off, Err(Failed::Unanswered(_))), "a hello cut off was not to be tried again");
        for (what, met) in [("not UTF-8", not_text), ("no hello", not_hello)] {
            let Err(Failed::Refused(error)) = met else { panic!("a first line {what} was to be tried again") };
            assert!(error.to_string().contains("is no daemon of this kind"), "{error}");
        }
    }

    /// A daemon met on bringing the link back that this interface may not use ends the trying: once the link has
    /// said so, it has stopped, and tries that daemon, or any other at the socket, no more.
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
        let told = Told { machine: Machine::HERE, proxy: app.proxy() };

        let kept = runtime.block_on(async {
            tokio::time::timeout(LONGEST_WAIT * 2, keep(Some((link, queue)), path.clone(), None, outbox, told)).await
        });

        assert!(kept.is_ok(), "the link went on trying after the daemon was refused");
        let after = daemon.join().unwrap();
        assert_eq!(after.map_err(|error| error.kind()), Err(io::ErrorKind::WouldBlock), "the link tried again");
    }
}
