use crate::client::{Client, Heard, Run, SocketPath, start_daemon, temp_folder};
use ItemState::{Complete, Failed};
use lithium_protocol::{
    AcceptedAnswers, Action, Answer, Attachment, Bytes, Choice, ClientMessage, Ended, Hello, Item, ItemData, ItemId,
    ItemKind, ItemState, Limits, NotLoadedReason, Question, Reply, Request, SendId, Streamed, Thread, ThreadEvent,
    ThreadId, ThreadNotLoaded, ThreadState, ThreadSummary, ThreadUpdate, decode, encode, request,
};
use lithiumd::{
    Agent, Agents, FromUser, LocalSocket, REPLY, THREAD_VERSION, TestAgent, Turn, TurnFailed, TurnFuture, TurnStart,
    WakeFuture,
};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

/// Not there, and absolute on either system.
const MISSING: &str = if cfg!(windows) { r"C:\no\such\folder\anywhere" } else { "/no/such/folder/anywhere" };

fn agents(piece_delay: Duration) -> Agents {
    Agents::new()
        .register("test", move |_, _| Box::new(TestAgent::new(piece_delay)))
        .register("asks", |_, _| Box::new(Asking { waits: true }))
        .register("asks and leaves", |_, _| Box::new(Asking { waits: false }))
        .register("fails", |folder, _| Box::new(Flaky::new(Break::Fails, folder)))
        .register("panics", |folder, _| Box::new(Flaky::new(Break::Panics, folder)))
}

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
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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

struct Asking {
    waits: bool,
}

impl Agent for Asking {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let request = turn.ask("Write notes.txt", None, None, AcceptedAnswers::default()).await;
            if !self.waits {
                return Ok(());
            }
            let answer = loop {
                match turn.from_user().await {
                    FromUser::Answer { request: answered, answer } if answered == request.id() => break answer,
                    FromUser::Interrupt => return Ok(()),
                    _ => {}
                }
            };
            let reply = turn.start_item(ItemKind::AssistantText, &format!("{answer:?}"));
            turn.complete(reply);
            Ok(())
        })
    }
}

fn answered(thread: &Thread) -> Vec<(ItemKind, &str, ItemState, Option<Answer>)> {
    thread
        .items
        .iter()
        .map(|item| {
            (
                item.kind,
                item.text.as_str(),
                item.state,
                item.request.as_ref().and_then(|request| request.answer.clone()),
            )
        })
        .collect()
}

fn pending(thread: &Thread) -> Option<ItemId> {
    let request = |item: &&Item| item.kind == ItemKind::PermissionRequest && item.state == ItemState::Open;
    thread.items.iter().find(request).map(|item| item.id)
}

#[test]
fn a_rejoining_viewer_cannot_report_an_approval_answered_while_it_was_away() {
    use lithium_protocol::GroupUpdate;
    use lithium_protocol::machines::{MachinesAnswer, MachinesRequest};

    let [hub, owner, viewer] = [SocketPath::new(), SocketPath::new(), SocketPath::new()];
    crate::client::start_daemon_listening(&hub, Agents::new(), "127.0.0.1:0".parse().unwrap());
    let worker = Run::start(&owner, agents(Duration::ZERO));
    let view = || Run::start(&viewer, Agents::new());
    let first = view();
    let (mut client, mut thread) = worker.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&owner.0, "asks", &temp_folder()).await;
        client.say(thread.id, "Take notes").await;
        asking(&mut client, &mut thread).await;
        for (path, name) in [(&owner, "Owner"), (&viewer, "Viewer")] {
            let (code, address) = crate::client::code_from(&hub, name).await;
            let pair = MachinesRequest::Pair { access: None, name: "Hub".into(), address, alternates: vec![], code };
            assert_eq!(Client::ask_machines(&path.0, &pair).await, MachinesAnswer::Done);
        }
        (client, thread)
    });
    let first_current = async || {
        let mut viewer = Client::join(&viewer.0).await;
        let group = viewer.subscribe(request::Group { changes: true, ..Default::default() }).await.unwrap();
        let mut threads: Vec<ThreadSummary> = Vec::new();
        loop {
            if let Streamed::Item(GroupUpdate::Listings { changed, .. }) =
                viewer.streamed::<request::Group>(group).await
                && let Some(listing) = changed.into_iter().find(|listing| listing.machine == "Owner")
            {
                listing.threads.make(&mut threads);
                if listing.current
                    && let Some(job) = threads.first()
                {
                    break (job.state, job.activity.input_item);
                }
            }
        }
    };
    assert_eq!(first.block_on(first_current()), (ThreadState::Asking, pending(&thread)));
    first.stop();
    worker.block_on(async {
        client.send(request::Answer { thread: thread.id, item: pending(&thread).unwrap(), answer: Answer::Deny }).await;
        client.settle(&mut thread).await;
    });
    let back = view();
    assert_eq!(back.block_on(first_current()), (ThreadState::Idle, None));
    back.stop();
    worker.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_permission_request_is_seen_by_every_client_and_the_answer_reaches_the_agent_and_every_client() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let (mut first, mut thread) = Client::with_thread(&path.0, "asks", &temp_folder()).await;
    first
        .send(request::Send {
            agent: None,
            steer: None,
            thread: thread.id,
            text: "Take notes".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    first.follow_until(&mut thread, |thread| pending(thread).is_some()).await;

    let mut late = Client::join(&path.0).await;
    let opened_late = late.open(thread.id).await;
    let mut seen_late = opened_late.clone();
    let request = pending(&thread).unwrap();
    late.send(request::Answer { thread: thread.id, item: request, answer: Answer::Deny }).await;
    first.settle(&mut thread).await;
    late.settle(&mut seen_late).await;

    assert_eq!(answered(&opened_late)[1..], [(ItemKind::PermissionRequest, "Write notes.txt", ItemState::Open, None)]);
    assert_eq!(
        opened_late.items[1].request,
        Some(Request { call: None, answer: None, takes: AcceptedAnswers::default() })
    );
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

#[tokio::test(flavor = "multi_thread")]
async fn a_request_pending_when_its_turn_is_interrupted_ends_unanswered_and_a_late_answer_changes_nothing() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let (mut client, mut thread) = Client::with_thread(&path.0, "asks", &temp_folder()).await;
    client
        .send(request::Send {
            agent: None,
            steer: None,
            thread: thread.id,
            text: "Take notes".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    client.follow_until(&mut thread, |thread| pending(thread).is_some()).await;
    let first = pending(&thread).unwrap();

    client.send(request::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    client.send(request::Answer { thread: thread.id, item: first, answer: Answer::Allow }).await;
    client
        .send(request::Send {
            agent: None,
            steer: None,
            thread: thread.id,
            text: "Again".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    client.follow_until(&mut thread, |thread| pending(thread).is_some_and(|request| request != first)).await;
    let second = pending(&thread).unwrap();
    client.send(request::Answer { thread: thread.id, item: first, answer: Answer::Allow }).await;
    client.send(request::Answer { thread: thread.id, item: second, answer: Answer::Deny }).await;
    client.settle(&mut thread).await;

    let items = answered(&thread);
    assert!(
        matches!(
            items[..],
            [
                (ItemKind::UserMessage, "Take notes", Complete, None),
                (ItemKind::PermissionRequest, "Write notes.txt", Failed, None),
                (ItemKind::Interruption, _, Complete, None),
                (ItemKind::UserMessage, "Again", Complete, None),
                (ItemKind::PermissionRequest, "Write notes.txt", Complete, Some(Answer::Deny)),
                (ItemKind::AssistantText, "Deny", Complete, None),
            ]
        ),
        "{items:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_still_open_when_its_turn_completes_ends_unanswered() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let (mut client, mut thread) = Client::with_thread(&path.0, "asks and leaves", &temp_folder()).await;

    client.exchange(&mut thread, "Take notes").await;

    assert_eq!(answered(&thread)[1..], [(ItemKind::PermissionRequest, "Write notes.txt", Failed, None)]);
}

#[test]
fn a_request_pending_when_the_daemon_stops_comes_back_unanswered() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents(Duration::ZERO));
    let id = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "asks", &temp_folder()).await;
        client
            .send(request::Send {
                agent: None,
                steer: None,
                thread: thread.id,
                text: "Take notes".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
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
    ItemData {
        switch: None,
        id: ItemId(id),
        kind,
        text,
        attachments: Vec::new(),
        input: None,
        state,
        request: None,
        questions: None,
        todos: Vec::new(),
        send_id: None,
        scheduled_task: None,
        started: None,
        ended: None,
    }
    .into()
}

fn fresh(started: &Thread, agent: &str, folder: impl Into<String>) -> Thread {
    let (started_by, project, rewinds) = (started.started_by, started.project, started.rewinds);
    Thread {
        started_by,
        project,
        limits: Limits::NoSource { pool: None },
        rewinds,
        ..Thread::new(started.id, agent, folder)
    }
}

fn said(id: u64, text: &str, send_id: SendId) -> Item {
    let mut said = item(id, ItemKind::UserMessage, text, Complete);
    said.send_id = Some(send_id);
    said
}

/// The daemon's clock sets these, which a test cannot know.
fn untimed(items: &[Item]) -> Vec<Item> {
    let mut items = items.to_vec();
    items.iter_mut().for_each(|item| (item.started, item.ended) = (None, None));
    items
}

/// A test that sent them by [`Client::exchange`] cannot know what they were named by.
fn unnamed(items: &[Item]) -> Vec<Item> {
    let mut items = untimed(items);
    items.iter_mut().for_each(|item| item.send_id = None);
    items
}

fn after_one_exchange(thread: &Thread, message: &str, send_id: SendId) -> Thread {
    Thread {
        items: vec![said(0, message, send_id), item(1, ItemKind::AssistantText, REPLY, Complete)],
        running_turn: None,
        private_request: None,
        turns: vec![ItemId(0)],
        ended: Some(ItemId(0)),
        ..thread.clone()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_gets_a_turn_whose_reply_streams_as_appended_pieces() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let (mut client, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    assert_eq!(thread, fresh(&thread, "test", temp_folder()));
    let send_id = SendId::new().unwrap();

    client
        .send(request::Send {
            agent: None,
            steer: None,
            thread: thread.id,
            text: "Hi there".to_owned(),
            send_id,
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    let mut events = client.events_until_turn_completes(thread.id).await;
    // When each change happened is the daemon's clock's to say, which a test cannot know.
    for event in &mut events {
        if let Some(at) = event.at_mut() {
            *at = None;
        }
    }

    let [waiting, first, reply_started, pieces @ .., reply_completed, last] = &events[..] else {
        panic!("too few events: {events:?}");
    };
    assert_eq!(
        [waiting, first, reply_started, reply_completed, last],
        [
            &ThreadEvent::MessageWaiting {
                agent: None,
                item: ItemId(0),
                text: "Hi there".to_owned(),
                send_id: Some(send_id),
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
                scheduled_task: None,
            },
            &ThreadEvent::TurnStarted { message: ItemId(0), at: None },
            &ThreadEvent::ItemStarted { item: ItemId(1), kind: ItemKind::AssistantText, text: String::new(), at: None },
            &ThreadEvent::ItemCompleted { item: ItemId(1), at: None },
            &ThreadEvent::TurnCompleted { at: None },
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
async fn a_message_sent_while_a_turn_runs_waits_in_view_of_every_client_and_then_follows_that_turn() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::from_millis(10)));
    let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    client
        .send(request::Send {
            agent: None,
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    client
        .follow_until(&mut thread, |thread| {
            thread.items.iter().any(|item| !item.text.is_empty() && item.kind == ItemKind::AssistantText)
        })
        .await;

    client
        .send(request::Send {
            agent: None,
            steer: None,
            thread: thread.id,
            text: "Second".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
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

fn items_from(thread: &Thread, from: usize) -> Vec<(ItemKind, &str, ItemState)> {
    thread.items[from..].iter().map(|item| (item.kind, item.text.as_str(), item.state)).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_turn_keeps_what_it_did_says_so_and_holds_the_message_waiting_until_the_users_next() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::from_millis(20)));
    let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    let send = |thread: ThreadId, text: &str| request::Send {
        agent: None,
        steer: None,
        thread,
        text: text.to_owned(),
        send_id: SendId::new().unwrap(),
        selection: None,
        attachments: Vec::new(),
    };
    for text in ["First", "Second"] {
        client.send(send(thread.id, text)).await;
    }
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text.len() > 10)).await;

    client.send(request::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.follow_until(&mut thread, |thread| thread.running_turn.is_none()).await;
    client.send(send(thread.id, "Third")).await;
    client.send(request::Resume { thread: thread.id }).await;
    client.settle(&mut thread).await;

    let [first, cut, interruption, rest @ ..] = &items_from(&thread, 0)[..] else {
        panic!("not the message, the reply cut off, and the interruption: {thread:#?}");
    };
    assert_eq!(*first, (ItemKind::UserMessage, "First", Complete));
    assert!(cut.1.len() < REPLY.len() && REPLY.starts_with(cut.1), "not cut short: {cut:?}");
    assert_eq!((cut.0, cut.2), (ItemKind::AssistantText, Failed));
    assert_eq!((interruption.0, interruption.2), (ItemKind::Interruption, Complete));
    let answered = |text| [(ItemKind::UserMessage, text, Complete), (ItemKind::AssistantText, REPLY, Complete)];
    assert_eq!(rest, [answered("Third"), answered("Second")].concat(), "the held message started before the next");
}

/// A client can only name the turn it saw running, which may have ended by the time the daemon reads it.
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupt_of_a_turn_that_is_not_running_changes_nothing() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::from_millis(5)));
    let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    for text in ["First", "Second"] {
        client
            .send(request::Send {
                agent: None,
                steer: None,
                thread: thread.id,
                text: text.to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })
            .await;
    }
    let second =
        |thread: &Thread| thread.waiting.iter().find(|message| message.text == "Second").map(|message| message.id);
    client.follow_until(&mut thread, |thread| second(thread).is_some()).await;
    let second = second(&thread).unwrap();

    client.send(request::Interrupt { thread: thread.id, turn: second }).await;
    client.follow_until(&mut thread, |thread| thread.running_turn == Some(second)).await;
    client.send(request::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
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

#[test]
fn a_message_still_waiting_when_the_daemon_stops_is_answered_once_it_comes_back() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents(Duration::from_millis(40)));
    let id = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client
            .send(request::Send {
                agent: None,
                steer: None,
                thread: thread.id,
                text: "First".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })
            .await;
        client
            .send(request::Send {
                agent: None,
                steer: None,
                thread: thread.id,
                text: "Second".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })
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
    first
        .send(request::Send {
            agent: None,
            steer: None,
            thread: thread.id,
            text: "Hi there".to_owned(),
            send_id,
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    loop {
        if let Some(Heard::Event { event: ThreadEvent::TextAppended { .. }, .. }) = first.message().await {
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

    let untimed = Thread { items: untimed(&seen.items), turn_ends: Default::default(), ..seen };
    assert_eq!(untimed, after_one_exchange(&thread, "Hi there", send_id));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_starts_on_the_agent_named_in_the_folder_given_with_its_links_resolved() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let folder = path.folder().join("folder");
    std::fs::create_dir_all(folder.join("real")).unwrap();
    std::os::unix::fs::symlink(folder.join("real"), folder.join("link")).unwrap();
    let mut client = Client::join(&path.0).await;

    let first = client.start("fails", folder.join("link").to_str().unwrap()).await;
    let second = client.start("test", &temp_folder()).await;
    let mut seen = first.clone();
    client.exchange(&mut seen, "First").await;
    client.exchange(&mut seen, "Second").await;
    let real = lithium_protocol::canonical(folder.join("real")).unwrap();

    let real = real.to_str().unwrap();
    assert_eq!(first, fresh(&first, "fails", real));
    assert_eq!(second, fresh(&second, "test", temp_folder()));
    assert_ne!(first.id, second.id);
    assert_eq!(seen.items.last().unwrap().text, format!("Working in {real}"), "the agent works elsewhere");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_names_no_agent_starts_the_thread_on_the_first_one_registered() {
    let path = SocketPath::new();
    let agents = Agents::new()
        .register("panics", |folder, _| Box::new(Flaky::new(Break::Panics, folder)))
        .register("fails", |folder, _| Box::new(Flaky::new(Break::Fails, folder)));
    start_daemon(&path, agents);
    let mut client = Client::join(&path.0).await;

    let started = client
        .opened(request::Start {
            agent: None,
            selection: None,
            folder: temp_folder(),
            worktree: None,
            first: None,
            send_id: SendId::new().unwrap(),
        })
        .await;

    match started {
        Ok(thread) => assert_eq!(thread, fresh(&thread, "panics", temp_folder())),
        Err(failure) => panic!("the thread was not started: {}", failure.message),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_names_the_agents_the_one_a_start_that_names_none_is_on_first() {
    let path = SocketPath::new();
    let agents = Agents::new()
        .register("panics", |folder, _| Box::new(Flaky::new(Break::Panics, folder)))
        .register("fails", |folder, _| Box::new(Flaky::new(Break::Fails, folder)))
        .register("asks", |_, _| Box::new(Asking { waits: true }));
    start_daemon(&path, agents);
    let mut client = Client::join(&path.0).await;

    let workspace = client.workspace().await;

    assert_eq!(workspace.agents, ["panics", "asks", "fails"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_or_open_the_daemon_cannot_carry_out_is_refused_and_the_connection_goes_on() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let file = path.folder().join("not-a-folder");
    std::fs::write(&file, "").unwrap();
    let mut client = Client::join(&path.0).await;

    let mut reasons = Vec::new();
    for message in [
        ClientMessage::Start(request::Start {
            agent: Some("codex".to_owned()),
            selection: None,
            folder: temp_folder(),
            worktree: None,
            first: None,
            send_id: SendId::new().unwrap(),
        }),
        ClientMessage::Start(request::Start {
            agent: Some("test".to_owned()),
            selection: None,
            folder: "relative/path".to_owned(),
            worktree: None,
            first: None,
            send_id: SendId::new().unwrap(),
        }),
        ClientMessage::Start(request::Start {
            agent: Some("test".to_owned()),
            selection: None,
            folder: MISSING.to_owned(),
            worktree: None,
            first: None,
            send_id: SendId::new().unwrap(),
        }),
        ClientMessage::Start(request::Start {
            agent: Some("test".to_owned()),
            selection: None,
            folder: file.to_str().unwrap().to_owned(),
            worktree: None,
            first: None,
            send_id: SendId::new().unwrap(),
        }),
        ClientMessage::Open(request::Open { thread: ThreadId(41), held: None }),
    ] {
        let asked = client.send(message).await;
        let refused = client.reply(asked).await.read::<()>();
        reasons.push(refused.expect_err("expected a refusal").message);
    }
    let started = client.start("test", &temp_folder()).await;

    let expected = [
        "no agent named \"codex\"; it has asks, asks and leaves, fails, panics, test",
        "is not an absolute path",
        &format!("cannot open the folder {MISSING}"),
        "is not a folder",
        "no thread 41",
    ];
    for (reason, expected) in reasons.iter().zip(expected) {
        assert!(reason.contains(expected), "{reason:?} does not say {expected:?}");
    }
    assert_eq!(started, fresh(&started, "test", temp_folder()));
}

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

    client.write(&encode(&Hello { protocol: Hello::current().protocol + 1, capabilities: Vec::new() })).await;

    assert_eq!(decode::<Hello>(&client.line().await.unwrap()).unwrap(), Hello::current());
    assert_eq!(client.line().await, None);
}

/// An old app must be able to confirm a restart without applying any other change on incompatible terms.
#[tokio::test(flavor = "multi_thread")]
async fn recovery_across_machine_protocols_allows_updates_alone() {
    use lithium_protocol::machines::{MACHINES_VERSION, MachinesAnswer, MachinesHello, MachinesRequest, ReleaseAction};
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let mut client = Client::connect(&path.0).await;
    let opening = serde_json::json!({"machines": MACHINES_VERSION + 1, "capabilities": ["release_v1", "future"]});
    let status = MachinesRequest::Release { machine: None, action: ReleaseAction::Status };
    client.write(&[encode(&opening), encode(&status), encode(&MachinesRequest::List)].concat()).await;
    decode::<Hello>(&client.line().await.unwrap()).unwrap();
    decode::<MachinesHello>(&client.line().await.unwrap()).unwrap();
    let answer: MachinesAnswer = decode(&client.line().await.expect("update status")).unwrap();
    assert!(matches!(answer, MachinesAnswer::Release { .. }));
    assert_eq!(client.line().await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_daemon_cannot_take_the_socket_of_a_running_one() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));

    let second = LocalSocket::bind(&path.0);

    assert_eq!(second.err().map(|error| error.kind()), Some(io::ErrorKind::AddrInUse));
    let (_client, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    assert_eq!(thread, fresh(&thread, "test", temp_folder()));
}

/// Who may connect is the kernel's report of the peer, so a directory others can enter is no reason to refuse.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_daemon_listens_at_a_socket_in_a_directory_others_can_enter() {
    use std::os::unix::fs::PermissionsExt;
    let path = SocketPath::new();
    let directory = path.folder();
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755)).unwrap();

    start_daemon(&path, agents(Duration::ZERO));

    let (_client, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    assert_eq!(thread, fresh(&thread, "test", temp_folder()));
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

/// A thread whose agent this daemon lacks may belong to a daemon that has it, so loading must not touch its file.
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
        let refused = client.opened(request::Open { thread: orphan.id, held: None }).await;
        let mut thread = client.open(kept.id).await;
        client.exchange(&mut thread, "Two").await;
        (refused, thread)
    });

    assert!(refused.is_err(), "the orphan was opened: {refused:?}");
    assert_eq!(std::fs::read_to_string(&orphan_file).unwrap(), contents, "the orphan's file was changed");
    assert_eq!(answered.items.last().unwrap().text, REPLY);
}

/// The list is too long to know by heart, so a thread the daemon does not load would otherwise go missing unsaid.
#[test]
fn a_list_says_which_stored_threads_the_daemon_did_not_load_and_why() {
    let path = SocketPath::new();
    let first =
        Run::start(&path, agents(Duration::ZERO).register("gone", |_, _| Box::new(TestAgent::new(Duration::ZERO))));
    let [loaded, damaged, newer, orphan] = first.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut threads = Vec::new();
        for agent in ["test", "test", "test", "gone"] {
            let mut thread = client.start(agent, &temp_folder()).await;
            client.exchange(&mut thread, "One").await;
            threads.push(thread.id);
        }
        threads.try_into().unwrap()
    });
    first.stop();
    let file = |id: ThreadId| path.state().join("threads").join(format!("{}.jsonl", id.0));
    let rewrite = |id, line: usize, change: &dyn Fn(&str) -> String| {
        let contents = std::fs::read_to_string(file(id)).unwrap();
        let mut lines: Vec<String> = contents.lines().map(str::to_owned).collect();
        assert!(lines.len() > line + 1, "the line changed would be the last: {contents}");
        lines[line] = change(&lines[line]);
        std::fs::write(file(id), lines.join("\n") + "\n").unwrap();
    };
    rewrite(damaged, 1, &|_| "{\"type\": not json".to_owned());
    let version = |version| format!("\"version\":{version},");
    rewrite(newer, 0, &|header| header.replace(&version(THREAD_VERSION), &version(THREAD_VERSION + 1)));

    let second = Run::start(&path, agents(Duration::ZERO));
    let (listed, mut not_loaded) = second.block_on(async {
        let workspace = Client::join(&path.0).await.workspace().await;
        let listed: Vec<_> = workspace.threads.iter().map(|thread| thread.id).collect();
        (listed, workspace.not_loaded)
    });

    assert_eq!(listed, [loaded]);
    not_loaded.sort_unstable_by(|one, other| one.file.cmp(&other.file));
    let said = |id, why| ThreadNotLoaded { file: file(id).display().to_string(), why };
    let mut expected = vec![
        said(damaged, NotLoadedReason::Unreadable),
        said(newer, NotLoadedReason::Newer),
        said(orphan, NotLoadedReason::NoAgent),
    ];
    expected.sort_unstable_by(|one, other| one.file.cmp(&other.file));
    assert_eq!(not_loaded, expected);
}

#[test]
fn a_daemon_killed_mid_reply_comes_back_with_the_turn_failed_and_what_it_wrote_kept_and_answers_again() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents(Duration::from_millis(40)));
    let id = first.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client
            .send(request::Send {
                agent: None,
                steer: None,
                thread: thread.id,
                text: "Hi".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })
            .await;
        // Well past the first second of the reply, which the daemon writes while the rest streams.
        let mut written = 0;
        while written < REPLY.len() * 3 / 4 {
            if let Some(Heard::Event { event: ThreadEvent::TextAppended { text, .. }, .. }) = client.message().await {
                written += text.len();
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

struct Attaching {
    turns: usize,
}

impl Agent for Attaching {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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
fn content_an_agent_hands_over_is_referred_to_from_the_conversation_kept_once_and_read_back_whole() {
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
                Attachment::Stored { sha256, .. } | Attachment::File { sha256, .. } => Some(sha256.to_string()),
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
    let Attachment::Stored { sha256, .. } = first_reply[1] else { unreachable!("matched above") };
    let read = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        client.call(request::Content { sha256 }).await
    });
    let text = "turn 1 output\n".repeat(1_000);
    assert_eq!(read, Ok(Bytes(text.into_bytes())), "the output is not read back whole");
}

/// Starts a turn by itself each time `bell` rings, as Claude does when a background task of its own finishes.
struct Waking {
    bell: Arc<Notify>,
    fails: bool,
}

impl Agent for Waking {
    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let opened = match start {
                TurnStart::Message(prompt) => format!("Answering {prompt}"),
                TurnStart::Woke if self.fails => return Err(TurnFailed("The task's output was lost.".to_owned())),
                TurnStart::Woke => "Woken".to_owned(),
            };
            let reply = turn.start_item(ItemKind::AssistantText, &opened);
            turn.complete(reply);
            let request = turn.ask("Bash ls", None, None, AcceptedAnswers::default()).await;
            loop {
                match turn.from_user().await {
                    FromUser::Answer { request: answered, answer } if answered == request.id() => {
                        let reply = turn.start_item(ItemKind::AssistantText, &format!("{answer:?}"));
                        turn.complete(reply);
                        return Ok(());
                    }
                    FromUser::Interrupt => return Ok(()),
                    _ => {}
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

/// Canonical, as the daemon names folders.
fn folder_beside(path: &SocketPath, name: &str) -> String {
    let folder = path.folder().join(name);
    std::fs::create_dir_all(&folder).unwrap();
    lithium_protocol::canonical(folder).unwrap().into_os_string().into_string().unwrap()
}

fn summary(thread: &Thread, title: &str, state: ThreadState) -> ThreadSummary {
    ThreadSummary {
        id: thread.id,
        project: thread.project,
        started_by: thread.started_by,
        agent: thread.agent.clone(),
        folder: thread.folder.clone(),
        title: title.to_owned(),
        state,
        head: None,
        worktree: false,
        parent: None,
        handed_off_from: None,
        side_chat: false,
        unseen: false,
        place: Default::default(),
        titling: false,
        pull_request: None,
        issue_keys: Vec::new(),
        tasks_running: 0,
        commands_running: 0,
        activity: Box::new(lithium_protocol::activity::ThreadActivity {
            input: (state == ThreadState::Asking).then_some(lithium_protocol::activity::InputNeeded::Permission),
            ..Default::default()
        }),
        remote_children: Vec::new(),
        active: None,
        allowed: listed_allows(state),
    }
}

fn asking_summary(thread: &Thread, title: &str, item: ItemId) -> ThreadSummary {
    let mut summary = summary(thread, title, ThreadState::Asking);
    summary.activity.input_item = Some(item);
    summary
}

/// As the daemon lists a thread in that state, none of whose turns the user has seen.
fn listed_allows(state: ThreadState) -> Vec<Action> {
    let runs = matches!(state, ThreadState::Working | ThreadState::Asking);
    let allows = |action: &Action| match action {
        Action::Archive | Action::Settle | Action::ChangeProject => !runs,
        Action::Unarchive | Action::MarkUnread => false,
        _ => true,
    };
    Action::LISTED.into_iter().filter(allows).collect()
}

fn ended(summary: ThreadSummary) -> ThreadSummary {
    ThreadSummary { unseen: true, ..summary }
}

/// The daemon's clock gives it, so no test knows it beforehand.
fn unclocked(summaries: impl IntoIterator<Item = ThreadSummary>) -> Vec<ThreadSummary> {
    summaries.into_iter().map(|summary| ThreadSummary { active: None, ..summary }).collect()
}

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
        .send(request::Send {
            agent: None,
            steer: None,
            thread: asking.id,
            text: "Take notes".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    client.follow_until(&mut asking, |thread| pending(thread).is_some()).await;

    let mut watcher = Client::join(&path.0).await;
    let listed = watcher.list().await;
    let mut fresh = client.start("test", &elsewhere).await;
    client.exchange(&mut fresh, "Another").await;
    let request = pending(&asking).unwrap();
    client.send(request::Answer { thread: asking.id, item: request, answer: Answer::Allow }).await;
    client.settle(&mut asking).await;
    let mut changes = Vec::new();
    for _ in 0..5 {
        changes.push(watcher.listed().await);
    }

    assert_eq!(
        unclocked(listed),
        [
            ended(summary(&idle, "Say hello", ThreadState::Idle)),
            ended(summary(&failed, "Break", ThreadState::Failed)),
            asking_summary(&asking, "Take notes", request),
        ]
    );
    assert_eq!(
        unclocked(changes),
        [
            summary(&fresh, "", ThreadState::Idle),
            summary(&fresh, "Another", ThreadState::Working),
            ended(summary(&fresh, "Another", ThreadState::Idle)),
            summary(&asking, "Take notes", ThreadState::Working),
            ended(summary(&asking, "Take notes", ThreadState::Idle)),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_shows_a_thread_unseen_from_when_its_turn_ends_until_it_is_seen_and_again_once_marked_unread() {
    let path = SocketPath::new();
    start_daemon(&path, agents(Duration::ZERO));
    let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    client.exchange(&mut thread, "Hi").await;
    let mut watcher = Client::join(&path.0).await;
    let listed = watcher.list().await;

    client.send(request::Seen { thread: thread.id, turn: thread.ended.unwrap() }).await;
    let seen = watcher.listed().await;
    client.send(request::MarkUnread { thread: thread.id }).await;
    let marked = watcher.listed().await;

    assert_eq!(unclocked(listed), [ended(summary(&thread, "Hi", ThreadState::Idle))]);
    assert_eq!((seen.unseen, marked.unseen), (false, true));
}

/// Each step waits on the other thread's agent, so two such turns end only if both run at once.
struct Relay {
    leads: bool,
    from_other: tokio::sync::mpsc::UnboundedReceiver<()>,
    to_other: tokio::sync::mpsc::UnboundedSender<()>,
}

const RELAY_STEPS: usize = 6;

impl Agent for Relay {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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

fn waking(bell: &Arc<Notify>) -> Agents {
    let (rings, rings_too) = (bell.clone(), bell.clone());
    Agents::new()
        .register("wakes", move |_, _| Box::new(Waking { bell: rings.clone(), fails: false }))
        .register("wakes and fails", move |_, _| Box::new(Waking { bell: rings_too.clone(), fails: true }))
}

async fn asking(client: &mut Client, thread: &mut Thread) -> ItemId {
    client.follow_until(thread, |thread| pending(thread).is_some()).await;
    thread.running_turn.expect("a request waits outside a turn")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_the_agent_starts_by_itself_runs_as_any_turn_and_a_message_sent_meanwhile_waits_for_its_own() {
    let (path, bell) = (SocketPath::new(), Arc::new(Notify::new()));
    start_daemon(&path, waking(&bell));
    let (mut client, mut thread) = Client::with_thread(&path.0, "wakes", &temp_folder()).await;

    bell.notify_one();
    let woken = asking(&mut client, &mut thread).await;
    client
        .send(request::Send {
            agent: None,
            steer: None,
            thread: thread.id,
            text: "Second".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    client.follow_until(&mut thread, |thread| !thread.waiting.is_empty()).await;
    let id = thread.id;
    let answer = |item, answer| request::Answer { thread: id, item, answer };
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

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_the_agent_starts_by_itself_is_interrupted_by_naming_what_opened_it() {
    let (path, bell) = (SocketPath::new(), Arc::new(Notify::new()));
    start_daemon(&path, waking(&bell));
    let (mut client, mut thread) = Client::with_thread(&path.0, "wakes", &temp_folder()).await;
    bell.notify_one();
    let woken = asking(&mut client, &mut thread).await;

    client.send(request::Interrupt { thread: thread.id, turn: woken }).await;
    client.settle(&mut thread).await;

    let items = answered(&thread);
    assert!(
        matches!(
            items[2..],
            [(ItemKind::PermissionRequest, "Bash ls", Failed, None), (ItemKind::Interruption, _, Complete, None),]
        ),
        "{items:?}"
    );
}

async fn allow_and_settle(client: &mut Client, thread: &mut Thread) -> ItemId {
    asking(client, thread).await;
    let item = pending(thread).unwrap();
    client.send(request::Answer { thread: thread.id, item, answer: Answer::Allow }).await;
    client.settle(thread).await;
    item
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_follows_each_turn_the_agent_starts_by_itself_and_keeps_the_first_messages_title() {
    use ThreadState::{Failed, Idle, Working};
    let (path, bell) = (SocketPath::new(), Arc::new(Notify::new()));
    start_daemon(&path, waking(&bell));
    let mut watcher = Client::join(&path.0).await;
    assert_eq!(watcher.list().await, []);
    let (mut client, mut thread) = Client::with_thread(&path.0, "wakes", &temp_folder()).await;

    client
        .send(request::Send {
            agent: None,
            steer: None,
            thread: thread.id,
            text: "\n  Ring the bell  \nand more".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    let first = allow_and_settle(&mut client, &mut thread).await;
    bell.notify_one();
    let second = allow_and_settle(&mut client, &mut thread).await;
    let mut changes = Vec::new();
    for _ in 0..9 {
        changes.push(watcher.listed().await);
    }

    let title = "Ring the bell";
    let mut expected = vec![summary(&thread, "", Idle)];
    for item in [first, second] {
        expected.extend([
            summary(&thread, title, Working),
            asking_summary(&thread, title, item),
            summary(&thread, title, Working),
            ended(summary(&thread, title, Idle)),
        ]);
    }
    assert_eq!(
        unclocked(changes),
        expected,
        "the woken turn did not move the thread in the list as a message's turn does"
    );

    let (path, bell) = (SocketPath::new(), Arc::new(Notify::new()));
    start_daemon(&path, waking(&bell));
    let mut watcher = Client::join(&path.0).await;
    watcher.list().await;
    let (mut client, mut thread) = Client::with_thread(&path.0, "wakes and fails", &temp_folder()).await;

    bell.notify_one();
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    client.settle(&mut thread).await;
    client
        .send(request::Send {
            agent: None,
            steer: None,
            thread: thread.id,
            text: "After the wake".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    let request = allow_and_settle(&mut client, &mut thread).await;
    let mut changes = Vec::new();
    for _ in 0..7 {
        changes.push(watcher.listed().await);
    }

    let title = "After the wake";
    let expected = vec![
        summary(&thread, "", Idle),
        summary(&thread, "", Working),
        ended(summary(&thread, "", Failed)),
        summary(&thread, title, Working),
        asking_summary(&thread, title, request),
        summary(&thread, title, Working),
        ended(summary(&thread, title, Idle)),
    ];
    assert_eq!(unclocked(changes), expected, "a woken turn that failed did not show as failed, or took the title");
}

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

struct Questioning;

impl Agent for Questioning {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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

#[test]
fn questions_and_their_replies_come_back_after_a_restart_and_those_asking_as_it_stopped_end_unanswered() {
    let path = SocketPath::new();
    let questioning = || Agents::new().register("questions", |_, _| Box::new(Questioning));
    let first = Run::start(&path, questioning());
    let id = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "questions", &temp_folder()).await;
        client
            .send(request::Send {
                agent: None,
                steer: None,
                thread: thread.id,
                text: "Pick one".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })
            .await;
        let asking = |thread: &Thread| {
            let open = |item: &&Item| item.kind == ItemKind::Question && item.state == ItemState::Open;
            thread.items.iter().find(open).map(|item| item.id)
        };
        client.follow_until(&mut thread, |thread| asking(thread).is_some()).await;
        let item = asking(&thread).unwrap();
        client.send(request::Reply { thread: thread.id, item, first: 0, replies: vec![Reply::Chose(vec![1])] }).await;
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

fn relays() -> Agents {
    let ((to_led, from_lead), (to_lead, from_led)) =
        (tokio::sync::mpsc::unbounded_channel(), tokio::sync::mpsc::unbounded_channel());
    let halves = std::sync::Mutex::new(vec![
        Relay { leads: false, from_other: from_lead, to_other: to_lead },
        Relay { leads: true, from_other: from_led, to_other: to_led },
    ]);
    Agents::new().register("relay", move |_, _| Box::new(halves.lock().unwrap().pop().expect("two relays")))
}

async fn follow_all_until(client: &mut Client, threads: &mut [&mut Thread], until: impl Fn(&Thread) -> bool) {
    while !threads.iter().all(|thread| until(thread)) {
        match client.message().await {
            Some(Heard::Event { thread: id, event }) => {
                let thread = threads.iter_mut().find(|thread| thread.id == id).expect("an event of a thread followed");
                thread.apply(&event);
            }
            other => panic!("expected an event, got {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_threads_run_turns_at_once_each_making_progress_while_the_other_is_mid_turn() {
    let path = SocketPath::new();
    start_daemon(&path, relays());
    let mut client = Client::join(&path.0).await;
    let mut first = client.start("relay", &temp_folder()).await;
    let mut second = client.start("relay", &temp_folder()).await;

    for thread in [&first, &second] {
        client
            .send(request::Send {
                agent: None,
                steer: None,
                thread: thread.id,
                text: "Relay".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })
            .await;
    }
    let mut switching = Client::join(&path.0).await;
    let mut opened_first = switching.open(first.id).await;
    let opening = switching.send(request::Open { thread: second.id, held: None }).await;
    let mut opened_second = switching.first_of(opening).await.expect("the second thread was not opened");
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

/// A client that reads slowly has events of the thread still to come when it leaves. Told after the thread is opened
/// again, whose answer holds them already, each would be applied a second time.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_left_by_a_client_behind_on_its_events_and_opened_again_is_told_nothing_twice() {
    let path = SocketPath::new();
    start_daemon(&path, relays());
    let mut behind = Client::join(&path.0).await;
    let mut followed = behind.start("relay", &temp_folder()).await;
    let thread = followed.id;
    let mut sender = Client::join(&path.0).await;
    let message = |text: String| request::Send {
        agent: None,
        steer: None,
        thread,
        text,
        send_id: SendId::new().unwrap(),
        selection: None,
        attachments: Vec::new(),
    };

    // The relay writes its first step and then waits on another thread's, which never runs, so the turn says nothing
    // more and every later message waits. Together they are more than a socket holds unread, so the daemon still has
    // some to send the client that reads none of them.
    sender.send(message("Relay".to_owned())).await;
    let held = |thread: &Thread| thread.items.last().is_some_and(|reply| reply.text == "0 ");
    follow_all_until(&mut behind, &mut [&mut followed], held).await;
    for _ in 0..24 {
        sender.send(message("x".repeat(1 << 19))).await;
    }
    assert_eq!(sender.open(thread).await.waiting.len(), 24);
    let left = behind.stream_of(thread);
    behind.send(request::LeaveStream { stream: left }).await;
    let opening = behind.send(request::Open { thread, held: None }).await;
    let opened_again = behind.first_of(opening).await.expect("the thread was not opened again");
    sender.send(message("Last".to_owned())).await;
    let next = behind.streamed::<request::Open>(opening).await;
    let mut ended = None;
    while ended.is_none() {
        if let Streamed::End(end) = behind.streamed::<request::Open>(left).await {
            ended = Some(end);
        }
    }

    assert_eq!(opened_again.waiting.len(), 24);
    assert!(
        matches!(&next, Streamed::Item(ThreadUpdate::Event { event: ThreadEvent::MessageWaiting { text, .. } }) if text == "Last"),
        "the thread opened again began elsewhere than where the daemon held it: {next:?}"
    );
    assert_eq!(ended, Some(Ended::Left), "the stream left did not end as left");
}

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
            .send(request::Send {
                agent: None,
                steer: None,
                thread: asking.id,
                text: "Take notes".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })
            .await;
        client.follow_until(&mut asking, |thread| pending(thread).is_some()).await;
        let mut working = client.start("test", &temp_folder()).await;
        client
            .send(request::Send {
                agent: None,
                steer: None,
                thread: working.id,
                text: "Stream".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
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
    // A turn the stop cut off ended at it, by the daemon's clock, so the thread counts from a time no test knows.
    let stopped_in = |(summary, after): (&ThreadSummary, &ThreadSummary)| match summary.state {
        Asking | Working => ThreadSummary {
            state: Failed,
            unseen: true,
            activity: Default::default(),
            allowed: listed_allows(Failed),
            active: after.active,
            ..summary.clone()
        },
        _ => summary.clone(),
    };
    assert_eq!(after, before.iter().zip(&after).map(stopped_in).collect::<Vec<_>>());
    assert_eq!(
        carried_on.items.iter().map(|item| item.text.as_str()).collect::<Vec<_>>(),
        ["First", REPLY, "Again", REPLY]
    );
    let working = ThreadSummary { state: Working, unseen: false, allowed: listed_allows(Working), ..after[0].clone() };
    let carrying_on = [working, after[0].clone()];
    assert_eq!(unclocked(listed), unclocked(carrying_on), "the list did not follow the thread carrying on");
}
