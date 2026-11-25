//! The daemon and its test agent, served over a real Unix socket and driven as a client drives them.

use nullcode_protocol::{
    ClientMessage, DaemonMessage, Hello, Item, ItemId, ItemKind, Thread, ThreadEvent, ThreadId, decode, encode,
};
use nullcoded::{LocalSocket, REPLY, TestAgent, serve};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

/// A socket path in a directory of its own, removed with the directory when dropped.
struct SocketPath(PathBuf);

impl SocketPath {
    fn new() -> Self {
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

/// Serves a daemon whose test agent waits `piece_delay` before each piece, until the test's runtime ends.
fn start_daemon(path: &Path, piece_delay: Duration) {
    let socket = LocalSocket::bind(path).expect("bind the socket");
    tokio::spawn(serve(socket, Box::new(TestAgent::new(piece_delay))));
}

struct Client {
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

impl Client {
    async fn connect(path: &Path) -> Self {
        let (reader, writer) = UnixStream::connect(path).await.expect("connect").into_split();
        Self { lines: BufReader::new(reader).lines(), writer }
    }

    /// Exchanges hellos and returns the thread the daemon opens with.
    async fn join(path: &Path) -> (Self, Thread) {
        let mut client = Self::connect(path).await;
        client.write(&encode(&Hello::current())).await;
        assert_eq!(decode::<Hello>(&client.line().await.unwrap()).unwrap(), Hello::current());
        let Some(DaemonMessage::Snapshot { thread }) = client.message().await else {
            panic!("the daemon did not open with a snapshot");
        };
        (client, thread)
    }

    async fn send(&mut self, message: ClientMessage) {
        self.write(&encode(&message)).await;
    }

    async fn write(&mut self, line: &[u8]) {
        self.writer.write_all(line).await.expect("write");
    }

    /// The next line, or `None` once the daemon closes the connection.
    async fn line(&mut self) -> Option<String> {
        tokio::time::timeout(Duration::from_secs(5), self.lines.next_line())
            .await
            .expect("the daemon answers within five seconds")
            .expect("read")
    }

    async fn message(&mut self) -> Option<DaemonMessage> {
        Some(decode(&self.line().await?).expect("decode"))
    }

    /// The thread's events until its turn completes, the completion included.
    async fn events_until_turn_completes(&mut self, thread: ThreadId) -> Vec<ThreadEvent> {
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

/// The thread after one exchange: the user's message, and the test agent's reply in full.
fn after_one_exchange(thread: &Thread, message: &str) -> Thread {
    Thread {
        id: thread.id,
        agent: "Test agent".to_owned(),
        items: vec![
            Item { id: ItemId(0), kind: ItemKind::UserMessage, text: message.to_owned(), complete: true },
            Item { id: ItemId(1), kind: ItemKind::AssistantText, text: REPLY.to_owned(), complete: true },
        ],
        turn_running: false,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_gets_a_turn_whose_reply_streams_as_appended_pieces() {
    let path = SocketPath::new();
    start_daemon(&path.0, Duration::ZERO);
    let (mut client, thread) = Client::join(&path.0).await;
    assert_eq!(thread, Thread::new(thread.id, "Test agent"));

    client.send(ClientMessage::Send { thread: thread.id, text: "Hi there".to_owned() }).await;
    let events = client.events_until_turn_completes(thread.id).await;

    let [first, user_started, user_completed, reply_started, pieces @ .., reply_completed, last] = &events[..] else {
        panic!("too few events: {events:?}");
    };
    assert_eq!(
        [first, user_started, user_completed, reply_started, reply_completed, last],
        [
            &ThreadEvent::TurnStarted,
            &ThreadEvent::ItemStarted { item: ItemId(0), kind: ItemKind::UserMessage, text: "Hi there".to_owned() },
            &ThreadEvent::ItemCompleted { item: ItemId(0) },
            &ThreadEvent::ItemStarted { item: ItemId(1), kind: ItemKind::AssistantText, text: String::new() },
            &ThreadEvent::ItemCompleted { item: ItemId(1) },
            &ThreadEvent::TurnCompleted,
        ]
    );
    let appended: Vec<&str> = pieces
        .iter()
        .map(|event| match event {
            ThreadEvent::TextAppended { item: ItemId(1), text } => text.as_str(),
            other => panic!("expected text appended to the reply, got {other:?}"),
        })
        .collect();
    assert!(appended.len() > 1, "the reply arrived in one piece");
    assert_eq!(appended.concat(), REPLY);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_joins_mid_reply_ends_with_the_whole_conversation() {
    let path = SocketPath::new();
    start_daemon(&path.0, Duration::from_millis(10));
    let (mut first, thread) = Client::join(&path.0).await;
    first.send(ClientMessage::Send { thread: thread.id, text: "Hi there".to_owned() }).await;
    // Wait for the first piece of the reply.
    loop {
        if let Some(DaemonMessage::Event { event: ThreadEvent::TextAppended { .. }, .. }) = first.message().await {
            break;
        }
    }

    let (mut late, mut seen) = Client::join(&path.0).await;
    assert!(seen.turn_running && !seen.items[1].complete, "the late client joined after the reply: {seen:?}");
    for event in late.events_until_turn_completes(thread.id).await {
        seen.apply(&event);
    }

    assert_eq!(seen, after_one_exchange(&thread, "Hi there"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_of_another_protocol_gets_the_daemons_hello_and_nothing_more() {
    let path = SocketPath::new();
    start_daemon(&path.0, Duration::ZERO);
    let mut client = Client::connect(&path.0).await;

    client.write(&encode(&Hello { protocol: Hello::current().protocol + 1 })).await;

    assert_eq!(decode::<Hello>(&client.line().await.unwrap()).unwrap(), Hello::current());
    assert_eq!(client.line().await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_daemon_cannot_take_the_socket_of_a_running_one() {
    let path = SocketPath::new();
    start_daemon(&path.0, Duration::ZERO);

    let second = LocalSocket::bind(&path.0);

    assert_eq!(second.err().map(|error| error.kind()), Some(io::ErrorKind::AddrInUse));
    let (_client, thread) = Client::join(&path.0).await;
    assert_eq!(thread, Thread::new(thread.id, "Test agent"));
}

/// Another account could read and replace what a daemon puts in a directory it can enter.
#[tokio::test(flavor = "multi_thread")]
async fn the_daemon_refuses_a_socket_directory_others_can_enter() {
    use std::os::unix::fs::PermissionsExt;
    let path = SocketPath::new();
    let directory = path.0.parent().unwrap();
    std::fs::create_dir(directory).unwrap();
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755)).unwrap();

    let socket = LocalSocket::bind(&path.0);

    assert_eq!(socket.err().map(|error| error.kind()), Some(io::ErrorKind::PermissionDenied));
    assert!(!path.0.exists(), "the daemon listened anyway");
}
