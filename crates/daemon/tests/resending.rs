mod client;

use client::{Client, Run, SocketPath, temp_folder};
use lithium_protocol::{ClientMessage, DaemonMessage, ItemKind, SendId, Thread, ThreadEvent, ThreadId};
use lithiumd::{Agent, Agents, Turn, TurnFuture, TurnStart};
use std::sync::{Arc, Mutex};

type Prompts = Arc<Mutex<Vec<String>>>;

struct Noting {
    given: Prompts,
}

impl Agent for Noting {
    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        if let TurnStart::Message(text) = start {
            self.given.lock().unwrap().push(text.to_owned());
        }
        Box::pin(async move {
            let reply = turn.start_item(ItemKind::AssistantText, "Noted");
            turn.complete(reply);
            Ok(())
        })
    }
}

/// Replies in many pieces, so that the thread's events are still on their way to a client as the client asks something
/// more.
struct Streaming {
    go_on: Option<Arc<tokio::sync::Notify>>,
}

const HELD_AFTER: u32 = 149;

impl Agent for Streaming {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        let go_on = self.go_on.take();
        Box::pin(async move {
            let reply = turn.start_item(ItemKind::AssistantText, "");
            for piece in 0..300 {
                turn.append(&reply, &format!("{piece} "));
                if let (HELD_AFTER, Some(go_on)) = (piece, &go_on) {
                    go_on.notified().await;
                }
            }
            turn.complete(reply);
            Ok(())
        })
    }
}

fn noting(given: &Prompts) -> Agents {
    let given = given.clone();
    Agents::new().register("noting", move |_, _| Box::new(Noting { given: given.clone() }))
}

fn send(thread: ThreadId, text: &str, send_id: SendId) -> ClientMessage {
    ClientMessage::Send {
        steer: None,
        attachments: Vec::new(),
        thread,
        text: text.to_owned(),
        send_id,
        selection: None,
    }
}

fn start(folder: &str, send_id: SendId) -> ClientMessage {
    ClientMessage::Start {
        agent: Some("noting".to_owned()),
        folder: folder.to_owned(),
        worktree: None,
        first: None,
        send_id,
    }
}

fn messages(thread: &Thread) -> Vec<(&str, Option<SendId>)> {
    let spoken = thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage);
    let spoken = spoken.map(|item| (item.text.as_str(), item.send_id));
    spoken.chain(thread.waiting.iter().map(|message| (message.text.as_str(), message.send_id))).collect()
}

/// A connection's messages are taken in the order they came, so once a later one is answered, those before it were
/// taken.
fn answered(send_id: SendId) -> impl Fn(&Thread) -> bool {
    move |thread| thread.running_turn.is_none() && thread.waiting.is_empty() && thread.holds(send_id)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_again_on_another_connection_is_taken_once_and_given_to_the_agent_once() {
    let path = SocketPath::new();
    let given = Prompts::default();
    client::start_daemon(&path, noting(&given));
    let (mut first, mut thread) = Client::with_thread(&path.0, "noting", &temp_folder()).await;
    let mut second = Client::join(&path.0).await;
    second.open(thread.id).await;
    let [once, after, last] = [(); 3].map(|()| SendId::new().unwrap());

    first.send(send(thread.id, "Once", once)).await;
    second.send(send(thread.id, "Once", once)).await;
    first.send(send(thread.id, "After", after)).await;
    first.follow_until(&mut thread, answered(after)).await;
    second.send(send(thread.id, "Once", once)).await;
    second.send(send(thread.id, "Last", last)).await;
    first.follow_until(&mut thread, answered(last)).await;
    let reopened = Client::join(&path.0).await.open(thread.id).await;

    assert_eq!(*given.lock().unwrap(), ["Once", "After", "Last"], "the agent was given a message twice");
    assert_eq!(messages(&thread), [("Once", Some(once)), ("After", Some(after)), ("Last", Some(last))]);
    assert_eq!(reopened, thread);
}

#[test]
fn a_message_taken_before_the_daemon_restarts_is_taken_once_after_it() {
    let path = SocketPath::new();
    let given = Prompts::default();
    let [replied, waited, last] = [(); 3].map(|()| SendId::new().unwrap());
    let daemon = Run::start(&path, noting(&given));
    let id = daemon.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "noting", &temp_folder()).await;
        client.send(send(thread.id, "Replied", replied)).await;
        client.follow_until(&mut thread, answered(replied)).await;
        thread.id
    });
    daemon.stop();
    // A thread that is not served takes no message, so its file is written by hand, as a daemon stopped as the message
    // came would leave it.
    let file = path.state().join("threads").join(format!("{}.jsonl", id.0));
    let waiting = lithium_protocol::ThreadEvent::MessageWaiting {
        item: lithium_protocol::ItemId(2),
        text: "Waited".to_owned(),
        send_id: Some(waited),
        selection: None,
        attachments: Vec::new(),
        held: false,
        unattended: false,
    };
    let mut lines = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
    std::io::Write::write_all(&mut lines, &lithium_protocol::encode(&waiting)).unwrap();
    drop(lines);

    let daemon = Run::start(&path, noting(&given));
    let thread = daemon.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(id).await;
        client.send(send(id, "Replied", replied)).await;
        client.send(send(id, "Waited", waited)).await;
        client.send(send(id, "Last", last)).await;
        client.follow_until(&mut thread, answered(last)).await;
        thread
    });
    daemon.stop();

    assert_eq!(*given.lock().unwrap(), ["Replied", "Waited", "Last"], "a message was given twice");
    let sent = [("Replied", Some(replied)), ("Waited", Some(waited)), ("Last", Some(last))];
    assert_eq!(messages(&thread), sent);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeat_whose_text_differs_changes_nothing_and_an_identifier_names_a_message_only_in_its_thread() {
    let path = SocketPath::new();
    let given = Prompts::default();
    client::start_daemon(&path, noting(&given));
    let (mut client, mut one) = Client::with_thread(&path.0, "noting", &temp_folder()).await;
    let mut other = client.start("noting", &temp_folder()).await;
    let [reused, last] = [(); 2].map(|()| SendId::new().unwrap());

    client.send(send(one.id, "First", reused)).await;
    client.send(send(one.id, "Otherwise", reused)).await;
    client.send(send(one.id, "Last", last)).await;
    client.follow_until(&mut one, answered(last)).await;
    client.send(send(other.id, "Elsewhere", reused)).await;
    client.follow_until(&mut other, answered(reused)).await;

    assert_eq!(messages(&one), [("First", Some(reused)), ("Last", Some(last))]);
    assert_eq!(messages(&other), [("Elsewhere", Some(reused))]);
    assert_eq!(*given.lock().unwrap(), ["First", "Last", "Elsewhere"]);
}

#[test]
fn a_thread_kept_before_identifiers_opens_and_takes_messages_as_any_thread_does() {
    let path = SocketPath::new();
    let given = Prompts::default();
    let threads = path.state().join("threads");
    std::fs::create_dir_all(&threads).unwrap();
    let folder = temp_folder();
    let lines = [
        format!(
            "{{\"format\":\"lithium-thread\",\"version\":{},\"id\":1,\"agent\":\"noting\",\"folder\":{folder:?}}}",
            lithiumd::THREAD_VERSION
        ),
        r#"{"type":"message_waiting","item":0,"text":"Before"}"#.to_owned(),
        r#"{"type":"turn_started","message":0}"#.to_owned(),
        r#"{"type":"turn_completed"}"#.to_owned(),
    ];
    std::fs::write(threads.join("1.jsonl"), lines.map(|line| line + "\n").concat()).unwrap();
    let after = SendId::new().unwrap();

    let daemon = Run::start(&path, noting(&given));
    let thread = daemon.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(ThreadId(1)).await;
        client.send(send(ThreadId(1), "After", after)).await;
        client.follow_until(&mut thread, answered(after)).await;
        thread
    });
    daemon.stop();

    assert_eq!(messages(&thread), [("Before", None), ("After", Some(after))]);
    assert_eq!(*given.lock().unwrap(), ["After"]);
}

async fn opened(client: &mut Client) -> Result<Thread, String> {
    match client.message().await {
        Some(DaemonMessage::Opened { thread }) => Ok(thread),
        Some(DaemonMessage::Refused { reason }) => Err(reason),
        other => panic!("the daemon did not answer the start: {other:?}"),
    }
}

/// A start sent again while the first is still being made is tested in the daemon's own tests, which can hold the first
/// inside its making.
#[test]
fn a_start_sent_again_is_answered_with_the_thread_it_started_and_starts_nothing_more() {
    let path = SocketPath::new();
    let given = Prompts::default();
    let (started, other) = (SendId::new().unwrap(), SendId::new().unwrap());
    let folder = temp_folder();
    let daemon = Run::start(&path, noting(&given));
    let (first, again, another) = daemon.block_on(async {
        let mut client = Client::join(&path.0).await;
        client.send(start(&folder, started)).await;
        let first = opened(&mut client).await.unwrap();
        let mut repeating = Client::join(&path.0).await;
        repeating.send(start(&folder, started)).await;
        let again = opened(&mut repeating).await.unwrap();
        repeating.send(start(&folder, other)).await;
        let another = opened(&mut repeating).await.unwrap();
        (first, again.id, another.id)
    });
    daemon.stop();
    let daemon = Run::start(&path, noting(&given));
    let (after_restart, listed) = daemon.block_on(async {
        let mut client = Client::join(&path.0).await;
        client.send(start(&folder, started)).await;
        let after_restart = opened(&mut client).await.unwrap();
        let mut lister = Client::join(&path.0).await;
        (after_restart, lister.list().await.iter().map(|thread| thread.id).collect::<Vec<_>>())
    });
    daemon.stop();

    assert_eq!(first.started_by, Some(started), "the thread does not carry the identifier of the start that made it");
    assert_eq!((again, after_restart.id), (first.id, first.id), "a start sent again started another thread");
    assert_eq!(after_restart.started_by, Some(started));
    assert_ne!(another, first.id);
    assert_eq!(listed, [first.id, another]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_refused_or_whose_thread_was_deleted_is_carried_out_afresh_when_sent_again() {
    let path = SocketPath::new();
    let given = Prompts::default();
    client::start_daemon(&path, noting(&given));
    let later = path.0.parent().unwrap().join("later");
    let later = later.to_str().unwrap().to_owned();
    let send_id = SendId::new().unwrap();
    let mut client = Client::join(&path.0).await;

    client.send(start(&later, send_id)).await;
    let refused = opened(&mut client).await;
    std::fs::create_dir(&later).unwrap();
    client.send(start(&later, send_id)).await;
    let started = opened(&mut client).await;
    let mut other = Client::join(&path.0).await;
    other.send(ClientMessage::Delete { thread: started.as_ref().unwrap().id, remove_worktree: false }).await;
    assert!(matches!(other.message().await, Some(DaemonMessage::Deleted { .. })));
    other.send(start(&later, send_id)).await;
    let after_deleting = opened(&mut other).await;

    assert!(refused.is_err(), "a start in a folder not there was carried out: {refused:?}");
    let (started, after_deleting) = (started.unwrap().id, after_deleting.unwrap().id);
    assert_ne!(started, after_deleting, "a deleted thread was opened again by its start");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_sent_again_on_the_connection_that_follows_its_thread_is_answered_as_the_first_was() {
    let path = SocketPath::new();
    let go_on = Arc::new(tokio::sync::Notify::new());
    let gate = go_on.clone();
    let agents = Agents::new().register("streaming", move |_, _| Box::new(Streaming { go_on: Some(gate.clone()) }));
    client::start_daemon(&path, agents);
    let mut client = Client::join(&path.0).await;
    let (started, last, folder) = (SendId::new().unwrap(), SendId::new().unwrap(), temp_folder());
    let start = ClientMessage::Start {
        agent: Some("streaming".to_owned()),
        folder: folder.clone(),
        worktree: None,
        first: None,
        send_id: started,
    };

    client.send(start.clone()).await;
    let first = opened(&mut client).await.unwrap();
    client.send(send(first.id, "Stream", SendId::new().unwrap())).await;
    let held = format!("{HELD_AFTER} ");
    let replied = |thread: &Thread| thread.items.last().map(|item| item.text.clone()).unwrap_or_default();
    let mut sofar = first.clone();
    while !replied(&sofar).ends_with(&held) {
        match client.message().await {
            Some(DaemonMessage::Event { event, .. }) => sofar.apply(&event),
            Some(DaemonMessage::Snapshot { thread }) => sofar = thread,
            other => panic!("the reply never came as far as the agent holds it: {other:?}"),
        }
    }
    client.send(start).await;
    // The agent holds its reply, so nothing of the thread comes before the answer.
    let mut copy = match client.message().await {
        Some(DaemonMessage::Opened { thread }) => thread,
        other => panic!("the start sent again was not answered as the first was: {other:?}"),
    };
    go_on.notify_one();
    let reply = replied(&copy);
    client.send(send(first.id, "Last", last)).await;
    let mut waited = 0;
    while !answered(last)(&copy) {
        match client.message().await {
            Some(DaemonMessage::Event { event, .. }) => {
                let waits = matches!(&event, ThreadEvent::MessageWaiting { send_id: Some(id), .. } if *id == last);
                waited += usize::from(waits);
                copy.apply(&event);
            }
            Some(DaemonMessage::Snapshot { thread }) => copy = thread,
            other => panic!("the daemon sent something other than the thread: {other:?}"),
        }
    }
    let reopened = Client::join(&path.0).await.open(first.id).await;

    assert_eq!(copy.id, first.id, "the start sent again was answered with another thread");
    assert!(reply.ends_with(&held), "the start sent again was not answered between two pieces of the reply: {reply:?}");
    assert_eq!(waited, 1, "the thread's events came more than once after the start was sent again");
    assert_eq!(copy, reopened, "the copy taken from the answer and what followed it is not the daemon's thread");
}
