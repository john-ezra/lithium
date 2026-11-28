//! The interface's link to its daemon: a connection, and once the app runs, a new connection each time one drops. A
//! link may be to another machine's daemon, which the interface's own daemon links it to, over the same connection.

use nullcode_protocol::machines::{MACHINES_VERSION, MachinesAnswer, MachinesHello, MachinesRequest};
use nullcode_protocol::{
    ClientMessage, DaemonMessage, DecodeError, Hello, LocalUser, PROTOCOL_VERSION, Thread, ThreadId, decode, encode,
};
use opentui::app::{AppProxy, ProxyError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;

/// How long the daemon has to say hello once it accepts the connection, which it does at once.
const HELLO_WITHIN: Duration = Duration::from_secs(5);

/// The wait before the second try to bring a dropped link back, the first being at once. Each wait after it is
/// twice the one before, up to [`LONGEST_WAIT`].
const FIRST_WAIT: Duration = Duration::from_millis(250);

/// The longest wait between tries to bring a dropped link back.
pub const LONGEST_WAIT: Duration = Duration::from_secs(4);

/// A connection to the daemon that has exchanged hellos.
pub struct Link {
    lines: Lines<BufReader<OwnedReadHalf>>,
    /// How many lines the daemon has sent, its hello included.
    received: u64,
    writer: OwnedWriteHalf,
    /// The machine whose daemon the connection is linked to, by the name this one knows it by, if it is linked.
    on: Option<String>,
}

/// The link to the daemon is down, for `reason`, in words for the user: its connection ended, or the latest try to
/// bring it back failed. It is tried again if `retrying`, and else it stays down. `unsent` is what the app handed the
/// connection that ended and the link never wrote whole, which the daemon never read, in the order handed, which only
/// the first word of a drop holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disconnected {
    pub reason: String,
    pub retrying: bool,
    pub unsent: Vec<ClientMessage>,
}

/// The link to the daemon is back, on a new connection that follows no thread and not the list. What the app is sent
/// after this comes over it, and what the app hands the outbox after this goes over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reconnected;

/// Where the app hands the daemon its messages: always to the connection it was last told of, by the link's start or a
/// [`Reconnected`]. A message is never carried over to the next connection, since the app could not yet know it was
/// for a connection that follows nothing: one the connection that ended had taken and not written whole comes back
/// in [`Disconnected::unsent`], and one handed after it ended is not taken.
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
    /// connection closed, even partway through a hello, or no hello came in time.
    Unanswered(io::Error),
    /// What answered is no daemon this interface may use, and answers the same however often it is asked: it is of
    /// another account, or the kernel keeps this account from its socket, it speaks another protocol, or its whole
    /// first line is no hello, so it is no daemon of this kind.
    Refused(io::Error),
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
            return Err(Failed::Refused(io::Error::other(format!(
                "the daemon speaks machines protocol {}, and this nullcode speaks {MACHINES_VERSION}",
                hello.machines
            ))));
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
            return Err(Failed::Refused(io::Error::other(format!(
                "the daemon on {on} speaks protocol {}, and this nullcode speaks {PROTOCOL_VERSION}",
                hello.protocol
            ))));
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
                format!("no daemon is listening at {}; start one with nullcoded", path.display()),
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
                    "the socket at {} is served by another account, so nullcode will not use it: {error}",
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
            return Err(Failed::Refused(io::Error::other(format!(
                "the daemon speaks protocol {}, and this nullcode speaks {PROTOCOL_VERSION}",
                hello.protocol
            ))));
        }
        Ok(Self { lines: reader.lines(), received: 1, writer, on: None })
    }

    /// Follows the daemon's thread `thread`, and returns it as it stands. The error says, for the user, why there is
    /// none. It is the first message the link sends, so its answer is the first that comes.
    pub async fn open(&mut self, thread: ThreadId) -> io::Result<Thread> {
        self.writer.write_all(&encode(&ClientMessage::Open { thread })).await?;
        let line = next_line(&mut self.lines).await?;
        self.received += 1;
        match decode(&line).map_err(|error| unreadable(self.received, error))? {
            DaemonMessage::Opened { thread } => Ok(thread),
            DaemonMessage::Refused { reason } => Err(io::Error::other(format!("the daemon refused: {reason}"))),
            _ => Err(io::Error::new(io::ErrorKind::InvalidData, "the daemon did not answer")),
        }
    }

    /// Starts carrying messages on the current Tokio runtime, until the app ends: each later message from the daemon
    /// reaches `proxy` as a [`DaemonMessage`], and each message handed to the returned outbox goes to the daemon, in
    /// order. When the connection ends the app is told it is [`Disconnected`], and the link tries at once to bring
    /// it back from the daemon at `path`, or through it from the same machine's, and then again after each wait, the waits growing to [`LONGEST_WAIT`],
    /// telling the app why each try failed, until one is [`Reconnected`]. A daemon that answers as no daemon this
    /// interface may use, or a machine that does not allow this one, is not tried again. A connection that stayed up as long as the longest wait starts the waits
    /// over, so that a daemon that keeps dropping it is tried no more often than the longest wait allows. No timer
    /// runs while the link is up.
    pub fn carry(self, path: PathBuf, proxy: AppProxy) -> Outbox {
        let (connection, queue) = mpsc::unbounded_channel();
        let outbox = Outbox(Arc::new(Mutex::new(connection)));
        tokio::spawn(keep(self, queue, path, outbox.clone(), proxy));
        outbox
    }

    /// Carries messages over the connection until it ends, and says why it ended and what of `queue` it never wrote
    /// whole, in order, or nothing if the app has ended. Once it has ended, `queue` takes nothing more.
    async fn serve(
        self,
        mut queue: mpsc::UnboundedReceiver<ClientMessage>,
        proxy: &AppProxy,
    ) -> Option<(String, Vec<ClientMessage>)> {
        let Self { mut lines, received, mut writer, .. } = self;
        // Outside what the select below drops, so that the message being written when the connection ends is known.
        let mut writing: Option<ClientMessage> = None;
        let transmit = async {
            while let Some(message) = queue.recv().await {
                let line = encode(writing.insert(message));
                if let Err(error) = writer.write_all(&line).await {
                    return format!("the connection to the daemon failed: {error}");
                }
                writing = None;
            }
            // Only the app's end closes the queue, which the receiving side then finds.
            std::future::pending().await
        };
        let reason = tokio::select! {
            reason = receive(&mut lines, received, proxy) => reason?,
            reason = transmit => reason,
        };
        // The daemon reads a line only once its newline, the last of it written, has come.
        let mut unsent: Vec<ClientMessage> = writing.into_iter().collect();
        queue.close();
        while let Ok(message) = queue.try_recv() {
            unsent.push(message);
        }
        Some((reason, unsent))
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

/// Carries messages over `link`, and over a new connection to the daemon at `path` each time one ends, switching
/// `outbox` to each, until the app ends or a daemon is refused.
async fn keep(
    mut link: Link,
    mut queue: mpsc::UnboundedReceiver<ClientMessage>,
    path: PathBuf,
    outbox: Outbox,
    proxy: AppProxy,
) {
    let mut waits = Waits::new();
    let on = link.on.clone();
    loop {
        let up = Instant::now();
        let Some((mut reason, mut unsent)) = link.serve(queue, &proxy).await else { return };
        waits.dropped_after(up.elapsed());
        link = loop {
            if !tell(&proxy, Disconnected { reason, retrying: true, unsent: std::mem::take(&mut unsent) }).await {
                return;
            }
            tokio::time::sleep(waits.take()).await;
            match Link::reach(&path, on.as_deref(), LocalUser::current(), HELLO_WITHIN).await {
                Ok(link) => break link,
                Err(Failed::Unanswered(error)) => reason = error.to_string(),
                Err(Failed::Refused(error)) => {
                    tell(&proxy, Disconnected { reason: error.to_string(), retrying: false, unsent: Vec::new() }).await;
                    return;
                }
            }
        };
        let connection;
        (connection, queue) = mpsc::unbounded_channel();
        // On the app's thread, in order with what the app is told, so that what it hands the outbox before it learns
        // of the new connection never goes over it.
        let switched = deliver(|| {
            let (outbox, connection) = (outbox.clone(), connection.clone());
            proxy.post(move |_| outbox.switch_to(connection))
        });
        if !switched.await || !tell(&proxy, Reconnected).await {
            return;
        }
    }
}

/// Hands `message` to the app, waiting while its queue is full, and says whether the app is still there to take it.
async fn tell<M: Clone + Send + 'static>(proxy: &AppProxy, message: M) -> bool {
    deliver(|| proxy.send(message.clone())).await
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
async fn receive(lines: &mut Lines<BufReader<OwnedReadHalf>>, mut received: u64, proxy: &AppProxy) -> Option<String> {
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
        match proxy.send(message) {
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
    use nullcode_protocol::{Bytes, NewWorktree, SendId};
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
        let path = directory.socket("nullcoded.sock");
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

    /// A socket the kernel will not let this account connect to is another account's, which no try changes.
    #[test]
    fn a_socket_the_kernel_will_not_let_this_account_reach_is_not_tried_again() {
        use std::os::unix::fs::PermissionsExt;
        let (_directory, path) = socket_place("denied");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

        let link = runtime.block_on(Link::connect_as(&path, LocalUser::current(), HELLO_WITHIN));

        let Err(Failed::Refused(error)) = link else { panic!("a socket denied to this account was to be tried again") };
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        assert!(error.to_string().contains("not this account's to use"), "{error}");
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

        let kept = runtime.block_on(async {
            tokio::time::timeout(LONGEST_WAIT * 2, keep(link, queue, path.clone(), outbox, app.proxy())).await
        });

        assert!(kept.is_ok(), "the link went on trying after the daemon was refused");
        let after = daemon.join().unwrap();
        assert_eq!(after.map_err(|error| error.kind()), Err(io::ErrorKind::WouldBlock), "the link tried again");
    }

    /// When the connection ends, what the link was handed and never wrote whole is told back, so the app can say it
    /// was not sent and send it again: what it wrote none of, and what it wrote only part of, which the daemon never
    /// reads, as a line is a request only once its newline comes, a message's, a start's, or a paste into a terminal's.
    /// What it wrote whole is not, since only the daemon can tell whether it was read.
    #[test]
    fn a_connection_that_ends_tells_back_what_it_was_handed_and_never_wrote_whole() {
        // Each far longer than a socket holds, so that the daemon going away cuts it part way.
        let send_id = || SendId::new().unwrap();
        let cut = [
            ClientMessage::Send {
                thread: ThreadId(1),
                text: "Cut ".repeat(4 << 20),
                send_id: send_id(),
                selection: None,
            },
            ClientMessage::Start {
                agent: None,
                folder: "/cut".repeat(4 << 20),
                worktree: Some(NewWorktree { branch: None }),
                send_id: send_id(),
            },
            ClientMessage::TerminalInput {
                thread: ThreadId(1),
                bytes: Bytes::from(&[b'x'; 16 << 20][..]),
                reply: false,
            },
        ];
        for cut in cut {
            let (_directory, path) = socket_place("unsent");
            let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
            let daemon = std::thread::spawn(move || {
                use std::io::{BufRead, Read, Write};
                let (mut connection, _) = listener.accept().unwrap();
                connection.write_all(&encode(&Hello::current())).unwrap();
                let mut reading = std::io::BufReader::new(connection);
                reading.read_line(&mut String::new()).unwrap();
                reading.read_line(&mut String::new()).unwrap();
                // Of the line after the whole one, a part, and then the daemon goes away.
                reading.read_exact(&mut [0; 1024]).unwrap();
            });
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let link = runtime.block_on(Link::connect_as(&path, LocalUser::current(), HELLO_WITHIN)).ok().unwrap();
            let (connection, queue) = mpsc::unbounded_channel();
            let sent = |text: &str| ClientMessage::Send {
                thread: ThreadId(1),
                text: text.to_owned(),
                send_id: send_id(),
                selection: None,
            };
            let handed = [sent("Whole"), cut, sent("Never begun")];
            for message in &handed {
                connection.send(message.clone()).unwrap();
            }
            let app = opentui::testing::TestApp::new(20, 5);

            let ended = runtime.block_on(link.serve(queue, &app.proxy()));
            daemon.join().unwrap();

            let (_, unsent) = ended.expect("the app is there");
            let begun = |messages: &[ClientMessage]| -> Vec<String> {
                messages.iter().map(|message| encode(message).into_iter().take(48).map(char::from).collect()).collect()
            };
            assert_eq!(begun(&unsent), begun(&handed[1..]), "told back otherwise than the lines not written whole");
            assert!(unsent == handed[1..], "what was told back is not what was handed");
            assert!(connection.send(ClientMessage::List).is_err(), "the connection that ended still takes messages");
        }
    }
}
