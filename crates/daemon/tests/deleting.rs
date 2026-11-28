//! Deleting a conversation, over the daemon's real socket, as the interface asks for it.

mod client;

use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{
    Attachment, Bytes, ClientMessage, DaemonMessage, ItemKind, SendId, Thread, ThreadEvent, ThreadId, ThreadSummary,
    Upload,
};
use nullcoded::{Agent, Agents, Start, TestAgent, Turn, TurnFuture};
use std::path::PathBuf;
use std::time::Duration;

/// The image every [`Attaching`] turn hands over, the same bytes each time.
fn image() -> Vec<u8> {
    (0..50_000u32).map(|n| (n % 251) as u8).collect()
}

/// An agent whose every turn replies with [`image`] attached.
struct Attaching;

impl Agent for Attaching {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let item = turn.start_item(ItemKind::AssistantText, "Here it is");
            turn.attach(&item, "image/png", image()).await.expect("keep the image");
            turn.complete(item);
            Ok(())
        })
    }
}

/// An agent whose every turn replies with what it read at each path it was pointed to for the files attached.
struct Reading;

impl Agent for Reading {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let mut read = Vec::new();
            for file in turn.attachments() {
                let bytes = std::fs::read(&file.path).unwrap_or_default();
                read.push(format!("{} {} {}", file.name, file.path.display(), bytes == image()));
            }
            let item = turn.start_item(ItemKind::AssistantText, &read.join("\n"));
            turn.complete(item);
            Ok(())
        })
    }
}

/// An agent whose turn starts a tool call and never ends.
struct Running;

impl Agent for Running {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let _call = turn.start_item(ItemKind::ToolCall, "Bash sleep 60");
            std::future::pending().await
        })
    }
}

fn agents() -> Agents {
    Agents::new()
        .register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO)))
        .register("attaching", |_, _| Box::new(Attaching))
        .register("running", |_, _| Box::new(Running))
        .register("reading", |_, _| Box::new(Reading))
}

fn thread_file(path: &SocketPath, thread: ThreadId) -> PathBuf {
    path.state().join("threads").join(format!("{}.jsonl", thread.0))
}

/// The names of the files in the state's `content` directory, sorted.
fn content_files(path: &SocketPath) -> Vec<String> {
    let entries = std::fs::read_dir(path.state().join("content")).unwrap();
    let mut files: Vec<String> = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    files.sort();
    files
}

/// Asks the daemon to delete `thread`, returning every message the client reads until the daemon answers.
async fn delete(client: &mut Client, thread: ThreadId) -> Vec<DaemonMessage> {
    client.send(ClientMessage::Delete { thread, remove_worktree: false }).await;
    let mut read = Vec::new();
    while !matches!(read.last(), Some(DaemonMessage::Deleted { .. } | DaemonMessage::Refused { .. })) {
        read.push(client.message().await.expect("the daemon answers the deletion"));
    }
    read
}

/// Reads until every message `wanted` holds of has been read, returning all that were.
async fn read_until(client: &mut Client, wanted: &[&dyn Fn(&DaemonMessage) -> bool]) -> Vec<DaemonMessage> {
    let mut read: Vec<DaemonMessage> = Vec::new();
    while !wanted.iter().all(|wanted| read.iter().any(wanted)) {
        read.push(client.message().await.expect("the daemon sends what the test waits for"));
    }
    read
}

/// The thread's stored image, from the snapshot `thread`.
fn stored_image(thread: &Thread) -> String {
    match &thread.items[1].attachments[..] {
        [Attachment::Stored { sha256, .. }] => sha256.to_string(),
        other => panic!("the reply's image was not stored: {other:?}"),
    }
}

/// A conversation deleted as its turn runs and another client has it open: the one that asked is answered, its
/// file is gone, and every client that followed the thread or the list is told so in turn, after the thread's last
/// event and its last summary, and keeps its connection, whatever it asks of the thread after.
#[test]
fn a_thread_deleted_as_its_turn_runs_is_gone_from_disk_and_each_client_following_it_is_told() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let (id, deleter, watcher, after) = run.block_on(async {
        let (mut deleter, thread) = Client::with_thread(&path.0, "running", &temp_folder()).await;
        let mut watcher = Client::join(&path.0).await;
        assert_eq!(watcher.list().await.len(), 1);
        watcher.open(thread.id).await;
        deleter
            .send(ClientMessage::Send {
                steer: None,
                thread: thread.id,
                text: "Run it".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })
            .await;
        let call = |message: &DaemonMessage| {
            matches!(
                message,
                DaemonMessage::Event { event: ThreadEvent::ItemStarted { kind: ItemKind::ToolCall, .. }, .. }
            )
        };
        let mut running = thread.clone();
        for message in read_until(&mut deleter, &[&call]).await {
            if let DaemonMessage::Event { event, .. } = message {
                running.apply(&event);
            }
        }
        read_until(&mut watcher, &[&call]).await;

        let mut deleter_read = delete(&mut deleter, thread.id).await;
        let gone = |message: &DaemonMessage| matches!(message, DaemonMessage::Gone { thread } if *thread == running.id);
        let unlisted =
            |message: &DaemonMessage| matches!(message, DaemonMessage::Unlisted { thread } if *thread == running.id);
        if !deleter_read.iter().any(gone) {
            deleter_read.extend(read_until(&mut deleter, &[&gone]).await);
        }
        let watcher_read = read_until(&mut watcher, &[&gone, &unlisted]).await;
        // Each asks what it may of the thread once it is gone, as a client that has yet to be told would.
        for client in [&mut deleter, &mut watcher] {
            client
                .send(ClientMessage::Send {
                    steer: None,
                    thread: running.id,
                    text: "After".to_owned(),
                    send_id: SendId::new().unwrap(),
                    selection: None,
                    attachments: Vec::new(),
                })
                .await;
            client.send(ClientMessage::Interrupt { thread: running.id, turn: running.running_turn.unwrap() }).await;
            client.send(ClientMessage::Open { thread: running.id }).await;
        }
        // Each is answered next, so nothing of the thread came after it was gone, and the connection is kept.
        let opened = [deleter.message().await, watcher.message().await];
        let listed = Client::join(&path.0).await.list().await;
        (running.id, deleter_read, watcher_read, (opened, listed))
    });
    run.stop();

    assert!(!thread_file(&path, id).exists(), "the deleted thread's file is still there");
    let deleted = deleter.contains(&DaemonMessage::Deleted { thread: id, not_removed: None });
    assert!(deleted, "the client that asked was not answered: {deleter:?}");
    for (who, read) in [("the client that asked", &deleter), ("the other client", &watcher)] {
        let gone = read.iter().position(|message| *message == DaemonMessage::Gone { thread: id }).unwrap();
        let events_after = read[gone..].iter().any(|message| matches!(message, DaemonMessage::Event { .. }));
        assert!(!events_after, "{who} was sent an event of the thread after it was gone: {read:?}");
    }
    let unlisted = watcher.iter().position(|message| *message == DaemonMessage::Unlisted { thread: id }).unwrap();
    let listed_after = watcher[unlisted..].iter().any(|message| matches!(message, DaemonMessage::Listed { .. }));
    assert!(!listed_after, "the other client was sent the thread's summary after it was unlisted: {watcher:?}");
    let (opened, listed) = after;
    for opened in opened {
        assert!(matches!(opened, Some(DaemonMessage::Refused { .. })), "the deleted thread was opened: {opened:?}");
    }
    assert_eq!(listed, Vec::<ThreadSummary>::new(), "the deleted thread is still listed");
}

/// A daemon started on the same state after a deletion has nothing of the thread: it lists none, opens none, and
/// gives a new thread another id than the deleted one's, though that was the highest, so a client still holding that
/// id is never shown another conversation under it.
#[test]
fn a_daemon_started_after_a_deletion_lists_nothing_of_the_thread_and_never_gives_its_id_again() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents());
    let deleted = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client.exchange(&mut thread, "Hello").await;
        let answer = delete(&mut client, thread.id).await;
        assert_eq!(answer.last(), Some(&DaemonMessage::Deleted { thread: thread.id, not_removed: None }));
        thread.id
    });
    first.stop();

    let second = Run::start(&path, agents());
    let (listed, opened, started) = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let listed = client.list().await;
        client.send(ClientMessage::Open { thread: deleted }).await;
        let opened = client.message().await;
        // Started on a connection of its own, as one that follows the list may hear of the thread before it opens.
        let started = Client::join(&path.0).await.start("test", &temp_folder()).await;
        (listed, opened, started)
    });
    second.stop();

    assert_eq!(listed, Vec::<ThreadSummary>::new(), "the deleted thread is listed");
    assert!(matches!(opened, Some(DaemonMessage::Refused { .. })), "the deleted thread was opened: {opened:?}");
    assert!(started.id.0 > deleted.0, "the deleted thread's id {deleted:?} was given again as {:?}", started.id);
}

/// The case the outline names. Two conversations show the same image, stored once. Deleting one leaves the image
/// for the other; deleting the other takes it. Whether the daemon was started again between the two makes no
/// difference.
#[test]
fn an_image_two_conversations_show_stays_until_both_are_deleted() {
    for restarted in [false, true] {
        let path = SocketPath::new();
        let mut run = Run::start(&path, agents());
        let (first, second, image) = run.block_on(async {
            let mut client = Client::join(&path.0).await;
            let mut threads = Vec::new();
            for _ in 0..2 {
                let mut thread = client.start("attaching", &temp_folder()).await;
                client.exchange(&mut thread, "Show me").await;
                threads.push(thread);
            }
            assert_eq!(stored_image(&threads[0]), stored_image(&threads[1]), "the same image is two files");
            let answer = delete(&mut client, threads[0].id).await;
            assert_eq!(answer.last(), Some(&DaemonMessage::Deleted { thread: threads[0].id, not_removed: None }));
            (threads[0].id, threads[1].id, stored_image(&threads[1]))
        });
        let after_first = content_files(&path);
        if restarted {
            run.stop();
            run = Run::start(&path, agents());
        }
        let shown = run.block_on(async {
            let mut client = Client::join(&path.0).await;
            let shown = stored_image(&client.open(second).await);
            let answer = delete(&mut client, second).await;
            assert_eq!(answer.last(), Some(&DaemonMessage::Deleted { thread: second, not_removed: None }));
            shown
        });
        run.stop();

        assert!(!thread_file(&path, first).exists() && !thread_file(&path, second).exists());
        let only_the_image = std::slice::from_ref(&image);
        assert_eq!(after_first, only_the_image, "restarted: {restarted}: the image went with the first conversation");
        assert_eq!(shown, image, "restarted: {restarted}");
        assert_eq!(content_files(&path), Vec::<String>::new(), "restarted: {restarted}: the image outlived both");
    }
}

/// A file the user attaches to a message is kept where the agent is pointed to it, under its name's extension so that
/// the agent reads it as the kind of file it is, shows with the message, and goes with its conversation.
#[test]
fn a_file_the_user_attached_is_where_the_agent_is_pointed_and_goes_with_its_conversation() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let (thread, kept) = run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "reading", &temp_folder()).await;
        let shot = Upload {
            name: "Shot.PNG".to_owned(),
            media_type: "image/png".to_owned(),
            bytes: Bytes(image()),
            pasted: false,
        };
        let (text, send_id) = ("Look".to_owned(), SendId::new().unwrap());
        client
            .send(ClientMessage::Send {
                steer: None,
                thread: thread.id,
                text,
                send_id,
                selection: None,
                attachments: vec![shot],
            })
            .await;
        for event in client.events_until_turn_completes(thread.id).await {
            thread.apply(&event);
        }
        let kept = content_files(&path);
        let answer = delete(&mut client, thread.id).await;
        assert_eq!(answer.last(), Some(&DaemonMessage::Deleted { thread: thread.id, not_removed: None }));
        (thread, kept)
    });
    run.stop();

    let [Attachment::File { name, sha256, size, .. }] = &thread.items[0].attachments[..] else {
        panic!("the message shows no file attached: {:?}", thread.items[0]);
    };
    assert_eq!((name.as_str(), *size), ("Shot.PNG", image().len() as u64));
    assert_eq!(kept, [format!("{sha256}.png")]);
    let at = path.state().join("content").join(&kept[0]);
    assert_eq!(thread.items[1].text, format!("Shot.PNG {} true", at.display()), "the agent was pointed elsewhere");
    assert_eq!(content_files(&path), Vec::<String>::new(), "the file outlived its conversation");
}

/// A daemon that stopped after a thread's file was removed, before the content only that thread referred to was,
/// leaves that content behind, and the next daemon to start removes it.
#[test]
fn content_left_by_a_thread_whose_file_is_gone_is_removed_when_the_daemon_starts() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents());
    let id = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "attaching", &temp_folder()).await;
        client.exchange(&mut thread, "Show me").await;
        thread.id
    });
    first.stop();
    let left = content_files(&path);
    std::fs::remove_file(thread_file(&path, id)).unwrap();

    let second = Run::start(&path, agents());
    // Once a client is answered the daemon has started, and its start is when it removes what no thread refers to.
    second.block_on(Client::join(&path.0));
    second.stop();

    assert_eq!(left.len(), 1, "the thread kept no image");
    assert_eq!(content_files(&path), Vec::<String>::new(), "the content of a thread whose file is gone stayed");
}

/// A thread this daemon does not have is not deleted, and the client is told why and keeps its connection.
#[test]
fn deleting_a_thread_the_daemon_does_not_have_is_refused_and_the_connection_kept() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let (answer, listed) = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let answer = delete(&mut client, ThreadId(7)).await;
        (answer, client.list().await)
    });
    run.stop();

    assert!(matches!(&answer[..], [DaemonMessage::Refused { .. }]), "{answer:?}");
    assert_eq!(listed, Vec::<ThreadSummary>::new());
}
