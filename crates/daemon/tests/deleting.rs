mod client;

use client::{Client, Heard, Run, SocketPath, temp_folder};
use lithium_protocol::{
    Attachment, Bytes, DaemonLine, Deleted, Failure, ItemKind, ReplyOf, SendId, Thread, ThreadEvent, ThreadId,
    ThreadSummary, Upload, WorkspaceUpdate, request,
};
use lithiumd::{Agent, Agents, TestAgent, Turn, TurnFuture, TurnStart};
use std::path::PathBuf;
use std::time::Duration;

fn image() -> Vec<u8> {
    (0..50_000u32).map(|n| (n % 251) as u8).collect()
}

struct Attaching;

impl Agent for Attaching {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let item = turn.start_item(ItemKind::AssistantText, "Here it is");
            turn.attach(&item, "image/png", image()).await.expect("keep the image");
            turn.complete(item);
            Ok(())
        })
    }
}

struct Reading;

impl Agent for Reading {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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

struct Running;

impl Agent for Running {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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

fn content_files(path: &SocketPath) -> Vec<String> {
    let entries = std::fs::read_dir(path.state().join("content")).unwrap();
    let mut files: Vec<String> = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    files.sort();
    files
}

/// What the client was told until the deletion was replied to, and the reply.
async fn delete(client: &mut Client, thread: ThreadId) -> (Vec<Heard>, Result<Deleted, Failure>) {
    let asked = request::Delete { thread, remove_worktree: false };
    let id = client.send(asked).await;
    let mut read = Vec::new();
    loop {
        match client.said().await.expect("the daemon answers the deletion") {
            DaemonLine::Reply(replied) if replied.request == id => {
                return (read, replied.read::<ReplyOf<request::Delete>>());
            }
            line => read.extend(client.hear(&line)),
        }
    }
}

const DELETED: Result<Deleted, Failure> = Ok(Deleted { not_removed: None });

async fn read_until(client: &mut Client, wanted: &[&dyn Fn(&Heard) -> bool]) -> Vec<Heard> {
    let mut read: Vec<Heard> = Vec::new();
    while !wanted.iter().all(|wanted| read.iter().any(wanted)) {
        read.push(client.message().await.expect("the daemon sends what the test waits for"));
    }
    read
}

fn stored_image(thread: &Thread) -> String {
    match &thread.items[1].attachments[..] {
        [Attachment::Stored { sha256, .. }] => sha256.to_string(),
        other => panic!("the reply's image was not stored: {other:?}"),
    }
}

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
            .send(request::Send {
                steer: None,
                thread: thread.id,
                text: "Run it".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })
            .await;
        let call = |message: &Heard| {
            matches!(message, Heard::Event { event: ThreadEvent::ItemStarted { kind: ItemKind::ToolCall, .. }, .. })
        };
        let mut running = thread.clone();
        for message in read_until(&mut deleter, &[&call]).await {
            if let Heard::Event { event, .. } = message {
                running.apply(&event);
            }
        }
        read_until(&mut watcher, &[&call]).await;

        let (mut deleter_read, deleted) = delete(&mut deleter, thread.id).await;
        assert_eq!(deleted, DELETED, "the client that asked was not answered");
        let gone = |message: &Heard| *message == Heard::Gone(running.id);
        let unlisted = |message: &Heard| *message == Heard::Workspace(WorkspaceUpdate::Unlisted { thread: running.id });
        if !deleter_read.iter().any(gone) {
            deleter_read.extend(read_until(&mut deleter, &[&gone]).await);
        }
        let watcher_read = read_until(&mut watcher, &[&gone, &unlisted]).await;
        // Each asks what a client not yet told of the deletion would.
        for client in [&mut deleter, &mut watcher] {
            client
                .send(request::Send {
                    steer: None,
                    thread: running.id,
                    text: "After".to_owned(),
                    send_id: SendId::new().unwrap(),
                    selection: None,
                    attachments: Vec::new(),
                })
                .await;
            client.send(request::Interrupt { thread: running.id, turn: running.running_turn.unwrap() }).await;
        }
        let mut opened = Vec::new();
        for client in [&mut deleter, &mut watcher] {
            opened.push(client.opened(request::Open { thread: running.id }).await);
        }
        let listed = Client::join(&path.0).await.list().await;
        (running.id, deleter_read, watcher_read, (opened, listed))
    });
    run.stop();

    assert!(!thread_file(&path, id).exists(), "the deleted thread's file is still there");
    for (who, read) in [("the client that asked", &deleter), ("the other client", &watcher)] {
        let gone = read.iter().position(|message| *message == Heard::Gone(id)).unwrap();
        let events_after = read[gone..].iter().any(|message| matches!(message, Heard::Event { .. }));
        assert!(!events_after, "{who} was sent an event of the thread after it was gone: {read:?}");
    }
    let unlisted = Heard::Workspace(WorkspaceUpdate::Unlisted { thread: id });
    let unlisted = watcher.iter().position(|message| *message == unlisted).unwrap();
    let listed_after =
        watcher[unlisted..].iter().any(|message| matches!(message, Heard::Workspace(WorkspaceUpdate::Listed { .. })));
    assert!(!listed_after, "the other client was sent the thread's summary after it was unlisted: {watcher:?}");
    let (opened, listed) = after;
    for opened in opened {
        assert!(opened.is_err(), "the deleted thread was opened: {opened:?}");
    }
    assert_eq!(listed, Vec::<ThreadSummary>::new(), "the deleted thread is still listed");
}

#[test]
fn a_daemon_started_after_a_deletion_lists_nothing_of_the_thread_and_never_gives_its_id_again() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents());
    let deleted = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client.exchange(&mut thread, "Hello").await;
        let (_, deleted) = delete(&mut client, thread.id).await;
        assert_eq!(deleted, DELETED);
        thread.id
    });
    first.stop();

    let second = Run::start(&path, agents());
    let (listed, opened, started) = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let listed = client.list().await;
        let opened = client.opened(request::Open { thread: deleted }).await;
        // On a connection of its own, as a client following the list may hear of the thread before it opens it.
        let started = Client::join(&path.0).await.start("test", &temp_folder()).await;
        (listed, opened, started)
    });
    second.stop();

    assert_eq!(listed, Vec::<ThreadSummary>::new(), "the deleted thread is listed");
    assert!(opened.is_err(), "the deleted thread was opened: {opened:?}");
    assert!(started.id.0 > deleted.0, "the deleted thread's id {deleted:?} was given again as {:?}", started.id);
}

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
            let (_, deleted) = delete(&mut client, threads[0].id).await;
            assert_eq!(deleted, DELETED);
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
            let (_, deleted) = delete(&mut client, second).await;
            assert_eq!(deleted, DELETED);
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

#[test]
fn a_file_the_user_attached_is_where_the_agent_is_pointed_is_read_by_its_hash_and_goes_with_its_conversation() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let (thread, kept, read) = run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "reading", &temp_folder()).await;
        let shot = Upload {
            name: "Shot.PNG".to_owned(),
            media_type: "image/png".to_owned(),
            bytes: Bytes(image()),
            pasted: false,
        };
        let (text, send_id) = ("Look".to_owned(), SendId::new().unwrap());
        client
            .send(request::Send {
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
        let read = match &thread.items[0].attachments[..] {
            [Attachment::File { sha256, .. }] => client.call(request::Content { sha256: *sha256 }).await.ok(),
            _ => None,
        };
        let (_, deleted) = delete(&mut client, thread.id).await;
        assert_eq!(deleted, DELETED);
        (thread, kept, read)
    });
    run.stop();

    let [Attachment::File { name, sha256, size, .. }] = &thread.items[0].attachments[..] else {
        panic!("the message shows no file attached: {:?}", thread.items[0]);
    };
    assert_eq!((name.as_str(), *size), ("Shot.PNG", image().len() as u64));
    assert_eq!(kept, [format!("{sha256}.png")]);
    assert_eq!(read, Some(Bytes(image())), "the file is not read back by its hash");
    let at = path.state().join("content").join(&kept[0]);
    assert_eq!(thread.items[1].text, format!("Shot.PNG {} true", at.display()), "the agent was pointed elsewhere");
    assert_eq!(content_files(&path), Vec::<String>::new(), "the file outlived its conversation");
}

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
    // A client being answered means the daemon has started, which is when it removes what no thread refers to.
    second.block_on(Client::join(&path.0));
    second.stop();

    assert_eq!(left.len(), 1, "the thread kept no image");
    assert_eq!(content_files(&path), Vec::<String>::new(), "the content of a thread whose file is gone stayed");
}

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

    assert!(matches!(&answer, (read, Err(_)) if read.is_empty()), "{answer:?}");
    assert_eq!(listed, Vec::<ThreadSummary>::new());
}
