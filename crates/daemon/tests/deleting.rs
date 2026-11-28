//! Deleting a conversation, over the daemon's real socket, as the interface asks for it.

mod client;

use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{
    Attachment, ClientMessage, DaemonMessage, ItemKind, SendId, Thread, ThreadEvent, ThreadId, ThreadSummary,
};
use nullcoded::{Agent, Agents, EndedFuture, Start, TestAgent, Turn, TurnFuture};
use std::path::{Path, PathBuf};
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

/// An agent that answers as the test agent does, of which something it started is not known to have ended once it
/// is stopped, as when a process outlives being killed.
struct Outliving(TestAgent);

impl Agent for Outliving {
    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        self.0.run_turn(start, turn)
    }

    fn ended(&self, _thread: ThreadId) -> EndedFuture {
        Box::pin(std::future::ready(false))
    }
}

fn agents() -> Agents {
    Agents::new()
        .register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO)))
        .register("attaching", |_, _| Box::new(Attaching))
        .register("running", |_, _| Box::new(Running))
        .register("outliving", |_, _| Box::new(Outliving(TestAgent::new(Duration::ZERO))))
}

fn thread_file(path: &SocketPath, thread: ThreadId) -> PathBuf {
    path.state().join("threads").join(format!("{}.jsonl", thread.0))
}

/// The names of the files in the state's `threads` directory, sorted.
fn thread_files(path: &SocketPath) -> Vec<String> {
    let entries = std::fs::read_dir(path.state().join("threads")).unwrap();
    let mut files: Vec<String> = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    files.sort();
    files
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
            .send(ClientMessage::Send { thread: thread.id, text: "Run it".to_owned(), send_id: SendId::new().unwrap() })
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

        let deleter_read = delete(&mut deleter, thread.id).await;
        let gone = |message: &DaemonMessage| matches!(message, DaemonMessage::Gone { thread } if *thread == running.id);
        let unlisted =
            |message: &DaemonMessage| matches!(message, DaemonMessage::Unlisted { thread } if *thread == running.id);
        let watcher_read = read_until(&mut watcher, &[&gone, &unlisted]).await;
        // Each asks what it may of the thread once it is gone, as a client that has yet to be told would.
        for client in [&mut deleter, &mut watcher] {
            client
                .send(ClientMessage::Send {
                    thread: running.id,
                    text: "After".to_owned(),
                    send_id: SendId::new().unwrap(),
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
    let deleted_at = deleter
        .iter()
        .position(|message| *message == DaemonMessage::Deleted { thread: id, ended: true, not_removed: None });
    assert!(deleted_at.is_some(), "the client that asked was not answered: {deleter:?}");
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

/// Whether `message` is about `thread`, as anything of a thread's own, or its place in the list, is, and an answer to a
/// request, a diff of its folder among them, is not.
fn about(message: &DaemonMessage, thread: ThreadId) -> bool {
    match message {
        DaemonMessage::Opened { thread: whole } | DaemonMessage::Snapshot { thread: whole } => whole.id == thread,
        DaemonMessage::Event { thread: id, .. }
        | DaemonMessage::Unlisted { thread: id }
        | DaemonMessage::Deleted { thread: id, .. }
        | DaemonMessage::Gone { thread: id }
        | DaemonMessage::NotKept { thread: id, .. } => *id == thread,
        DaemonMessage::Listed { thread: summary } => summary.id == thread,
        DaemonMessage::List { threads, .. } => threads.iter().any(|summary| summary.id == thread),
        // A terminal's messages are its own, which end with its own end, as a deleted thread's terminal's do.
        DaemonMessage::Terminal { .. } => false,
        DaemonMessage::Refused { .. }
        | DaemonMessage::Diff { .. }
        | DaemonMessage::NoDiff { .. }
        | DaemonMessage::Worktree { .. } => false,
    }
}

/// On the connection that asked, the answer to a deletion comes after everything of the thread, its last event and
/// its leaving the list, however much of them was waiting to be written, and nothing of the thread comes after it.
#[test]
fn nothing_of_a_thread_follows_the_answer_to_its_deletion() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let (id, read) = run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "running", &temp_folder()).await;
        client.list().await;
        // Nothing is read until the deletion is answered, so that the turn's events and summaries wait to be written.
        client
            .send(ClientMessage::Send { thread: thread.id, text: "Run it".to_owned(), send_id: SendId::new().unwrap() })
            .await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut read = delete(&mut client, thread.id).await;
        while let Ok(message) = tokio::time::timeout(Duration::from_millis(300), client.message()).await {
            read.push(message.expect("the connection is kept"));
        }
        (thread.id, read)
    });
    run.stop();

    let deleted = read.iter().position(|message| matches!(message, DaemonMessage::Deleted { .. }));
    let deleted = deleted.unwrap_or_else(|| panic!("the deletion was not answered: {read:?}"));
    let after: Vec<_> = read[deleted + 1..].iter().filter(|message| about(message, id)).collect();
    assert!(after.is_empty(), "the thread was spoken of after its deletion was answered: {after:?}\nin {read:?}");
    let before = &read[..deleted];
    assert!(before.contains(&DaemonMessage::Gone { thread: id }), "the thread's end did not come first: {read:?}");
    assert!(before.contains(&DaemonMessage::Unlisted { thread: id }), "its leaving the list did not: {read:?}");
}

/// A thread whose agent left something that is not known to have ended is deleted all the same, being off the disk by
/// then, and the answer says that not everything of it is known to have ended.
#[test]
fn a_deletion_says_when_something_the_agent_started_is_not_known_to_have_ended() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let (answers, file) = run.block_on(async {
        let mut answers = Vec::new();
        for agent in ["test", "outliving"] {
            let mut client = Client::join(&path.0).await;
            let mut thread = client.start(agent, &temp_folder()).await;
            client.exchange(&mut thread, "Hello").await;
            answers.push(delete(&mut client, thread.id).await.pop().map(|answer| (thread.id, answer)));
        }
        (answers, thread_files(&path))
    });
    run.stop();

    let [Some((ending, ended)), Some((outliving, outlived))] = &answers[..] else { panic!("{answers:?}") };
    assert_eq!(*ended, DaemonMessage::Deleted { thread: *ending, ended: true, not_removed: None });
    assert_eq!(*outlived, DaemonMessage::Deleted { thread: *outliving, ended: false, not_removed: None });
    assert_eq!(file, Vec::<String>::new(), "a thread not known to have ended was left on disk");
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
        assert_eq!(answer.last(), Some(&DaemonMessage::Deleted { thread: thread.id, ended: true, not_removed: None }));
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
            assert_eq!(
                answer.last(),
                Some(&DaemonMessage::Deleted { thread: threads[0].id, ended: true, not_removed: None })
            );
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
            assert_eq!(answer.last(), Some(&DaemonMessage::Deleted { thread: second, ended: true, not_removed: None }));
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

/// A name stored content could have, made of `digit` alone.
fn content_name(digit: char) -> String {
    std::iter::repeat_n(digit, 64).collect()
}

/// The state of `path` with a content file for each of `names`, and its `threads` directory, to put entries in.
fn state_holding(path: &SocketPath, names: &[&str]) -> PathBuf {
    let state = path.state();
    for name in names {
        std::fs::create_dir_all(state.join("content")).unwrap();
        std::fs::write(state.join("content").join(name), b"kept").unwrap();
    }
    let threads = state.join("threads");
    std::fs::create_dir_all(&threads).unwrap();
    threads
}

/// What puts an entry in the threads directory it is given.
type Making = dyn Fn(&Path);

/// Content no thread refers to is removed as the daemon starts only if every entry among the threads has been read
/// to see what it refers to. One that cannot be read, or is not a file, leaves what it refers to unknown, so nothing
/// is removed; a file not named as a thread is read all the same, and what it refers to is kept.
#[test]
fn content_is_removed_at_the_start_only_once_every_entry_among_the_threads_has_been_read() {
    use std::os::unix::fs::PermissionsExt;
    let (orphan, referred) = (content_name('a'), content_name('b'));
    let unreadable: [(&str, &Making); 5] = [
        ("a link to itself", &|threads| std::os::unix::fs::symlink("2.jsonl", threads.join("2.jsonl")).unwrap()),
        ("a link to a file", &|threads| {
            std::fs::write(threads.join("elsewhere"), b"").unwrap();
            std::os::unix::fs::symlink("elsewhere", threads.join("2.jsonl")).unwrap();
        }),
        ("a directory", &|threads| std::fs::create_dir(threads.join("2.jsonl")).unwrap()),
        ("a pipe", &|threads| {
            let fifo = std::ffi::CString::new(threads.join("2.jsonl").into_os_string().into_encoded_bytes()).unwrap();
            // SAFETY: mkfifo reads the path, a valid C string, and touches no other memory.
            assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        }),
        ("a file that cannot be read", &|threads| {
            std::fs::write(threads.join("2.jsonl"), b"").unwrap();
            std::fs::set_permissions(threads.join("2.jsonl"), std::fs::Permissions::from_mode(0o000)).unwrap();
        }),
    ];
    let mut wrong = Vec::new();
    for (what, make) in unreadable {
        let path = SocketPath::new();
        make(&state_holding(&path, &[&orphan]));
        let run = Run::start(&path, agents());
        run.block_on(Client::join(&path.0));
        run.stop();
        if content_files(&path) != [orphan.clone()] {
            wrong.push(format!("content was removed beside {what}"));
        }
    }
    let path = SocketPath::new();
    let threads = state_holding(&path, &[&orphan, &referred]);
    std::fs::write(threads.join("notes"), format!("{{\"sha256\":\"{referred}\"}}\n")).unwrap();
    let run = Run::start(&path, agents());
    run.block_on(Client::join(&path.0));
    run.stop();

    assert_eq!(wrong, Vec::<String>::new());
    assert_eq!(content_files(&path), [referred], "beside a file not named as a thread");
}

/// What the daemon loads, the sweep at its start keeps: a thread whose line names its image with a JSON escape, as
/// another writer of JSON may, still shows the image, and the image stays.
#[test]
fn an_image_a_thread_names_with_a_json_escape_is_kept_as_the_thread_still_shows_it() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents());
    let id = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "attaching", &temp_folder()).await;
        client.exchange(&mut thread, "Show me").await;
        thread.id
    });
    first.stop();
    let [image] = &content_files(&path)[..] else { panic!("not one image: {:?}", content_files(&path)) };
    let file = std::fs::read_to_string(thread_file(&path, id)).unwrap();
    let escaped = format!("\\u{:04x}{}", u32::from(image.as_bytes()[0]), &image[1..]);
    std::fs::write(thread_file(&path, id), file.replace(image.as_str(), &escaped)).unwrap();

    let second = Run::start(&path, agents());
    let shown = second.block_on(async { stored_image(&Client::join(&path.0).await.open(id).await) });
    second.stop();

    assert_eq!(&shown, image, "the thread no longer shows the image");
    assert_eq!(content_files(&path), std::slice::from_ref(image), "the image the thread shows was removed");
}
