//! The interface's connection to its daemon.

use nullcode_protocol::{
    ClientMessage, DaemonMessage, DecodeError, Hello, LocalUser, PROTOCOL_VERSION, Thread, ThreadId, decode, encode,
};
use opentui::app::{AppProxy, ProxyError};
use std::io;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;

/// How long the daemon has to say hello once it accepts the connection, which it does at once.
const HELLO_WITHIN: Duration = Duration::from_secs(5);

/// A connection to the daemon that has exchanged hellos.
pub struct Link {
    lines: Lines<BufReader<OwnedReadHalf>>,
    /// How many lines the daemon has sent, its hello included.
    received: u64,
    writer: OwnedWriteHalf,
}

/// The connection to the daemon ended, for the reason given in words for the user. Nothing arrives after it.
pub struct Disconnected(pub String);

impl Link {
    /// Connects to the daemon listening at `path`, if this user's own account runs it. The error says, for the
    /// user, why there is no connection.
    pub async fn connect(path: &Path) -> io::Result<Self> {
        Self::connect_as(path, LocalUser::current(), HELLO_WITHIN).await
    }

    async fn connect_as(path: &Path, user: LocalUser, hello_within: Duration) -> io::Result<Self> {
        let stream = UnixStream::connect(path).await.map_err(|error| match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => io::Error::new(
                error.kind(),
                format!("no daemon is listening at {}; start one with nullcoded", path.display()),
            ),
            _ => error,
        })?;
        let peer = stream.peer_cred().map_err(|error| {
            io::Error::new(error.kind(), format!("cannot tell who serves the socket at {}: {error}", path.display()))
        })?;
        user.check_peer(peer.uid()).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "the socket at {} is served by another account, so nullcode will not use it: {error}",
                    path.display()
                ),
            )
        })?;
        let (reader, mut writer) = stream.into_split();
        let mut lines = BufReader::new(reader).lines();

        let exchange = async {
            writer.write_all(&encode(&Hello::current())).await?;
            next_line(&mut lines).await
        };
        let line = tokio::time::timeout(hello_within, exchange).await.map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "the program listening at {} did not say hello within {} seconds, as a daemon does at once",
                    path.display(),
                    hello_within.as_secs_f32()
                ),
            )
        })??;
        let hello: Hello = decode(&line).map_err(|error| unreadable(1, error))?;
        if !hello.is_compatible() {
            return Err(io::Error::other(format!(
                "the daemon speaks protocol {}, and this nullcode speaks {PROTOCOL_VERSION}",
                hello.protocol
            )));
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

    /// Starts carrying messages on the current Tokio runtime. Each later message from the daemon reaches `proxy`
    /// as a [`DaemonMessage`], and a [`Disconnected`] follows the last. Messages given to the returned sender go to
    /// the daemon in order.
    pub fn carry(self, proxy: AppProxy) -> mpsc::UnboundedSender<ClientMessage> {
        let (outbox, queue) = mpsc::unbounded_channel();
        tokio::spawn(receive(self.lines, self.received, proxy));
        tokio::spawn(transmit(self.writer, queue));
        outbox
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

async fn receive(mut lines: Lines<BufReader<OwnedReadHalf>>, mut received: u64, proxy: AppProxy) {
    let reason = loop {
        let message = match lines.next_line().await {
            Ok(Some(line)) => {
                received += 1;
                match decode::<DaemonMessage>(&line) {
                    Ok(message) => message,
                    Err(error) => break unreadable(received, error).to_string(),
                }
            }
            Ok(None) => break "the daemon closed the connection".to_owned(),
            Err(error) => break format!("the connection to the daemon failed: {error}"),
        };
        match proxy.send(message) {
            Ok(()) => {}
            Err(ProxyError::Closed) => return,
            // Dropping one message would leave the conversation silently wrong; ending the link says so.
            Err(ProxyError::Full) => break "the interface fell behind the daemon".to_owned(),
        }
    };
    loop {
        match proxy.send(Disconnected(reason.clone())) {
            Ok(()) | Err(ProxyError::Closed) => return,
            Err(ProxyError::Full) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
}

async fn transmit(mut writer: OwnedWriteHalf, mut queue: mpsc::UnboundedReceiver<ClientMessage>) {
    while let Some(message) = queue.recv().await {
        // The receiving side sees the same failure and reports it.
        if writer.write_all(&encode(&message)).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::fs::DirBuilderExt;

    /// A directory of its own for one test, removed when dropped.
    struct TestDirectory(std::path::PathBuf);

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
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

        let refused = link.expect("the interface refused at once").err().map(|error| error.kind());
        assert_eq!(refused, Some(io::ErrorKind::PermissionDenied));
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

        let error = link.expect("the interface gave up in time").err().expect("the interface took the listener");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        assert!(error.to_string().contains("did not say hello within 0.2 seconds"), "{error}");
    }
}
