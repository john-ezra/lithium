//! The interface's connection to its daemon.

use nullcode_protocol::{ClientMessage, DaemonMessage, Hello, PROTOCOL_VERSION, Thread, decode, encode};
use opentui::app::{AppProxy, ProxyError};
use std::io;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;

/// A connection to the daemon that has exchanged hellos and received the thread.
pub struct Link {
    thread: Thread,
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

/// The connection to the daemon ended, for the reason given in words for the user. Nothing arrives after it.
pub struct Disconnected(pub String);

impl Link {
    /// Connects to the daemon listening at `path`. The error says, for the user, why there is no connection.
    pub async fn connect(path: &Path) -> io::Result<Self> {
        let stream = UnixStream::connect(path).await.map_err(|error| match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => io::Error::new(
                error.kind(),
                format!("no daemon is listening at {}; start one with nullcoded", path.display()),
            ),
            _ => error,
        })?;
        let (reader, mut writer) = stream.into_split();
        let mut lines = BufReader::new(reader).lines();

        writer.write_all(&encode(&Hello::current())).await?;
        let hello: Hello = decode(&next_line(&mut lines).await?)?;
        if !hello.is_compatible() {
            return Err(io::Error::other(format!(
                "the daemon speaks protocol {}, and this nullcode speaks {PROTOCOL_VERSION}",
                hello.protocol
            )));
        }
        let DaemonMessage::Snapshot { thread } = decode(&next_line(&mut lines).await?)? else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the daemon did not open with the thread"));
        };
        Ok(Self { thread, lines, writer })
    }

    /// Starts carrying messages on the current Tokio runtime and returns the thread the daemon sent. Each later
    /// message from the daemon reaches `proxy` as a [`DaemonMessage`], and a [`Disconnected`] follows the last.
    /// Messages given to the returned sender go to the daemon in order.
    pub fn start(self, proxy: AppProxy) -> (Thread, mpsc::UnboundedSender<ClientMessage>) {
        let (outbox, queue) = mpsc::unbounded_channel();
        tokio::spawn(receive(self.lines, proxy));
        tokio::spawn(transmit(self.writer, queue));
        (self.thread, outbox)
    }
}

async fn next_line(lines: &mut Lines<BufReader<OwnedReadHalf>>) -> io::Result<String> {
    lines
        .next_line()
        .await?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "the daemon closed the connection"))
}

async fn receive(mut lines: Lines<BufReader<OwnedReadHalf>>, proxy: AppProxy) {
    let reason = loop {
        let message = match lines.next_line().await {
            Ok(Some(line)) => match decode::<DaemonMessage>(&line) {
                Ok(message) => message,
                Err(error) => break format!("the daemon sent something unreadable: {error}"),
            },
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
