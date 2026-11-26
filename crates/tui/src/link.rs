//! The interface's link to its daemon: a connection, and once the app runs, a new connection each time one drops.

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

/// Where the app hands the daemon its messages: always to the connection it was last told of, by the link's start or a
/// [`Reconnected`]. A message handed to a connection that has ended is dropped, never carried over the next, since the
/// app could not yet know it was for a connection that follows nothing.
#[derive(Clone)]
pub struct Outbox(Arc<Mutex<mpsc::UnboundedSender<ClientMessage>>>);

impl Outbox {
    pub fn send(&self, message: ClientMessage) {
        // A connection that has ended takes nothing, and the app is told that it ended.
        let _ = self.0.lock().unwrap_or_else(PoisonError::into_inner).send(message);
    }

    fn switch_to(&self, connection: mpsc::UnboundedSender<ClientMessage>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = connection;
    }
}

/// Why there is no connection to the daemon, in words for the user.
enum Failed {
    /// Nothing answered as a daemon does, which a daemon starting changes: there is no socket, nothing listens, the
    /// connection closed, or no hello came in time.
    Unanswered(io::Error),
    /// What answered is no daemon this interface may use, and answers the same however often it is asked: it is of
    /// another account, it speaks another protocol, or it is no daemon at all.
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

    async fn connect_as(path: &Path, user: LocalUser, hello_within: Duration) -> Result<Self, Failed> {
        let stream = UnixStream::connect(path).await.map_err(|error| match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => Failed::Unanswered(io::Error::new(
                error.kind(),
                format!("no daemon is listening at {}; start one with nullcoded", path.display()),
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
        let mut lines = BufReader::new(reader).lines();

        let exchange = async {
            writer.write_all(&encode(&Hello::current())).await?;
            next_line(&mut lines).await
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
        let hello: Hello = decode(&line).map_err(|error| Failed::Refused(unreadable(1, error)))?;
        if !hello.is_compatible() {
            return Err(Failed::Refused(io::Error::other(format!(
                "the daemon speaks protocol {}, and this nullcode speaks {PROTOCOL_VERSION}",
                hello.protocol
            ))));
        }
        Ok(Self { lines, received: 1, writer })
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
    /// it back from the daemon at `path`, and then again after each wait, the waits growing to [`LONGEST_WAIT`],
    /// telling the app why each try failed, until one is [`Reconnected`]. A daemon that answers as no daemon this
    /// interface may use is not tried again. A connection that stayed up as long as the longest wait starts the waits
    /// over, so that a daemon that keeps dropping it is tried no more often than the longest wait allows. No timer
    /// runs while the link is up.
    pub fn carry(self, path: PathBuf, proxy: AppProxy) -> Outbox {
        let (connection, queue) = mpsc::unbounded_channel();
        let outbox = Outbox(Arc::new(Mutex::new(connection)));
        tokio::spawn(keep(self, queue, path, outbox.clone(), proxy));
        outbox
    }

    /// Carries messages over the connection until it ends, and says why it ended, or nothing if the app has ended.
    async fn serve(self, mut queue: mpsc::UnboundedReceiver<ClientMessage>, proxy: &AppProxy) -> Option<String> {
        let Self { mut lines, received, mut writer } = self;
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
            reason = receive(&mut lines, received, proxy) => reason,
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
    loop {
        let up = Instant::now();
        let Some(mut reason) = link.serve(queue, &proxy).await else { return };
        waits.dropped_after(up.elapsed());
        link = loop {
            if !tell(&proxy, Disconnected { reason, retrying: true }).await {
                return;
            }
            tokio::time::sleep(waits.take()).await;
            match Link::connect_as(&path, LocalUser::current(), HELLO_WITHIN).await {
                Ok(link) => break link,
                Err(Failed::Unanswered(error)) => reason = error.to_string(),
                Err(Failed::Refused(error)) => {
                    tell(&proxy, Disconnected { reason: error.to_string(), retrying: false }).await;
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
    use std::io::Read;
    use std::os::unix::fs::DirBuilderExt;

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
        let directory = TestDirectory(std::env::temp_dir().join(format!("nullcode-link-test-{}", std::process::id())));
        // Private, so that only who serves the socket can be the reason to refuse.
        std::fs::DirBuilder::new().mode(0o700).create(&directory.0).unwrap();
        let path = directory.0.join("nullcoded.sock");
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
        let directory = TestDirectory(std::env::temp_dir().join(format!("nullcode-hello-test-{}", std::process::id())));
        std::fs::DirBuilder::new().mode(0o700).create(&directory.0).unwrap();
        let path = directory.0.join("nullcoded.sock");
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
}
