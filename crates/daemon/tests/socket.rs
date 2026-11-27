//! The daemon and its agents, served over a real Unix socket and driven as a client drives them.

mod client;

use ItemState::{Complete, Failed};
use client::{Client, Run, SocketPath, start_daemon, temp_folder};
use nullcode_protocol::{
    Answer, Attachment, Choice, ClientMessage, DaemonMessage, Hello, Item, ItemId, ItemKind, ItemState, Limits,
    Question, Reply, Request, SendId, Setting, Settings, Thread, ThreadEvent, ThreadId, ThreadState, ThreadSummary,
    decode, encode,
};
use nullcoded::{
    Agent, Agents, FromUser, LocalSocket, REPLY, Start, TestAgent, Turn, TurnFailed, TurnFuture, WakeFuture,
};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

/// The agents most tests serve: `test`, whose test agent waits `piece_delay` before each piece; `fails` and
/// `panics`, each a [`Flaky`] agent that breaks as it says; and `asks` and `asks and leaves`, [`Asking`] agents
/// that wait for the answer and that do not.
fn agents(piece_delay: Duration) -> Agents {
    Agents::new()
        .register("test", move |_, _| Box::new(TestAgent::new(piece_delay)))
        .register("asks", |_, _| Box::new(Asking { waits: true }))
        .register("asks and leaves", |_, _| Box::new(Asking { waits: false }))
        .register("asks and holds on", |_, _| Box::new(HoldingOn))
        .register("fails", |folder, _| Box::new(Flaky::new(Break::Fails, folder)))
        .register("panics", |folder, _| Box::new(Flaky::new(Break::Panics, folder)))
        .register("panics at once", |folder, _| Box::new(Flaky::new(Break::PanicsAtOnce, folder)))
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
    /// In the call that starts the turn, before there is a future to poll.
    PanicsAtOnce,
}

impl Flaky {
    fn new(breaks: Break, folder: &Path) -> Self {
        Self { breaks, folder: folder.to_owned(), turns: 0 }
    }
}

impl Agent for Flaky {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        if self.turns == 0 && matches!(self.breaks, Break::PanicsAtOnce) {
            self.turns += 1;
            panic!("the flaky agent broke at once");
        }
        Box::pin(async move {
            self.turns += 1;
            let reply = turn.start_item(ItemKind::AssistantText, "Working");
            if self.turns == 1 {
                match self.breaks {
                    Break::Fails => return Err(TurnFailed("The model is overloaded.".to_owned())),
                    Break::Panics => panic!("the flaky agent broke"),
                    Break::PanicsAtOnce => unreachable!("it broke before"),
                }
            }
            turn.append(&reply, &format!(" in {}", self.folder.display()));
            turn.complete(reply);
            Ok(())
        })
    }
}

/// An agent that asks to write a file in each turn, to be allowed only deliberately, and, if it `waits`, replies with the answer it was given, or
/// stops where it is when interrupted; if it does not, it ends the turn at once.
struct Asking {
    waits: bool,
}

impl Agent for Asking {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let request = turn.ask("Write notes.txt", None, true, None).await;
            if !self.waits {
                return Ok(());
            }
            let answer = loop {
                match turn.from_user().await {
                    FromUser::Answer { request: answered, answer } if answered == request.id() => break answer,
                    FromUser::Answer { .. } | FromUser::Reply { .. } => {}
                    FromUser::Interrupt => return Ok(()),
                }
            };
            let reply = turn.start_item(ItemKind::AssistantText, &format!("{answer:?}"));
            turn.complete(reply);
            Ok(())
        })
    }
}

/// An agent that asks to write a file and holds on for the answer even when interrupted, asking once more then,
/// and replies with the answer if one comes.
struct HoldingOn;

impl Agent for HoldingOn {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let mut asked = vec![turn.ask("Write notes.txt", None, false, None).await];
            loop {
                match turn.from_user().await {
                    FromUser::Answer { answer, .. } => {
                        let reply = turn.start_item(ItemKind::AssistantText, &format!("{answer:?}"));
                        turn.complete(reply);
                        return Ok(());
                    }
                    FromUser::Interrupt => asked.push(turn.ask("Write more.txt", None, false, None).await),
                    FromUser::Reply { .. } => {}
                }
            }
        })
    }
}

/// The items as kinds, texts, states, and answers.
fn answered(thread: &Thread) -> Vec<(ItemKind, &str, ItemState, Option<Answer>)> {
    thread
        .items
        .iter()
        .map(|item| (item.kind, item.text.as_str(), item.state, item.request.and_then(|request| request.answer)))
        .collect()
}

/// The open permission request of `thread`'s, if it has one.
fn pending(thread: &Thread) -> Option<ItemId> {
    let request = |item: &&Item| item.kind == ItemKind::PermissionRequest && item.state == ItemState::Open;
    thread.items.iter().find(request).map(|item| item.id)
}

/// A request waits on the user, who may be at any client, so it is part of the thread like any item: every client
/// sees it, one that opens the thread later sees it still pending, and the answer reaches the agent and them all.
#[tokio::test(flavor = "multi_thread")]
async fn a_permission_request_is_seen_by_every_client_and_the_answer_reaches_the_agent_and_every_client() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let (mut first, mut thread) = Client::with_thread(&path.0, "asks", &temp_folder()).await;
    first
        .send(ClientMessage::Send { thread: thread.id, text: "Take notes".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    first.follow_until(&mut thread, |thread| pending(thread).is_some()).await;

    let mut late = Client::join(&path.0).await;
    let opened_late = late.open(thread.id).await;
    let mut seen_late = opened_late.clone();
    let request = pending(&thread).unwrap();
    late.send(ClientMessage::Answer { thread: thread.id, item: request, answer: Answer::Deny }).await;
    first.settle(&mut thread).await;
    late.settle(&mut seen_late).await;

    assert_eq!(answered(&opened_late)[1..], [(ItemKind::PermissionRequest, "Write notes.txt", ItemState::Open, None)]);
    assert_eq!(opened_late.items[1].request, Some(Request { call: None, deliberate: true, answer: None }));
    assert_eq!(
        answered(&thread),
        [
            (ItemKind::UserMessage, "Take notes", Complete, None),
            (ItemKind::PermissionRequest, "Write notes.txt", Complete, Some(Answer::Deny)),
            (ItemKind::AssistantText, "Deny", Complete, None),
        ]
    );
    assert_eq!(seen_late, thread, "the clients do not agree");
}

/// A request whose turn is interrupted can no longer be answered, so it ends unanswered, and an answer that comes
/// after that, from a client that had not yet heard, answers nothing: not it, nor the next turn's request.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_pending_when_its_turn_is_interrupted_ends_unanswered_and_a_late_answer_changes_nothing() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let (mut client, mut thread) = Client::with_thread(&path.0, "asks", &temp_folder()).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "Take notes".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| pending(thread).is_some()).await;
    let first = pending(&thread).unwrap();

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    client.send(ClientMessage::Answer { thread: thread.id, item: first, answer: Answer::Allow }).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "Again".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| pending(thread).is_some_and(|request| request != first)).await;
    let second = pending(&thread).unwrap();
    client.send(ClientMessage::Answer { thread: thread.id, item: first, answer: Answer::Allow }).await;
    client.send(ClientMessage::Answer { thread: thread.id, item: second, answer: Answer::Deny }).await;
    client.settle(&mut thread).await;

    assert_eq!(
        answered(&thread),
        [
            (ItemKind::UserMessage, "Take notes", Complete, None),
            (ItemKind::PermissionRequest, "Write notes.txt", Failed, None),
            (ItemKind::Interruption, "You interrupted this turn.", Complete, None),
            (ItemKind::UserMessage, "Again", Complete, None),
            (ItemKind::PermissionRequest, "Write notes.txt", Complete, Some(Answer::Deny)),
            (ItemKind::AssistantText, "Deny", Complete, None),
        ]
    );
}

/// Once the user interrupts, nothing they answer can reach the agent, so the requests open then end unanswered at
/// once, as does any the agent asks after, and an answer sent while the agent takes its time to stop is no answer.
#[tokio::test(flavor = "multi_thread")]
async fn requests_end_unanswered_as_the_user_interrupts_and_no_answer_reaches_the_agent_after() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let (mut client, mut thread) = Client::with_thread(&path.0, "asks and holds on", &temp_folder()).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "Take notes".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| pending(thread).is_some()).await;

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    let requests = |thread: &Thread| -> Vec<ItemId> {
        thread.items.iter().filter(|item| item.kind == ItemKind::PermissionRequest).map(|item| item.id).collect()
    };
    client.follow_until(&mut thread, |thread| requests(thread).len() == 2).await;
    for request in requests(&thread) {
        client.send(ClientMessage::Answer { thread: thread.id, item: request, answer: Answer::Allow }).await;
    }
    client.settle(&mut thread).await;

    let kinds: Vec<_> = answered(&thread).into_iter().map(|(kind, _, state, answer)| (kind, state, answer)).collect();
    assert_eq!(
        kinds,
        [
            (ItemKind::UserMessage, Complete, None),
            (ItemKind::PermissionRequest, Failed, None),
            (ItemKind::PermissionRequest, Failed, None),
            (ItemKind::Interruption, Complete, None),
        ]
    );
}

/// A request no one answered is not complete, however its turn ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_still_open_when_its_turn_completes_ends_unanswered() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let (mut client, mut thread) = Client::with_thread(&path.0, "asks and leaves", &temp_folder()).await;

    client.exchange(&mut thread, "Take notes").await;

    assert_eq!(answered(&thread)[1..], [(ItemKind::PermissionRequest, "Write notes.txt", Failed, None)]);
}

/// Only a request takes an answer; any other item a client names as one is left as it was.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_to_an_item_that_is_not_a_request_changes_nothing() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::from_millis(5)));
    let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "Hi".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.len() == 2).await;

    client.send(ClientMessage::Answer { thread: thread.id, item: ItemId(1), answer: Answer::Allow }).await;
    client.settle(&mut thread).await;

    assert_eq!(answered(&thread)[1..], [(ItemKind::AssistantText, REPLY, Complete, None)]);
}

/// A daemon that stops while a request waits can no longer pass its answer on, so the request comes back
/// unanswered, with the turn it was in.
#[test]
fn a_request_pending_when_the_daemon_stops_comes_back_unanswered() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents(Duration::ZERO));
    let id = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "asks", &temp_folder()).await;
        client
            .send(ClientMessage::Send {
                thread: thread.id,
                text: "Take notes".to_owned(),
                send_id: SendId::new().unwrap(),
            })
            .await;
        client.follow_until(&mut thread, |thread| pending(thread).is_some()).await;
        thread.id
    });
    first.stop();

    let second = Run::start(&path, agents(Duration::ZERO));
    let thread = second.block_on(async { Client::join(&path.0).await.open(id).await });

    let kinds: Vec<_> = answered(&thread).into_iter().map(|(kind, _, state, answer)| (kind, state, answer)).collect();
    assert_eq!(
        kinds,
        [
            (ItemKind::UserMessage, Complete, None),
            (ItemKind::PermissionRequest, Failed, None),
            (ItemKind::Failure, Complete, None),
        ]
    );
}

fn item(id: u64, kind: ItemKind, text: &str, state: ItemState) -> Item {
    let text = text.to_owned();
    Item { id: ItemId(id), kind, text, attachments: Vec::new(), state, request: None, questions: None, send_id: None }
}

/// A thread just started on `agent`, none of whose agents here has a source for the account's limits.
fn fresh(id: ThreadId, started_by: Option<SendId>, agent: &str, folder: impl Into<String>) -> Thread {
    Thread { started_by, limits: Limits::NoSource, ..Thread::new(id, agent, folder) }
}

/// What the test agent's program says it runs on, which it starts on as a thread's first message reaches it.
fn first_settings() -> Settings {
    Settings { model: Setting::new("first".to_owned()), mode: Setting::new("asks first".to_owned()) }
}

/// The user's message `text`, in the conversation, which its client named `send_id`.
fn said(id: u64, text: &str, send_id: SendId) -> Item {
    Item { send_id: Some(send_id), ..item(id, ItemKind::UserMessage, text, Complete) }
}

/// `items` without what their messages were named by, which a test that sent them by [`Client::exchange`] does not
/// know.
fn unnamed(items: &[Item]) -> Vec<Item> {
    items.iter().map(|item| Item { send_id: None, ..item.clone() }).collect()
}

/// The thread after one exchange: the user's message, named `send_id`, and the test agent's reply in full, from
/// the program it started for the message.
fn after_one_exchange(thread: &Thread, message: &str, send_id: SendId) -> Thread {
    Thread {
        items: vec![said(0, message, send_id), item(1, ItemKind::AssistantText, REPLY, Complete)],
        running_turn: None,
        settings: first_settings(),
        ..thread.clone()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_gets_a_turn_whose_reply_streams_as_appended_pieces() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let (mut client, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    assert_eq!(thread, fresh(thread.id, thread.started_by, "test", temp_folder()));
    let send_id = SendId::new().unwrap();

    client.send(ClientMessage::Send { thread: thread.id, text: "Hi there".to_owned(), send_id }).await;
    let events = client.events_until_turn_completes(thread.id).await;

    let [waiting, started_on, first, reply_started, pieces @ .., reply_completed, last] = &events[..] else {
        panic!("too few events: {events:?}");
    };
    assert_eq!(
        [waiting, started_on, first, reply_started, reply_completed, last],
        [
            &ThreadEvent::MessageWaiting { item: ItemId(0), text: "Hi there".to_owned(), send_id: Some(send_id) },
            &ThreadEvent::SettingsChanged { settings: first_settings() },
            &ThreadEvent::TurnStarted { message: ItemId(0) },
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

/// With a real agent a message can wait minutes behind the turn before it, so it is part of the thread from the
/// moment it is sent, and every client sees it waiting; it joins the conversation below the whole of the turn
/// before it.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_while_a_turn_runs_waits_in_view_of_every_client_and_then_follows_that_turn() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::from_millis(10)));
    let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client
        .follow_until(&mut thread, |thread| {
            thread.items.iter().any(|item| !item.text.is_empty() && item.kind == ItemKind::AssistantText)
        })
        .await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "Second".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| !thread.waiting.is_empty()).await;
    let late = Client::join(&path.0).await.open(thread.id).await;
    client.settle(&mut thread).await;

    let waiting: Vec<&str> = late.waiting.iter().map(|message| message.text.as_str()).collect();
    assert_eq!((waiting, late.running_turn), (vec!["Second"], Some(ItemId(0))), "{late:#?}");
    assert!(!late.items.iter().any(|item| item.text == "Second"), "it is in the conversation already: {late:#?}");
    let conversation: Vec<_> = thread.items.iter().map(|item| (item.kind, item.text.as_str(), item.state)).collect();
    assert_eq!(
        conversation,
        [
            (ItemKind::UserMessage, "First", Complete),
            (ItemKind::AssistantText, REPLY, Complete),
            (ItemKind::UserMessage, "Second", Complete),
            (ItemKind::AssistantText, REPLY, Complete),
        ]
    );
}

/// The items from the `from`th on as kinds, texts, and states.
fn items_from(thread: &Thread, from: usize) -> Vec<(ItemKind, &str, ItemState)> {
    thread.items[from..].iter().map(|item| (item.kind, item.text.as_str(), item.state)).collect()
}

/// Interrupting stops only the running turn: what it did stays, the conversation says the user interrupted it, and
/// the message waiting behind it then gets its own turn.
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_turn_keeps_what_it_did_says_so_and_the_message_waiting_behind_it_runs() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::from_millis(20)));
    let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    for text in ["First", "Second"] {
        client
            .send(ClientMessage::Send { thread: thread.id, text: text.to_owned(), send_id: SendId::new().unwrap() })
            .await;
    }
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text.len() > 10)).await;

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    let [first, cut, interruption, rest @ ..] = &items_from(&thread, 0)[..] else {
        panic!("not the message, the reply cut off, and the interruption: {thread:#?}");
    };
    assert_eq!(*first, (ItemKind::UserMessage, "First", Complete));
    assert!(cut.1.len() < REPLY.len() && REPLY.starts_with(cut.1), "not cut short: {cut:?}");
    assert_eq!((cut.0, cut.2), (ItemKind::AssistantText, Failed));
    assert_eq!(*interruption, (ItemKind::Interruption, "You interrupted this turn.", Complete));
    assert_eq!(rest, [(ItemKind::UserMessage, "Second", Complete), (ItemKind::AssistantText, REPLY, Complete)]);
}

/// A client can only name the turn it saw running, which may have ended by the time the daemon reads it; the turn
/// after it, or one that has yet to start, must not be stopped in its place.
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupt_of_a_turn_that_is_not_running_changes_nothing() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::from_millis(5)));
    let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    for text in ["First", "Second"] {
        client
            .send(ClientMessage::Send { thread: thread.id, text: text.to_owned(), send_id: SendId::new().unwrap() })
            .await;
    }
    let second =
        |thread: &Thread| thread.waiting.iter().find(|message| message.text == "Second").map(|message| message.id);
    client.follow_until(&mut thread, |thread| second(thread).is_some()).await;
    let second = second(&thread).unwrap();

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: second }).await;
    client.follow_until(&mut thread, |thread| thread.running_turn == Some(second)).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    assert_eq!(
        items_from(&thread, 0),
        [
            (ItemKind::UserMessage, "First", Complete),
            (ItemKind::AssistantText, REPLY, Complete),
            (ItemKind::UserMessage, "Second", Complete),
            (ItemKind::AssistantText, REPLY, Complete),
        ]
    );
}

/// A waiting message was never given to the agent, so nothing stops it being answered by a daemon that comes back.
#[test]
fn a_message_still_waiting_when_the_daemon_stops_is_answered_once_it_comes_back() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents(Duration::from_millis(40)));
    let id = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client
            .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
            .await;
        client
            .send(ClientMessage::Send { thread: thread.id, text: "Second".to_owned(), send_id: SendId::new().unwrap() })
            .await;
        client.follow_until(&mut thread, |thread| thread.waiting.len() == 1 && thread.items.len() == 2).await;
        thread.id
    });
    first.stop();

    let second = Run::start(&path, agents(Duration::ZERO));
    let thread = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(id).await;
        client.settle(&mut thread).await;
        thread
    });

    let conversation: Vec<_> = thread.items.iter().map(|item| (item.kind, item.state)).collect();
    assert_eq!(
        conversation,
        [
            (ItemKind::UserMessage, Complete),
            (ItemKind::AssistantText, Failed),
            (ItemKind::Failure, Complete),
            (ItemKind::UserMessage, Complete),
            (ItemKind::AssistantText, Complete),
        ],
        "{thread:#?}"
    );
    assert_eq!((thread.items[3].text.as_str(), thread.items[4].text.as_str()), ("Second", REPLY));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_opens_a_thread_mid_reply_ends_with_the_whole_conversation() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::from_millis(10)));
    let (mut first, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    let send_id = SendId::new().unwrap();
    first.send(ClientMessage::Send { thread: thread.id, text: "Hi there".to_owned(), send_id }).await;
    // Wait for the first piece of the reply.
    loop {
        if let Some(DaemonMessage::Event { event: ThreadEvent::TextAppended { .. }, .. }) = first.message().await {
            break;
        }
    }

    let mut late = Client::join(&path.0).await;
    let mut seen = late.open(thread.id).await;
    assert!(
        seen.running_turn.is_some() && seen.items[1].state == ItemState::Open,
        "the late client opened it after the reply: {seen:?}"
    );
    for event in late.events_until_turn_completes(thread.id).await {
        seen.apply(&event);
    }

    assert_eq!(seen, after_one_exchange(&thread, "Hi there", send_id));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_starts_on_the_agent_named_in_the_folder_given_with_its_links_resolved() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let folder = std::env::temp_dir().join(format!("nullcoded-folder-test-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("real")).unwrap();
    let _ = std::fs::remove_file(folder.join("link"));
    std::os::unix::fs::symlink(folder.join("real"), folder.join("link")).unwrap();
    let mut client = Client::join(&path.0).await;

    let first = client.start("fails", folder.join("link").to_str().unwrap()).await;
    let second = client.start("test", &temp_folder()).await;
    let mut seen = first.clone();
    client.exchange(&mut seen, "First").await;
    client.exchange(&mut seen, "Second").await;
    let real = std::fs::canonicalize(folder.join("real")).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();

    let real = real.to_str().unwrap();
    assert_eq!(first, fresh(first.id, first.started_by, "fails", real));
    assert_eq!(second, fresh(second.id, second.started_by, "test", temp_folder()));
    assert_ne!(first.id, second.id);
    assert_eq!(seen.items.last().unwrap().text, format!("Working in {real}"), "the agent works elsewhere");
}

/// Which agent a client gets by default is the daemon's to say, so no client names a provider.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_names_no_agent_starts_the_thread_on_the_first_one_registered() {
    let path = SocketPath::new();
    let agents = Agents::new()
        .register("panics", |folder, _| Box::new(Flaky::new(Break::Panics, folder)))
        .register("fails", |folder, _| Box::new(Flaky::new(Break::Fails, folder)));
    start_daemon(&path, agents);
    let mut client = Client::join(&path.0).await;

    client
        .send(ClientMessage::Start {
            agent: None,
            folder: temp_folder(),
            worktree: None,
            send_id: SendId::new().unwrap(),
        })
        .await;

    match client.message().await {
        Some(DaemonMessage::Opened { thread }) => {
            assert_eq!(thread, fresh(thread.id, thread.started_by, "panics", temp_folder()))
        }
        other => panic!("the thread was not started: {other:?}"),
    }
}

/// A client shows which agent a new thread will start on without naming one, so the daemon says which that is.
#[tokio::test(flavor = "multi_thread")]
async fn the_list_names_the_agents_the_one_a_start_that_names_none_is_on_first() {
    let path = SocketPath::new();
    let agents = Agents::new()
        .register("panics", |folder, _| Box::new(Flaky::new(Break::Panics, folder)))
        .register("fails", |folder, _| Box::new(Flaky::new(Break::Fails, folder)))
        .register("asks", |_, _| Box::new(Asking { waits: true }));
    start_daemon(&path, agents);
    let mut client = Client::join(&path.0).await;

    client.send(ClientMessage::List).await;

    match client.message().await {
        Some(DaemonMessage::List { agents, .. }) => assert_eq!(agents, ["panics", "asks", "fails"]),
        other => panic!("the daemon did not list its threads: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_or_open_the_daemon_cannot_carry_out_is_refused_and_the_connection_goes_on() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let file = std::env::temp_dir().join(format!("nullcoded-not-a-folder-{}", std::process::id()));
    std::fs::write(&file, "").unwrap();
    let mut client = Client::join(&path.0).await;

    let mut reasons = Vec::new();
    for message in [
        ClientMessage::Start {
            agent: Some("codex".to_owned()),
            folder: temp_folder(),
            worktree: None,
            send_id: SendId::new().unwrap(),
        },
        ClientMessage::Start {
            agent: Some("test".to_owned()),
            folder: "relative/path".to_owned(),
            worktree: None,
            send_id: SendId::new().unwrap(),
        },
        ClientMessage::Start {
            agent: Some("test".to_owned()),
            folder: "/no/such/folder/anywhere".to_owned(),
            worktree: None,
            send_id: SendId::new().unwrap(),
        },
        ClientMessage::Start {
            agent: Some("test".to_owned()),
            folder: file.to_str().unwrap().to_owned(),
            worktree: None,
            send_id: SendId::new().unwrap(),
        },
        ClientMessage::Open { thread: ThreadId(41) },
    ] {
        client.send(message).await;
        match client.message().await {
            Some(DaemonMessage::Refused { reason }) => reasons.push(reason),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }
    let started = client.start("test", &temp_folder()).await;
    std::fs::remove_file(&file).unwrap();

    let expected = [
        "no agent named \"codex\"; it has asks, asks and holds on, asks and leaves, fails, panics, panics at once, test",
        "is not an absolute path",
        "cannot open the folder /no/such/folder/anywhere",
        "is not a folder",
        "no thread 41",
    ];
    for (reason, expected) in reasons.iter().zip(expected) {
        assert!(reason.contains(expected), "{reason:?} does not say {expected:?}");
    }
    assert_eq!(started, fresh(started.id, started.started_by, "test", temp_folder()));
}

/// A turn that ends in failure must not leave the thread working forever, or swallow the messages after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_fails_says_why_and_the_thread_answers_the_next_message() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));

    let thread = two_turns(&path.0, "fails").await;

    assert_eq!(
        unnamed(&thread.items),
        [
            item(0, ItemKind::UserMessage, "First", Complete),
            item(1, ItemKind::AssistantText, "Working", Failed),
            item(2, ItemKind::Failure, "The model is overloaded.", Complete),
            item(3, ItemKind::UserMessage, "Second", Complete),
            item(4, ItemKind::AssistantText, &format!("Working in {}", temp_folder()), Complete),
        ]
    );
    assert!(thread.running_turn.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_whose_agent_panics_fails_and_the_thread_answers_the_next_message() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));

    let thread = two_turns(&path.0, "panics").await;

    let kinds: Vec<_> = thread.items.iter().map(|item| (item.kind, item.state)).collect();
    assert_eq!(
        kinds,
        [
            (ItemKind::UserMessage, Complete),
            (ItemKind::AssistantText, Failed),
            (ItemKind::Failure, Complete),
            (ItemKind::UserMessage, Complete),
            (ItemKind::AssistantText, Complete),
        ]
    );
    assert!(thread.items[2].text.contains("the flaky agent broke"), "{:?}", thread.items[2].text);
    assert_eq!(thread.items[4].text, format!("Working in {}", temp_folder()));
    assert!(
        thread.items.iter().all(|item| item.state != ItemState::Open) && thread.running_turn.is_none(),
        "{thread:?}"
    );
}

/// An agent can panic in the call that starts its turn as well as in the turn itself, and either is the same failed
/// turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_whose_agent_panics_as_it_starts_fails_and_the_thread_answers_the_next_message() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));

    let thread = two_turns(&path.0, "panics at once").await;

    let kinds: Vec<_> = thread.items.iter().map(|item| (item.kind, item.state)).collect();
    use ItemKind::{AssistantText, Failure, UserMessage};
    assert_eq!(
        kinds,
        [(UserMessage, Complete), (Failure, Complete), (UserMessage, Complete), (AssistantText, Complete)]
    );
    assert!(thread.items[1].text.contains("the flaky agent broke at once"), "{:?}", thread.items[1].text);
    assert!(thread.running_turn.is_none(), "{thread:?}");
}

/// Starts a thread on `agent`, sends it two messages one turn apart, and returns the thread after both.
async fn two_turns(path: &Path, agent: &str) -> Thread {
    let (mut client, mut thread) = Client::with_thread(path, agent, &temp_folder()).await;
    client.exchange(&mut thread, "First").await;
    client.exchange(&mut thread, "Second").await;
    thread
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_of_another_protocol_gets_the_daemons_hello_and_nothing_more() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let mut client = Client::connect(&path.0).await;

    client.write(&encode(&Hello { protocol: Hello::current().protocol + 1 })).await;

    assert_eq!(decode::<Hello>(&client.line().await.unwrap()).unwrap(), Hello::current());
    assert_eq!(client.line().await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_daemon_cannot_take_the_socket_of_a_running_one() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));

    let second = LocalSocket::bind(&path.0);

    assert_eq!(second.err().map(|error| error.kind()), Some(io::ErrorKind::AddrInUse));
    let (_client, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    assert_eq!(thread, fresh(thread.id, thread.started_by, "test", temp_folder()));
}

/// Who may connect is the kernel's report of the peer, so a directory others can enter is no reason to refuse.
#[tokio::test(flavor = "multi_thread")]
async fn the_daemon_listens_at_a_socket_in_a_directory_others_can_enter() {
    use std::os::unix::fs::PermissionsExt;
    let path = SocketPath::new();
    let directory = path.0.parent().unwrap();
    std::fs::create_dir(directory).unwrap();
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755)).unwrap();

    start_daemon(&path, agents(Duration::ZERO));

    let (_client, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    assert_eq!(thread, fresh(thread.id, thread.started_by, "test", temp_folder()));
}

#[test]
fn a_thread_reopened_by_id_after_the_daemon_stops_comes_back_whole_and_answers_with_new_ids() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents(Duration::ZERO));
    let before = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client.exchange(&mut thread, "One").await;
        client.exchange(&mut thread, "Two").await;
        thread
    });
    first.stop();

    let second = Run::start(&path, agents(Duration::ZERO));
    let (after, answered) = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(before.id).await;
        let after = thread.clone();
        client.exchange(&mut thread, "Three").await;
        (after, thread)
    });

    assert_eq!(before.items.len(), 4, "the first run did not hold two exchanges: {before:?}");
    assert_eq!(after, before);
    let answer: Vec<_> = answered.items[4..].iter().map(|item| (item.id, item.text.as_str())).collect();
    assert_eq!(answer, [(ItemId(4), "Three"), (ItemId(5), REPLY)]);
}

/// A thread whose agent this daemon lacks may belong to a daemon that has it, so loading must not touch its file,
/// not even to fail the turn it was cut off in.
#[test]
fn a_stored_thread_whose_agent_is_not_registered_is_left_as_it_is_and_the_others_load() {
    let path = SocketPath::new();
    let first =
        Run::start(&path, agents(Duration::ZERO).register("gone", |_, _| Box::new(TestAgent::new(Duration::ZERO))));
    let (kept, orphan) = first.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut kept = client.start("test", &temp_folder()).await;
        let mut orphan = client.start("gone", &temp_folder()).await;
        client.exchange(&mut kept, "One").await;
        client.exchange(&mut orphan, "One").await;
        (kept, orphan)
    });
    first.stop();
    let orphan_file = path.state().join("threads").join(format!("{}.jsonl", orphan.id.0));
    let mut contents = std::fs::read_to_string(&orphan_file).unwrap();
    contents.push_str(
        "{\"type\":\"message_waiting\",\"item\":9,\"text\":\"Two\"}\n{\"type\":\"turn_started\",\"message\":9}\n",
    );
    std::fs::write(&orphan_file, &contents).unwrap();

    let second = Run::start(&path, agents(Duration::ZERO));
    let (refused, answered) = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        client.send(ClientMessage::Open { thread: orphan.id }).await;
        let refused = client.message().await;
        let mut thread = client.open(kept.id).await;
        client.exchange(&mut thread, "Two").await;
        (refused, thread)
    });

    assert!(matches!(refused, Some(DaemonMessage::Refused { .. })), "the orphan was opened: {refused:?}");
    assert_eq!(std::fs::read_to_string(&orphan_file).unwrap(), contents, "the orphan's file was changed");
    assert_eq!(answered.items.last().unwrap().text, REPLY);
}

/// A line cut short is dropped only from a thread the daemon goes on recording, so that alone is reported dropped; a
/// thread left as it is, for want of its agent, keeps its file as it is, line and all. This runs the daemon itself, as
/// only it reports to its own stderr.
#[test]
fn only_a_thread_the_daemon_goes_on_recording_is_reported_to_drop_its_line_cut_short() {
    let path = SocketPath::new();
    let first =
        Run::start(&path, agents(Duration::ZERO).register("gone", |_, _| Box::new(TestAgent::new(Duration::ZERO))));
    let [served, left] = first.block_on(async {
        let mut client = Client::join(&path.0).await;
        [client.start("test", &temp_folder()).await.id, client.start("gone", &temp_folder()).await.id]
    });
    first.stop();
    let file = |id: ThreadId| path.state().join("threads").join(format!("{}.jsonl", id.0));
    for id in [served, left] {
        let mut contents = std::fs::read_to_string(file(id)).unwrap();
        contents.push_str("{\"type\":\"turn_comp");
        std::fs::write(file(id), contents).unwrap();
    }

    let mut daemon = std::process::Command::new(env!("CARGO_BIN_EXE_nullcoded"))
        .env("NULLCODE_STATE_DIR", path.state())
        .env("NULLCODE_SOCKET", &path.0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // The daemon says hello once it accepts a client, which it does only once it has loaded its threads.
    let connected = std::time::Instant::now();
    let stream = loop {
        match std::os::unix::net::UnixStream::connect(&path.0) {
            Ok(stream) => break stream,
            Err(_) if connected.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(5)),
            Err(error) => panic!("the daemon did not listen: {error}"),
        }
    };
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut hello = String::new();
    io::BufRead::read_line(&mut io::BufReader::new(&stream), &mut hello).unwrap();
    // SAFETY: kill takes integers and touches no memory, and the daemon is this test's child, not yet reaped.
    unsafe { libc::kill(daemon.id() as libc::pid_t, libc::SIGTERM) };
    let ended = daemon.wait().unwrap();
    let mut stderr = String::new();
    io::Read::read_to_string(&mut daemon.stderr.take().unwrap(), &mut stderr).unwrap();

    assert!(ended.success(), "the daemon ended with {ended}: {stderr}");
    let reported: Vec<_> = stderr.lines().filter(|line| line.contains("cut short")).collect();
    let expected = format!("nullcoded: {} ends in a line cut short, which is dropped", file(served).display());
    assert_eq!(reported, [expected.as_str()], "the whole log:\n{stderr}");
}

#[test]
fn a_daemon_killed_mid_reply_comes_back_with_the_turn_failed_and_what_it_wrote_kept_and_answers_again() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents(Duration::from_millis(40)));
    let id = first.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client
            .send(ClientMessage::Send { thread: thread.id, text: "Hi".to_owned(), send_id: SendId::new().unwrap() })
            .await;
        // Well past the first second of the reply, which the daemon writes while the rest streams.
        let mut pieces = 0;
        while pieces < 35 {
            if let Some(DaemonMessage::Event { event: ThreadEvent::TextAppended { .. }, .. }) = client.message().await {
                pieces += 1;
            }
        }
        thread.id
    });
    first.kill();

    let second = Run::start(&path, agents(Duration::ZERO));
    let (recovered, answered) = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(id).await;
        let recovered = thread.clone();
        client.exchange(&mut thread, "Again").await;
        (recovered, thread)
    });

    assert!(recovered.running_turn.is_none(), "the cut-off turn is still running: {recovered:?}");
    let [message, reply, failure] = &recovered.items[..] else {
        panic!("not the message, the cut-off reply, and why it stopped: {recovered:#?}");
    };
    assert_eq!(
        (message.state, reply.state, failure.kind, failure.state),
        (Complete, Failed, ItemKind::Failure, Complete)
    );
    let cut = &reply.text;
    assert!(!cut.is_empty() && cut.len() < REPLY.len() && REPLY.starts_with(cut.as_str()), "the reply kept: {cut:?}");
    assert!(failure.text.contains("daemon stopped"), "the failure does not say why: {:?}", failure.text);
    assert_eq!(answered.items.len(), 5);
    assert_eq!(answered.items[4].text, REPLY);
}

#[test]
fn a_thread_file_the_daemon_cannot_read_is_left_as_it_is_and_new_threads_take_later_ids() {
    let path = SocketPath::new();
    let threads = path.state().join("threads");
    std::fs::create_dir_all(&threads).unwrap();
    let contents = "{\"format\":\"nullcode-thread\",\"version\":99,\"id\":1,\"agent\":\"test\"}\n";
    std::fs::write(threads.join("1.jsonl"), contents).unwrap();

    let run = Run::start(&path, agents(Duration::ZERO));
    let (refused, started) = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        client.send(ClientMessage::Open { thread: ThreadId(1) }).await;
        let refused = client.message().await;
        (refused, client.start("test", &temp_folder()).await)
    });

    assert!(matches!(refused, Some(DaemonMessage::Refused { .. })), "the unread thread was opened: {refused:?}");
    assert_eq!(started, fresh(ThreadId(2), started.started_by, "test", temp_folder()));
    assert_eq!(std::fs::read_to_string(threads.join("1.jsonl")).unwrap(), contents);
}

/// An agent that hands each turn the same screenshot, a long output of the turn's own, and a short output.
struct Attaching {
    turns: usize,
}

impl Agent for Attaching {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            self.turns += 1;
            let item = turn.start_item(ItemKind::AssistantText, "");
            let screenshot: Vec<u8> = (0..50_000u32).map(|n| (n % 251) as u8).collect();
            let output = format!("turn {} output\n", self.turns).repeat(1_000);
            for (media_type, content) in [("image/png", screenshot), ("text/plain", output.into_bytes())] {
                turn.attach(&item, media_type, content).await.expect("keep the content");
            }
            turn.attach(&item, "text/plain", b"exit 0".to_vec()).await.expect("keep the content");
            turn.complete(item);
            Ok(())
        })
    }
}

fn attaching() -> Agents {
    Agents::new().register("attaching", |_, _| Box::new(Attaching { turns: 0 }))
}

#[test]
fn content_an_agent_hands_over_is_referred_to_from_the_conversation_and_the_same_content_is_one_file() {
    let path = SocketPath::new();
    let first = Run::start(&path, attaching());
    let before = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "attaching", &temp_folder()).await;
        client.exchange(&mut thread, "One").await;
        client.exchange(&mut thread, "Two").await;
        thread
    });
    first.stop();
    let second = Run::start(&path, attaching());
    let after = second.block_on(async { Client::join(&path.0).await.open(before.id).await });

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

/// A connection that followed a thread twice would be sent each change twice, and its copy would hold appended text
/// twice over.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_a_connection_already_follows_is_not_opened_again_on_it_and_its_changes_come_once() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let (mut starter, mut started) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    let mut opener = Client::join(&path.0).await;
    let mut opened = opener.open(started.id).await;

    let mut reasons = Vec::new();
    for client in [&mut starter, &mut opener] {
        client.send(ClientMessage::Open { thread: started.id }).await;
        match client.message().await {
            Some(DaemonMessage::Refused { reason }) => reasons.push(reason),
            other => panic!("the thread was opened again: {other:?}"),
        }
    }
    starter.exchange(&mut started, "Ping").await;
    for event in opener.events_until_turn_completes(opened.id).await {
        opened.apply(&event);
    }
    let fresh = Client::join(&path.0).await.open(started.id).await;

    for reason in reasons {
        assert!(reason.contains(&format!("already follows thread {}", started.id.0)), "{reason}");
    }
    assert_eq!(started.items[1].text, REPLY);
    assert_eq!((&started, &opened), (&fresh, &fresh), "a connection holds the thread otherwise than the daemon");
}

/// An agent that starts a turn by itself each time `bell` rings, as Claude does when a background task of its own
/// finishes. Every turn it takes, woken or answering a message, says what opened it and asks to run a command, then
/// replies with the answer, or stops where it is when interrupted; a woken turn of one that `fails` fails instead.
struct Waking {
    bell: Arc<Notify>,
    fails: bool,
}

impl Agent for Waking {
    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let opened = match start {
                Start::Message(prompt) => format!("Answering {prompt}"),
                Start::Woke if self.fails => return Err(TurnFailed("The task's output was lost.".to_owned())),
                Start::Woke => "Woken".to_owned(),
            };
            let reply = turn.start_item(ItemKind::AssistantText, &opened);
            turn.complete(reply);
            let request = turn.ask("Bash ls", None, false, None).await;
            loop {
                match turn.from_user().await {
                    FromUser::Answer { request: answered, answer } if answered == request.id() => {
                        let reply = turn.start_item(ItemKind::AssistantText, &format!("{answer:?}"));
                        turn.complete(reply);
                        return Ok(());
                    }
                    FromUser::Answer { .. } | FromUser::Reply { .. } => {}
                    FromUser::Interrupt => return Ok(()),
                }
            }
        })
    }

    fn wake(&mut self) -> WakeFuture<'_> {
        Box::pin(async {
            self.bell.notified().await;
            "The bell rang.".to_owned()
        })
    }
}

/// A folder of its own beside the daemon's socket, removed with it, as the daemon names it.
fn folder_beside(path: &SocketPath, name: &str) -> String {
    let folder = path.0.parent().unwrap().join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::canonicalize(folder).unwrap().into_os_string().into_string().unwrap()
}

fn summary(thread: &Thread, title: &str, state: ThreadState) -> ThreadSummary {
    ThreadSummary {
        id: thread.id,
        agent: thread.agent.clone(),
        folder: thread.folder.clone(),
        title: title.to_owned(),
        state,
        head: None,
        worktree: false,
    }
}

/// A client picks one thread out of many, and sees which want the user, without following any of them: the list
/// says what each is about, where, on which agent, and where it stands, and is told of each change.
#[tokio::test(flavor = "multi_thread")]
async fn the_list_names_each_threads_title_folder_agent_and_state_and_follows_every_change_to_them() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let elsewhere = folder_beside(&path, "elsewhere");
    let mut client = Client::join(&path.0).await;
    let mut idle = client.start("test", &temp_folder()).await;
    client.exchange(&mut idle, "\n  Say hello  \nand more").await;
    let mut failed = client.start("fails", &temp_folder()).await;
    client.exchange(&mut failed, "Break").await;
    let mut asking = client.start("asks", &elsewhere).await;
    client
        .send(ClientMessage::Send { thread: asking.id, text: "Take notes".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut asking, |thread| pending(thread).is_some()).await;

    let mut watcher = Client::join(&path.0).await;
    let listed = watcher.list().await;
    watcher.send(ClientMessage::List).await;
    let again = watcher.message().await;
    let mut fresh = client.start("test", &elsewhere).await;
    client.exchange(&mut fresh, "Another").await;
    let request = pending(&asking).unwrap();
    client.send(ClientMessage::Answer { thread: asking.id, item: request, answer: Answer::Allow }).await;
    client.settle(&mut asking).await;
    let mut changes = Vec::new();
    for _ in 0..5 {
        changes.push(watcher.listed().await);
    }

    assert_eq!(
        listed,
        [
            summary(&idle, "Say hello", ThreadState::Idle),
            summary(&failed, "Break", ThreadState::Failed),
            summary(&asking, "Take notes", ThreadState::Asking),
        ]
    );
    let Some(DaemonMessage::Refused { reason }) = again else { panic!("the list was followed twice: {again:?}") };
    assert!(reason.contains("already follows the list"), "{reason}");
    assert_eq!(
        changes,
        [
            summary(&fresh, "", ThreadState::Idle),
            summary(&fresh, "Another", ThreadState::Working),
            summary(&fresh, "Another", ThreadState::Idle),
            summary(&asking, "Take notes", ThreadState::Working),
            summary(&asking, "Take notes", ThreadState::Idle),
        ]
    );
}

/// An agent whose turn takes [`RELAY_STEPS`] steps, each appended to its reply only once the agent of another thread
/// has taken its step before, so that two such turns end only if both run at once, each making progress while the
/// other is mid-turn.
struct Relay {
    leads: bool,
    from_other: tokio::sync::mpsc::UnboundedReceiver<()>,
    to_other: tokio::sync::mpsc::UnboundedSender<()>,
}

const RELAY_STEPS: usize = 6;

impl Agent for Relay {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let reply = turn.start_item(ItemKind::AssistantText, "");
            for step in 0..RELAY_STEPS {
                if step > 0 || !self.leads {
                    self.from_other.recv().await.expect("the other agent goes on");
                }
                turn.append(&reply, &format!("{step} "));
                let _ = self.to_other.send(());
            }
            turn.complete(reply);
            Ok(())
        })
    }
}

/// The agents `wakes` and `wakes and fails`, [`Waking`] agents that wake each time `bell` rings.
fn waking(bell: &Arc<Notify>) -> Agents {
    let (rings, rings_too) = (bell.clone(), bell.clone());
    Agents::new()
        .register("wakes", move |_, _| Box::new(Waking { bell: rings.clone(), fails: false }))
        .register("wakes and fails", move |_, _| Box::new(Waking { bell: rings_too.clone(), fails: true }))
}

/// The id of the item that opened `thread`'s running turn, once a request of that turn's waits on the user.
async fn asking(client: &mut Client, thread: &mut Thread) -> ItemId {
    client.follow_until(thread, |thread| pending(thread).is_some()).await;
    thread.running_turn.expect("a request waits outside a turn")
}

/// A turn the agent starts by itself is a turn like any other: it shows as it happens, opened by the agent's reason,
/// as running, and its requests are asked and answered; a message sent meanwhile waits behind it, and is then
/// answered by its own turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_the_agent_starts_by_itself_runs_as_any_turn_and_a_message_sent_meanwhile_waits_for_its_own() {
    let (path, bell) = (SocketPath::new(), Arc::new(Notify::new()));
    start_daemon(&path, waking(&bell));
    let (mut client, mut thread) = Client::with_thread(&path.0, "wakes", &temp_folder()).await;

    bell.notify_one();
    let woken = asking(&mut client, &mut thread).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "Second".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| !thread.waiting.is_empty()).await;
    let id = thread.id;
    let answer = |item, answer| ClientMessage::Answer { thread: id, item, answer };
    client.send(answer(pending(&thread).unwrap(), Answer::Allow)).await;
    client.follow_until(&mut thread, |thread| thread.running_turn != Some(woken)).await;
    let second = asking(&mut client, &mut thread).await;
    client.send(answer(pending(&thread).unwrap(), Answer::Deny)).await;
    client.settle(&mut thread).await;

    assert_eq!((woken, second), (ItemId(0), ItemId(3)), "the turns are not named by what opened them");
    assert_eq!(
        answered(&thread),
        [
            (ItemKind::Wake, "The bell rang.", Complete, None),
            (ItemKind::AssistantText, "Woken", Complete, None),
            (ItemKind::PermissionRequest, "Bash ls", Complete, Some(Answer::Allow)),
            (ItemKind::AssistantText, "Allow", Complete, None),
            (ItemKind::UserMessage, "Second", Complete, None),
            (ItemKind::AssistantText, "Answering Second", Complete, None),
            (ItemKind::PermissionRequest, "Bash ls", Complete, Some(Answer::Deny)),
            (ItemKind::AssistantText, "Deny", Complete, None),
        ]
    );
}

/// A turn the agent started by itself answers no message, so the user interrupts it by naming the reason that opened
/// it, as any other turn is named by what opened it.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_the_agent_starts_by_itself_is_interrupted_by_naming_what_opened_it() {
    let (path, bell) = (SocketPath::new(), Arc::new(Notify::new()));
    start_daemon(&path, waking(&bell));
    let (mut client, mut thread) = Client::with_thread(&path.0, "wakes", &temp_folder()).await;
    bell.notify_one();
    let woken = asking(&mut client, &mut thread).await;

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: woken }).await;
    client.settle(&mut thread).await;

    assert_eq!(
        answered(&thread)[2..],
        [
            (ItemKind::PermissionRequest, "Bash ls", Failed, None),
            (ItemKind::Interruption, "You interrupted this turn.", Complete, None),
        ]
    );
}

/// A turn the agent starts by itself can fail like any other, and says why.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_the_agent_starts_by_itself_that_fails_says_why() {
    let (path, bell) = (SocketPath::new(), Arc::new(Notify::new()));
    start_daemon(&path, waking(&bell));
    let (mut client, mut thread) = Client::with_thread(&path.0, "wakes and fails", &temp_folder()).await;

    bell.notify_one();
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    client.settle(&mut thread).await;

    assert_eq!(
        answered(&thread),
        [
            (ItemKind::Wake, "The bell rang.", Complete, None),
            (ItemKind::Failure, "The task's output was lost.", Complete, None),
        ]
    );
}

/// Allows the request that `thread`'s running turn asks, once it asks, and follows the thread until the turn ends.
async fn allow_and_settle(client: &mut Client, thread: &mut Thread) {
    asking(client, thread).await;
    let item = pending(thread).unwrap();
    client.send(ClientMessage::Answer { thread: thread.id, item, answer: Answer::Allow }).await;
    client.settle(thread).await;
}

/// A turn the agent starts by itself moves its thread in the list as any turn does: to working as it opens, to
/// asking while it waits on the user, and back, or to failed if it fails; a client that follows only the list is
/// told of each move. The thread's title is the opening line of its first message, whatever wakes come before it
/// or after.
#[tokio::test(flavor = "multi_thread")]
async fn the_list_follows_each_turn_the_agent_starts_by_itself_and_keeps_the_first_messages_title() {
    use ThreadState::{Asking, Failed, Idle, Working};
    let (path, bell) = (SocketPath::new(), Arc::new(Notify::new()));
    start_daemon(&path, waking(&bell));
    let mut watcher = Client::join(&path.0).await;
    assert_eq!(watcher.list().await, []);
    let (mut client, mut thread) = Client::with_thread(&path.0, "wakes", &temp_folder()).await;

    client
        .send(ClientMessage::Send {
            thread: thread.id,
            text: "\n  Ring the bell  \nand more".to_owned(),
            send_id: SendId::new().unwrap(),
        })
        .await;
    allow_and_settle(&mut client, &mut thread).await;
    bell.notify_one();
    allow_and_settle(&mut client, &mut thread).await;
    let mut changes = Vec::new();
    for _ in 0..9 {
        changes.push(watcher.listed().await);
    }

    let title = "Ring the bell";
    let moves = [(Working, title), (Asking, title), (Working, title), (Idle, title)];
    let expected: Vec<_> = [(Idle, "")]
        .into_iter()
        .chain(moves)
        .chain(moves)
        .map(|(state, title)| summary(&thread, title, state))
        .collect();
    assert_eq!(changes, expected, "the woken turn did not move the thread in the list as a message's turn does");

    let (path, bell) = (SocketPath::new(), Arc::new(Notify::new()));
    start_daemon(&path, waking(&bell));
    let mut watcher = Client::join(&path.0).await;
    watcher.list().await;
    let (mut client, mut thread) = Client::with_thread(&path.0, "wakes and fails", &temp_folder()).await;

    bell.notify_one();
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    client.settle(&mut thread).await;
    client
        .send(ClientMessage::Send {
            thread: thread.id,
            text: "After the wake".to_owned(),
            send_id: SendId::new().unwrap(),
        })
        .await;
    allow_and_settle(&mut client, &mut thread).await;
    let mut changes = Vec::new();
    for _ in 0..7 {
        changes.push(watcher.listed().await);
    }

    let title = "After the wake";
    let expected: Vec<_> = [(Idle, ""), (Working, ""), (Failed, "")]
        .into_iter()
        .chain([(Working, title), (Asking, title), (Working, title), (Idle, title)])
        .map(|(state, title)| summary(&thread, title, state))
        .collect();
    assert_eq!(changes, expected, "a woken turn that failed did not show as failed, or took the title");
}

/// The agent wakes whether or not anyone is watching, and the turn it starts is kept as any turn is: a client that
/// opens the thread later finds it as it stands, and a daemon stopped in the middle of it comes back with it cut off
/// there.
#[test]
fn a_turn_the_agent_starts_with_no_client_watching_is_kept_and_one_the_daemon_stopped_in_comes_back_cut_off() {
    let (path, bell) = (SocketPath::new(), Arc::new(Notify::new()));
    let first = Run::start(&path, waking(&bell));
    let (id, seen) = first.block_on(async {
        let id = Client::with_thread(&path.0, "wakes", &temp_folder()).await.1.id;
        bell.notify_one();
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(id).await;
        asking(&mut client, &mut thread).await;
        (id, thread)
    });
    first.stop();

    let second = Run::start(&path, waking(&bell));
    let thread = second.block_on(async { Client::join(&path.0).await.open(id).await });

    assert_eq!(seen.running_turn, Some(ItemId(0)), "the woken turn does not show as running");
    assert_eq!(
        answered(&thread),
        [
            (ItemKind::Wake, "The bell rang.", Complete, None),
            (ItemKind::AssistantText, "Woken", Complete, None),
            (ItemKind::PermissionRequest, "Bash ls", Failed, None),
            (ItemKind::Failure, "The daemon stopped during this turn, so it ended here.", Complete, None),
        ]
    );
    assert_eq!(thread.running_turn, None);
}

/// An agent that asks the user which of two libraries, and once replied to asks again, and waits for that reply
/// until its turn is interrupted.
struct Questioning;

impl Agent for Questioning {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let choice = |label: &str| Choice { label: label.to_owned(), description: String::new() };
            let question = Question {
                header: "Library".to_owned(),
                text: "Which library?".to_owned(),
                choices: vec![choice("date-fns"), choice("Luxon")],
                several: false,
            };
            let first = turn.ask_questions(vec![question.clone()]);
            loop {
                match turn.from_user().await {
                    FromUser::Reply { questions, .. } if questions == first.id() => break,
                    FromUser::Interrupt => return Ok(()),
                    _ => {}
                }
            }
            let _asking = turn.ask_questions(vec![question]);
            while turn.from_user().await != FromUser::Interrupt {}
            Ok(())
        })
    }
}

/// Questions and their replies are kept as any item is, so a client that opens the thread after the daemon stops
/// finds them as they stood; questions still asking as the daemon stopped come back unanswered, the turn cut off
/// there.
#[test]
fn questions_and_their_replies_come_back_after_a_restart_and_those_asking_as_it_stopped_end_unanswered() {
    let path = SocketPath::new();
    let questioning = || Agents::new().register("questions", |_, _| Box::new(Questioning));
    let first = Run::start(&path, questioning());
    let id = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "questions", &temp_folder()).await;
        client
            .send(ClientMessage::Send {
                thread: thread.id,
                text: "Pick one".to_owned(),
                send_id: SendId::new().unwrap(),
            })
            .await;
        let asking = |thread: &Thread| {
            let open = |item: &&Item| item.kind == ItemKind::Question && item.state == ItemState::Open;
            thread.items.iter().find(open).map(|item| item.id)
        };
        client.follow_until(&mut thread, |thread| asking(thread).is_some()).await;
        let item = asking(&thread).unwrap();
        client.send(ClientMessage::Reply { thread: thread.id, item, question: 0, reply: Reply::Chose(vec![1]) }).await;
        client.follow_until(&mut thread, |thread| asking(thread).is_some_and(|open| open != item)).await;
        thread.id
    });
    first.stop();

    let second = Run::start(&path, questioning());
    let thread = second.block_on(async { Client::join(&path.0).await.open(id).await });

    let shown: Vec<_> = thread
        .items
        .iter()
        .map(|item| {
            (item.kind, item.state, item.questions.as_ref().map(|asked| (asked.asked.len(), asked.replies.clone())))
        })
        .collect();
    let failure = (ItemKind::Failure, Complete, None);
    assert_eq!(
        shown,
        [
            (ItemKind::UserMessage, Complete, None),
            (ItemKind::Question, Complete, Some((1, vec![Reply::Chose(vec![1])]))),
            (ItemKind::Question, Failed, Some((1, Vec::new()))),
            failure,
        ]
    );
    assert_eq!(thread.items[3].text, "The daemon stopped during this turn, so it ended here.");
    assert_eq!(thread.running_turn, None);
}

/// Two relays, each the other's, handed out in turn to the threads started on `relay`.
fn relays() -> Agents {
    let ((to_led, from_lead), (to_lead, from_led)) =
        (tokio::sync::mpsc::unbounded_channel(), tokio::sync::mpsc::unbounded_channel());
    let halves = std::sync::Mutex::new(vec![
        Relay { leads: false, from_other: from_lead, to_other: to_lead },
        Relay { leads: true, from_other: from_led, to_other: to_led },
    ]);
    Agents::new().register("relay", move |_, _| Box::new(halves.lock().unwrap().pop().expect("two relays")))
}

/// Reads the events of `threads`, applying each to its thread, until `until` holds of all of them.
async fn follow_all_until(client: &mut Client, threads: &mut [&mut Thread], until: impl Fn(&Thread) -> bool) {
    while !threads.iter().all(|thread| until(thread)) {
        match client.message().await {
            Some(DaemonMessage::Event { thread: id, event }) => {
                let thread = threads.iter_mut().find(|thread| thread.id == id).expect("an event of a thread followed");
                thread.apply(&event);
            }
            other => panic!("expected an event, got {other:?}"),
        }
    }
}

/// The daemon runs threads at once, none waiting on another: two turns that can each finish only while the other is
/// mid-turn both finish, seen by a client that follows both and by one that opens each in turn as they run.
#[tokio::test(flavor = "multi_thread")]
async fn two_threads_run_turns_at_once_each_making_progress_while_the_other_is_mid_turn() {
    let path = SocketPath::new();
    start_daemon(&path, relays());
    let mut client = Client::join(&path.0).await;
    let mut first = client.start("relay", &temp_folder()).await;
    let mut second = client.start("relay", &temp_folder()).await;

    for thread in [&first, &second] {
        client
            .send(ClientMessage::Send { thread: thread.id, text: "Relay".to_owned(), send_id: SendId::new().unwrap() })
            .await;
    }
    let mut switching = Client::join(&path.0).await;
    let mut opened_first = switching.open(first.id).await;
    switching.send(ClientMessage::Open { thread: second.id }).await;
    let mut opened_second = loop {
        match switching.message().await {
            Some(DaemonMessage::Event { thread, event }) if thread == first.id => opened_first.apply(&event),
            Some(DaemonMessage::Opened { thread }) => break thread,
            other => panic!("expected the first thread's events, then the second thread, got {other:?}"),
        }
    };
    let answered = |thread: &Thread| thread.items.len() == 2 && thread.running_turn.is_none();
    follow_all_until(&mut client, &mut [&mut first, &mut second], answered).await;
    follow_all_until(&mut switching, &mut [&mut opened_first, &mut opened_second], answered).await;

    let reply: String = (0..RELAY_STEPS).map(|step| format!("{step} ")).collect();
    for thread in [&first, &second] {
        let items: Vec<_> = thread.items.iter().map(|item| (item.kind, item.text.as_str(), item.state)).collect();
        assert_eq!(items, [(ItemKind::UserMessage, "Relay", Complete), (ItemKind::AssistantText, &*reply, Complete)]);
    }
    assert_eq!([opened_first, opened_second], [first, second], "the client that switched holds them otherwise");
}

/// After a restart the list is as the daemon left it, bar the turns it stopped in, which failed there, and a thread
/// opened from it carries on.
#[test]
fn after_a_restart_the_list_is_as_it_was_and_a_thread_opened_from_it_carries_on() {
    let path = SocketPath::new();
    let elsewhere = folder_beside(&path, "elsewhere");
    let first = Run::start(&path, agents(Duration::from_millis(40)));
    let before = first.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut idle = client.start("test", &temp_folder()).await;
        client.exchange(&mut idle, "First").await;
        let mut failed = client.start("fails", &elsewhere).await;
        client.exchange(&mut failed, "Break").await;
        let mut asking = client.start("asks", &elsewhere).await;
        client
            .send(ClientMessage::Send {
                thread: asking.id,
                text: "Take notes".to_owned(),
                send_id: SendId::new().unwrap(),
            })
            .await;
        client.follow_until(&mut asking, |thread| pending(thread).is_some()).await;
        let mut working = client.start("test", &temp_folder()).await;
        client
            .send(ClientMessage::Send {
                thread: working.id,
                text: "Stream".to_owned(),
                send_id: SendId::new().unwrap(),
            })
            .await;
        client.follow_until(&mut working, |thread| thread.items.len() == 2).await;
        Client::join(&path.0).await.list().await
    });
    first.stop();

    let second = Run::start(&path, agents(Duration::ZERO));
    let (after, carried_on, listed) = second.block_on(async {
        let mut watcher = Client::join(&path.0).await;
        let after = watcher.list().await;
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(after[0].id).await;
        client.exchange(&mut thread, "Again").await;
        let listed = [watcher.listed().await, watcher.listed().await];
        (after, thread, listed)
    });

    let states: Vec<ThreadState> = before.iter().map(|thread| thread.state).collect();
    use ThreadState::{Asking, Failed, Idle, Working};
    assert_eq!(states, [Idle, Failed, Asking, Working], "the first run did not leave each state: {before:#?}");
    let stopped_in = |summary: &ThreadSummary| match summary.state {
        Asking | Working => ThreadSummary { state: Failed, ..summary.clone() },
        _ => summary.clone(),
    };
    assert_eq!(after, before.iter().map(stopped_in).collect::<Vec<_>>());
    assert_eq!(
        carried_on.items.iter().map(|item| item.text.as_str()).collect::<Vec<_>>(),
        ["First", REPLY, "Again", REPLY]
    );
    let carrying_on = [ThreadSummary { state: Working, ..after[0].clone() }, after[0].clone()];
    assert_eq!(listed, carrying_on, "the list did not follow the thread carrying on");
}
