//! The daemon and its agents, served over a real Unix socket and driven as a client drives them.

mod client;

use client::{Client, SocketPath, temp_folder};
use nullcode_protocol::{
    ClientMessage, DaemonMessage, Hello, Item, ItemId, ItemKind, Thread, ThreadEvent, decode, encode,
};
use nullcoded::{Agent, Agents, LocalSocket, REPLY, TestAgent, Turn, TurnFailed, TurnFuture, serve};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Serves a daemon on the agents below, until the test's runtime ends: `test`, whose test agent waits
/// `piece_delay` before each piece, and `fails` and `panics`, each a [`Flaky`] agent that breaks as it says.
fn start_daemon(path: &Path, piece_delay: Duration) {
    let socket = LocalSocket::bind(path).expect("bind the socket");
    let agents = Agents::new()
        .register("test", move |_| Box::new(TestAgent::new(piece_delay)))
        .register("fails", |folder| Box::new(Flaky::new(Break::Fails, folder)))
        .register("panics", |folder| Box::new(Flaky::new(Break::Panics, folder)));
    tokio::spawn(serve(socket, agents));
}

/// An agent whose first turn starts a reply and then breaks, and whose later turns reply with the folder it was
/// made for.
struct Flaky {
    breaks: Break,
    folder: PathBuf,
    turns: u32,
}

enum Break {
    Fails,
    Panics,
}

impl Flaky {
    fn new(breaks: Break, folder: &Path) -> Self {
        Self { breaks, folder: folder.to_owned(), turns: 0 }
    }
}

impl Agent for Flaky {
    fn name(&self) -> &str {
        "Flaky agent"
    }

    fn run_turn<'a>(&'a mut self, _prompt: &'a str, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            self.turns += 1;
            let reply = turn.start_item(ItemKind::AssistantText, "Working");
            if self.turns == 1 {
                match self.breaks {
                    Break::Fails => return Err(TurnFailed("The model is overloaded.".to_owned())),
                    Break::Panics => panic!("the flaky agent broke"),
                }
            }
            turn.append(&reply, &format!(" in {}", self.folder.display()));
            turn.complete(reply);
            Ok(())
        })
    }
}

fn item(id: u64, kind: ItemKind, text: &str, failed: bool) -> Item {
    Item { id: ItemId(id), kind, text: text.to_owned(), complete: true, failed }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_gets_a_turn_whose_reply_streams_as_appended_pieces() {
    let path = SocketPath::new();
    start_daemon(&path.0, Duration::ZERO);
    let (mut client, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    assert_eq!(thread, Thread::new(thread.id, "Test agent", temp_folder()));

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
async fn a_thread_starts_on_the_agent_named_in_the_folder_given_with_its_links_resolved() {
    let path = SocketPath::new();
    start_daemon(&path.0, Duration::ZERO);
    let folder = std::env::temp_dir().join(format!("nullcoded-folder-test-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("real")).unwrap();
    let _ = std::fs::remove_file(folder.join("link"));
    std::os::unix::fs::symlink(folder.join("real"), folder.join("link")).unwrap();
    let mut client = Client::join(&path.0).await;

    let first = client.start("fails", folder.join("link").to_str().unwrap()).await;
    let second = client.start("test", &temp_folder()).await;
    client.send(ClientMessage::Send { thread: first.id, text: "First".to_owned() }).await;
    client.events_until_turn_completes(first.id).await;
    client.send(ClientMessage::Send { thread: first.id, text: "Second".to_owned() }).await;
    let mut seen = first.clone();
    for event in client.events_until_turn_completes(first.id).await {
        seen.apply(&event);
    }
    let real = std::fs::canonicalize(folder.join("real")).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();

    let real = real.to_str().unwrap();
    assert_eq!(first, Thread::new(first.id, "Flaky agent", real));
    assert_eq!(second, Thread::new(second.id, "Test agent", temp_folder()));
    assert_ne!(first.id, second.id);
    assert_eq!(seen.items.last().unwrap().text, format!("Working in {real}"), "the agent works elsewhere");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_the_daemon_cannot_carry_out_is_refused_and_the_connection_goes_on() {
    let path = SocketPath::new();
    start_daemon(&path.0, Duration::ZERO);
    let file = std::env::temp_dir().join(format!("nullcoded-not-a-folder-{}", std::process::id()));
    std::fs::write(&file, "").unwrap();
    let mut client = Client::join(&path.0).await;

    let mut reasons = Vec::new();
    for (agent, folder) in [
        ("codex", temp_folder()),
        ("test", "relative/path".to_owned()),
        ("test", "/no/such/folder/anywhere".to_owned()),
        ("test", file.to_str().unwrap().to_owned()),
    ] {
        client.send(ClientMessage::Start { agent: agent.to_owned(), folder }).await;
        match client.message().await {
            Some(DaemonMessage::Refused { reason }) => reasons.push(reason),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }
    let started = client.start("test", &temp_folder()).await;
    std::fs::remove_file(&file).unwrap();

    let expected = [
        "no agent named \"codex\"; it has fails, panics, test",
        "is not an absolute path",
        "cannot open the folder /no/such/folder/anywhere",
        "is not a folder",
    ];
    for (reason, expected) in reasons.iter().zip(expected) {
        assert!(reason.contains(expected), "{reason:?} does not say {expected:?}");
    }
    assert_eq!(started, Thread::new(started.id, "Test agent", temp_folder()));
}

/// A turn that ends in failure must not leave the thread working forever, or swallow the messages after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_fails_says_why_and_the_thread_answers_the_next_message() {
    let path = SocketPath::new();
    start_daemon(&path.0, Duration::ZERO);

    let thread = two_turns(&path.0, "fails").await;

    assert_eq!(
        thread.items,
        [
            item(0, ItemKind::UserMessage, "First", false),
            item(1, ItemKind::AssistantText, "Working", true),
            item(2, ItemKind::Failure, "The model is overloaded.", false),
            item(3, ItemKind::UserMessage, "Second", false),
            item(4, ItemKind::AssistantText, &format!("Working in {}", temp_folder()), false),
        ]
    );
    assert!(!thread.turn_running);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_whose_agent_panics_fails_and_the_thread_answers_the_next_message() {
    let path = SocketPath::new();
    start_daemon(&path.0, Duration::ZERO);

    let thread = two_turns(&path.0, "panics").await;

    let kinds: Vec<_> = thread.items.iter().map(|item| (item.kind, item.failed)).collect();
    assert_eq!(
        kinds,
        [
            (ItemKind::UserMessage, false),
            (ItemKind::AssistantText, true),
            (ItemKind::Failure, false),
            (ItemKind::UserMessage, false),
            (ItemKind::AssistantText, false),
        ]
    );
    assert!(thread.items[2].text.contains("the flaky agent broke"), "{:?}", thread.items[2].text);
    assert_eq!(thread.items[4].text, format!("Working in {}", temp_folder()));
    assert!(thread.items.iter().all(|item| item.complete) && !thread.turn_running, "{thread:?}");
}

/// Starts a thread on `agent`, sends it two messages one turn apart, and returns the thread after both.
async fn two_turns(path: &Path, agent: &str) -> Thread {
    let (mut client, mut thread) = Client::with_thread(path, agent, &temp_folder()).await;
    for text in ["First", "Second"] {
        client.send(ClientMessage::Send { thread: thread.id, text: text.to_owned() }).await;
        for event in client.events_until_turn_completes(thread.id).await {
            thread.apply(&event);
        }
    }
    thread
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
    let (_client, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    assert_eq!(thread, Thread::new(thread.id, "Test agent", temp_folder()));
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

    let (_client, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    assert_eq!(thread, Thread::new(thread.id, "Test agent", temp_folder()));
}
