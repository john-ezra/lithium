//! A client of the daemon for tests, driving it over its real socket as the interface does.

#![allow(dead_code, reason = "each test file uses its own part")]

use nullcode_protocol::{ClientMessage, DaemonMessage, Hello, Thread, ThreadEvent, ThreadId, decode, encode};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

/// A socket path in a directory of its own, removed with the directory when dropped.
pub struct SocketPath(pub PathBuf);

impl SocketPath {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let directory = std::env::temp_dir().join(format!(
            "nullcoded-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        Self(directory.join("nullcoded.sock"))
    }
}

impl Drop for SocketPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
    }
}

/// The temporary directory, as the daemon names it once its links are resolved.
pub fn temp_folder() -> String {
    std::fs::canonicalize(std::env::temp_dir()).unwrap().into_os_string().into_string().unwrap()
}

pub struct Client {
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

impl Client {
    pub async fn connect(path: &Path) -> Self {
        let (reader, writer) = UnixStream::connect(path).await.expect("connect").into_split();
        Self { lines: BufReader::new(reader).lines(), writer }
    }

    /// Connects and exchanges hellos.
    pub async fn join(path: &Path) -> Self {
        let mut client = Self::connect(path).await;
        client.write(&encode(&Hello::current())).await;
        assert_eq!(decode::<Hello>(&client.line().await.unwrap()).unwrap(), Hello::current());
        client
    }

    /// Joins and starts a thread on `agent` in `folder`, returning the thread as the daemon started it.
    pub async fn with_thread(path: &Path, agent: &str, folder: &str) -> (Self, Thread) {
        let mut client = Self::join(path).await;
        let thread = client.start(agent, folder).await;
        (client, thread)
    }

    /// Starts a thread on this connection.
    pub async fn start(&mut self, agent: &str, folder: &str) -> Thread {
        self.send(ClientMessage::Start { agent: agent.to_owned(), folder: folder.to_owned() }).await;
        match self.message().await {
            Some(DaemonMessage::Started { thread }) => thread,
            other => panic!("the daemon did not start the thread: {other:?}"),
        }
    }

    pub async fn send(&mut self, message: ClientMessage) {
        self.write(&encode(&message)).await;
    }

    pub async fn write(&mut self, line: &[u8]) {
        self.writer.write_all(line).await.expect("write");
    }

    /// The next line, or `None` once the daemon closes the connection.
    pub async fn line(&mut self) -> Option<String> {
        tokio::time::timeout(Duration::from_secs(5), self.lines.next_line())
            .await
            .expect("the daemon answers within five seconds")
            .expect("read")
    }

    pub async fn message(&mut self) -> Option<DaemonMessage> {
        Some(decode(&self.line().await?).expect("decode"))
    }

    /// The thread's events until its turn completes, the completion included.
    pub async fn events_until_turn_completes(&mut self, thread: ThreadId) -> Vec<ThreadEvent> {
        let mut events = Vec::new();
        while events.last() != Some(&ThreadEvent::TurnCompleted) {
            match self.message().await {
                Some(DaemonMessage::Event { thread: id, event }) if id == thread => events.push(event),
                other => panic!("expected an event of thread {thread:?}, got {other:?}"),
            }
        }
        events
    }
}
