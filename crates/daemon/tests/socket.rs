//! The daemon and its test agent, served over a real Unix socket and driven as a client drives them.

use nullcode_protocol::{
    Attachment, ClientMessage, DaemonMessage, Hello, Item, ItemId, ItemKind, Thread, ThreadEvent, ThreadId, decode,
    encode,
};
use nullcoded::{Agent, LocalSocket, REPLY, Store, TestAgent, Turn, TurnFuture, serve};
use std::future::Future;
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

    /// The daemon's state directory, beside the socket.
    fn state(&self) -> PathBuf {
        self.0.parent().unwrap().join("state")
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
    let store = Store::open(&path.parent().unwrap().join("state")).expect("open the state");
    tokio::spawn(serve(socket, store, Box::new(TestAgent::new(piece_delay))));
}

/// A daemon in a runtime of its own, so that ending the run ends everything the daemon started, as the end of its
/// process would.
struct Run {
    runtime: tokio::runtime::Runtime,
    store: Store,
}

impl Run {
    fn start(path: &SocketPath, agent: impl Agent) -> Self {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let store = Store::open(&path.state()).expect("open the state");
        let socket = runtime.block_on(async { LocalSocket::bind(&path.0) }).expect("bind the socket");
        runtime.spawn(serve(socket, store.clone(), Box::new(agent)));
        Self { runtime, store }
    }

    fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.runtime.block_on(future)
    }

    /// Stops the daemon as a signal does: what it held back is written, and the disk has it all.
    fn stop(self) {
        self.store.close();
    }

    /// Ends the daemon as `kill -9` does: what it held back is lost, and only what it had written stays.
    fn kill(self) {}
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
            Item {
                id: ItemId(0),
                kind: ItemKind::UserMessage,
                text: message.to_owned(),
                attachments: Vec::new(),
                complete: true,
            },
            Item {
                id: ItemId(1),
                kind: ItemKind::AssistantText,
                text: REPLY.to_owned(),
                attachments: Vec::new(),
                complete: true,
            },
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

/// Who may connect is the kernel's report of the peer, so a directory others can enter is no reason to refuse.
#[tokio::test(flavor = "multi_thread")]
async fn the_daemon_listens_at_a_socket_in_a_directory_others_can_enter() {
    use std::os::unix::fs::PermissionsExt;
    let path = SocketPath::new();
    let directory = path.0.parent().unwrap();
    std::fs::create_dir(directory).unwrap();
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755)).unwrap();

    start_daemon(&path.0, Duration::ZERO);

    let (_client, thread) = Client::join(&path.0).await;
    assert_eq!(thread, Thread::new(thread.id, "Test agent"));
}

#[test]
fn a_conversation_comes_back_whole_after_the_daemon_stops_and_its_next_items_take_new_ids() {
    let path = SocketPath::new();
    let first = Run::start(&path, TestAgent::new(Duration::ZERO));
    let before = first.block_on(async {
        let (mut client, mut thread) = Client::join(&path.0).await;
        for text in ["One", "Two"] {
            client.send(ClientMessage::Send { thread: thread.id, text: text.to_owned() }).await;
            for event in client.events_until_turn_completes(thread.id).await {
                thread.apply(&event);
            }
        }
        thread
    });
    first.stop();

    let second = Run::start(&path, TestAgent::new(Duration::ZERO));
    let (after, started) = second.block_on(async {
        let (mut client, thread) = Client::join(&path.0).await;
        client.send(ClientMessage::Send { thread: thread.id, text: "Three".to_owned() }).await;
        let events = client.events_until_turn_completes(thread.id).await;
        let started: Vec<ItemId> = events
            .iter()
            .filter_map(|event| match event {
                ThreadEvent::ItemStarted { item, .. } => Some(*item),
                _ => None,
            })
            .collect();
        (thread, started)
    });

    assert_eq!(before.items.len(), 4, "the first run did not hold two exchanges: {before:?}");
    assert_eq!(after, before);
    assert_eq!(started, [ItemId(4), ItemId(5)]);
}

#[test]
fn a_daemon_killed_mid_reply_comes_back_with_the_turn_ended_and_what_it_wrote_kept_and_answers_again() {
    let path = SocketPath::new();
    let first = Run::start(&path, TestAgent::new(Duration::from_millis(40)));
    first.block_on(async {
        let (mut client, thread) = Client::join(&path.0).await;
        client.send(ClientMessage::Send { thread: thread.id, text: "Hi".to_owned() }).await;
        // Well past the first second of the reply, which the daemon writes while the rest streams.
        let mut pieces = 0;
        while pieces < 35 {
            if let Some(DaemonMessage::Event { event: ThreadEvent::TextAppended { .. }, .. }) = client.message().await {
                pieces += 1;
            }
        }
    });
    first.kill();

    let second = Run::start(&path, TestAgent::new(Duration::ZERO));
    let (recovered, answered) = second.block_on(async {
        let (mut client, mut thread) = Client::join(&path.0).await;
        let recovered = thread.clone();
        client.send(ClientMessage::Send { thread: thread.id, text: "Again".to_owned() }).await;
        for event in client.events_until_turn_completes(thread.id).await {
            thread.apply(&event);
        }
        (recovered, thread)
    });

    assert!(!recovered.turn_running, "the cut-off turn is still running: {recovered:?}");
    assert!(recovered.items.iter().all(|item| item.complete), "an item is still open: {recovered:?}");
    let cut = &recovered.items[1].text;
    assert!(!cut.is_empty() && cut.len() < REPLY.len() && REPLY.starts_with(cut.as_str()), "the reply kept: {cut:?}");
    assert_eq!(answered.items.len(), 4);
    assert_eq!(answered.items[3].text, REPLY);
}

#[test]
fn a_thread_file_the_daemon_cannot_read_is_left_as_it_is_and_a_new_thread_is_served() {
    let path = SocketPath::new();
    let threads = path.state().join("threads");
    std::fs::create_dir_all(&threads).unwrap();
    let contents = "{\"format\":\"nullcode-thread\",\"version\":99,\"id\":1,\"agent\":\"Test agent\"}\n";
    std::fs::write(threads.join("1.jsonl"), contents).unwrap();

    let run = Run::start(&path, TestAgent::new(Duration::ZERO));
    let (_client, thread) = run.block_on(Client::join(&path.0));

    assert_eq!(thread, Thread::new(ThreadId(2), "Test agent"));
    assert_eq!(std::fs::read_to_string(threads.join("1.jsonl")).unwrap(), contents);
}

/// An agent that hands each turn the same screenshot, a long output of the turn's own, and a short output.
struct Attaching {
    turns: usize,
}

impl Agent for Attaching {
    fn name(&self) -> &str {
        "Attaching agent"
    }

    fn run_turn<'a>(&'a mut self, _prompt: &'a str, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            self.turns += 1;
            let item = turn.start_item(ItemKind::AssistantText);
            let screenshot: Vec<u8> = (0..50_000u32).map(|n| (n % 251) as u8).collect();
            let output = format!("turn {} output\n", self.turns).repeat(1_000);
            for (media_type, content) in [("image/png", screenshot), ("text/plain", output.into_bytes())] {
                turn.attach(&item, media_type, content).await.expect("keep the content");
            }
            turn.attach(&item, "text/plain", b"exit 0".to_vec()).await.expect("keep the content");
            turn.complete(item);
        })
    }
}

#[test]
fn content_an_agent_hands_over_is_referred_to_from_the_conversation_and_the_same_content_is_one_file() {
    let path = SocketPath::new();
    let first = Run::start(&path, Attaching { turns: 0 });
    let before = first.block_on(async {
        let (mut client, mut thread) = Client::join(&path.0).await;
        for text in ["One", "Two"] {
            client.send(ClientMessage::Send { thread: thread.id, text: text.to_owned() }).await;
            for event in client.events_until_turn_completes(thread.id).await {
                thread.apply(&event);
            }
        }
        thread
    });
    first.stop();
    let second = Run::start(&path, Attaching { turns: 0 });
    let (_client, after) = second.block_on(Client::join(&path.0));

    assert_eq!(after, before);
    let [first_reply, second_reply] = [&after.items[1].attachments, &after.items[3].attachments];
    assert!(matches!(
        &first_reply[..],
        [Attachment::Stored { .. }, Attachment::Stored { .. }, Attachment::Inline { .. }]
    ));
    assert_eq!(first_reply[0], second_reply[0], "the same screenshot is referred to differently");
    assert_ne!(first_reply[1], second_reply[1]);
    let stored = |attachments: &[Attachment]| -> Vec<String> {
        attachments
            .iter()
            .filter_map(|attachment| match attachment {
                Attachment::Stored { sha256, .. } => Some(sha256.to_string()),
                Attachment::Inline { .. } => None,
            })
            .collect()
    };
    let mut expected = [stored(first_reply), stored(second_reply)].concat();
    expected.sort();
    expected.dedup();
    let mut files: Vec<String> = std::fs::read_dir(path.state().join("content"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(files, expected, "not one file for each distinct content");
    assert_eq!(files.len(), 3);
}
