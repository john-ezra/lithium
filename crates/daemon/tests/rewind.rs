mod client;
mod repository;

use client::{Client, SocketPath, start_daemon};
use lithium_protocol::{
    ClientMessage, DaemonMessage, Diff, ItemId, ItemKind, NewWorktree, SendId, Thread, ThreadEvent,
};
use lithiumd::{Agent, Agents, Git, NotRewound, RewindFuture, Start, Turn, TurnFuture};
use repository::{git, repository, text};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// `refuses` stands for a provider refusing to rewind, as Codex does for a turn from before the daemon started. A
/// message that starts with "run" is answered with a tool call.
struct Writer {
    folder: PathBuf,
    rewound: Arc<Mutex<Vec<ItemId>>>,
    refuses: bool,
}

impl Agent for Writer {
    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        let mut ran = false;
        if let Start::Message(text) = start {
            std::fs::write(self.folder.join(format!("{text}.txt")), text).unwrap();
            ran = text.starts_with("run");
        }
        Box::pin(async move {
            turn.taken_up();
            if ran {
                let call = turn.start_item(ItemKind::ToolCall, "write");
                turn.complete(call);
            }
            Ok(())
        })
    }

    fn rewinds(&self) -> bool {
        true
    }

    fn rewind(&mut self, to: ItemId, _kept: usize) -> RewindFuture<'_> {
        if self.refuses {
            let refused = NotRewound::Failed("Codex could not take the conversation back".to_owned());
            return Box::pin(std::future::ready(Err(refused)));
        }
        self.rewound.lock().unwrap().push(to);
        Box::pin(std::future::ready(Ok(())))
    }
}

/// Asks again, since a turn's checkpoint may be made a moment after the turn ends.
async fn turn_paths(client: &mut Client, thread: &Thread, turn: ItemId) -> Vec<String> {
    for request in 1.. {
        client.send(ClientMessage::Diff { thread: thread.id, request, turn: Some(turn) }).await;
        let said: Result<Diff, String> = loop {
            match client.message().await.expect("the daemon answers") {
                DaemonMessage::Diff { diff, .. } => break Ok(diff),
                DaemonMessage::NoDiff { reason, .. } => break Err(reason),
                _ => {}
            }
        };
        match said {
            Ok(diff) => return diff.files.into_iter().map(|file| file.path).collect(),
            Err(reason) if reason.contains("no checkpoint") && request < 100 => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            Err(reason) => panic!("no diff of the turn: {reason}"),
        }
    }
    unreachable!()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_rewound_to_before_a_message_with_its_files_is_as_it_was_before_that_turn() {
    let path = SocketPath::new();
    let rewound = Arc::new(Mutex::new(Vec::new()));
    let told = rewound.clone();
    let agents = Agents::new().register("writer", move |folder, _| -> Box<dyn Agent> {
        Box::new(Writer { folder: folder.to_owned(), rewound: told.clone(), refuses: false })
    });
    start_daemon(&path, agents);
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let start = ClientMessage::Start {
        agent: Some("writer".to_owned()),
        folder: text(&project).to_owned(),
        worktree: Some(NewWorktree::default()),
        first: None,
        send_id: SendId::new().unwrap(),
    };
    client.send(start).await;
    let mut thread = loop {
        if let Some(DaemonMessage::Opened { thread }) = client.message().await {
            break thread;
        }
    };
    let folder = PathBuf::from(&thread.folder);
    client.exchange(&mut thread, "first").await;
    client.exchange(&mut thread, "second").await;
    let (first, second) = (thread.turns[0], thread.turns[1]);

    assert_eq!(turn_paths(&mut client, &thread, first).await, ["first.txt"]);
    assert_eq!(turn_paths(&mut client, &thread, second).await, ["second.txt"]);
    client.rewind(&mut thread, second, true).await;

    assert_eq!(*rewound.lock().unwrap(), [second]);
    assert_eq!(thread.turns, [first]);
    assert!(thread.items.iter().all(|item| item.text != "second"), "{:#?}", thread.items);
    assert_eq!(Client::join(&path.0).await.open(thread.id).await, thread, "another client sees it otherwise");
    assert!(folder.join("first.txt").exists());
    assert!(!folder.join("second.txt").exists(), "the file the rewound turn wrote is still there");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rewind_the_provider_refuses_leaves_the_files_and_what_the_user_staged() {
    let path = SocketPath::new();
    let agents = Agents::new().register("writer", |folder, _| -> Box<dyn Agent> {
        Box::new(Writer { folder: folder.to_owned(), rewound: Arc::default(), refuses: true })
    });
    start_daemon(&path, agents);
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let start = ClientMessage::Start {
        agent: Some("writer".to_owned()),
        folder: text(&project).to_owned(),
        worktree: Some(NewWorktree::default()),
        first: None,
        send_id: SendId::new().unwrap(),
    };
    client.send(start).await;
    let mut thread = loop {
        if let Some(DaemonMessage::Opened { thread }) = client.message().await {
            break thread;
        }
    };
    let folder = PathBuf::from(&thread.folder);
    client.exchange(&mut thread, "first").await;
    client.exchange(&mut thread, "second").await;
    turn_paths(&mut client, &thread, thread.turns[1]).await;
    std::fs::write(folder.join("first.txt"), "staged").unwrap();
    git(&folder, &["add", "first.txt"]);
    std::fs::write(folder.join("first.txt"), "unstaged").unwrap();

    client.send(ClientMessage::Rewind { thread: thread.id, message: thread.turns[1], files: true }).await;
    while !matches!(client.message().await.expect("the daemon answers"), DaemonMessage::NotRewound { .. }) {}

    assert_eq!(std::fs::read_to_string(folder.join("first.txt")).unwrap(), "unstaged");
    assert_eq!(git(&folder, &["show", ":first.txt"]), "staged", "what the user staged is gone");
    assert!(folder.join("second.txt").exists(), "the file the turn not rewound wrote is gone");
}

/// A restore puts the whole folder back, and would take with it what a side chat's tools changed there.
#[tokio::test(flavor = "multi_thread")]
async fn a_side_chat_keeps_its_thread_from_restoring_files_only_once_it_has_run_a_tool() {
    let path = SocketPath::new();
    let agents = Agents::new().register("writer", |folder, _| -> Box<dyn Agent> {
        Box::new(Writer { folder: folder.to_owned(), rewound: Arc::default(), refuses: false })
    });
    start_daemon(&path, agents);
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let start = ClientMessage::Start {
        agent: Some("writer".to_owned()),
        folder: text(&project).to_owned(),
        worktree: Some(NewWorktree::default()),
        first: None,
        send_id: SendId::new().unwrap(),
    };
    client.send(start).await;
    let mut thread = opened(&mut client).await;
    let folder = PathBuf::from(&thread.folder);
    client.exchange(&mut thread, "first").await;
    client.exchange(&mut thread, "second").await;
    client.send(ClientMessage::SideChat { thread: thread.id, send_id: SendId::new().unwrap() }).await;
    let mut chat = opened(&mut client).await;

    client.exchange(&mut chat, "asked").await;
    let second = thread.turns[1];
    client.rewind(&mut thread, second, true).await;
    let restored = !folder.join("second.txt").exists();
    client.exchange(&mut thread, "third").await;
    client.exchange(&mut chat, "run").await;
    client.send(ClientMessage::Rewind { thread: thread.id, message: thread.turns[1], files: true }).await;
    let refused = loop {
        match client.message().await.expect("the daemon answers") {
            DaemonMessage::NotRewound { reason, .. } => break reason,
            DaemonMessage::Event { event: ThreadEvent::Rewound { .. }, .. } => {
                panic!("rewound over a side chat's work")
            }
            _ => {}
        }
    };

    assert!(restored, "a side chat that only answered kept its thread's files from being restored");
    assert!(refused.contains("delete side chats you no longer need"), "{refused}");
    assert!(folder.join("third.txt").exists() && folder.join("run.txt").exists());
}

async fn opened(client: &mut Client) -> Thread {
    loop {
        if let Some(DaemonMessage::Opened { thread }) = client.message().await {
            return thread;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_deleted_takes_its_checkpoints_and_leaves_another_threads() {
    let path = SocketPath::new();
    let agents = Agents::new().register("writer", |folder, _| -> Box<dyn Agent> {
        Box::new(Writer { folder: folder.to_owned(), rewound: Arc::default(), refuses: false })
    });
    start_daemon(&path, agents);
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let mut started = Vec::new();
    for message in ["deleted", "kept"] {
        let send_id = SendId::new().unwrap();
        let start = ClientMessage::Start {
            agent: Some("writer".to_owned()),
            folder: text(&project).to_owned(),
            worktree: None,
            first: None,
            send_id,
        };
        client.send(start).await;
        let mut thread = loop {
            if let Some(DaemonMessage::Opened { thread }) = client.message().await {
                break thread;
            }
        };
        client.exchange(&mut thread, message).await;
        turn_paths(&mut client, &thread, thread.turns[0]).await;
        started.push((thread.id, format!("refs/lithium/checkpoints/{send_id}/")));
    }
    let [(deleted, deleted_refs), (_, kept_refs)] = &started[..] else { unreachable!() };
    let checkpoints = || git(&project, &["for-each-ref", "--format=%(refname)", "refs/lithium/checkpoints/"]);
    assert!(checkpoints().contains(deleted_refs.as_str()), "{}", checkpoints());

    client.send(ClientMessage::Delete { thread: *deleted, remove_worktree: false }).await;
    while !matches!(client.message().await.expect("the daemon answers"), DaemonMessage::Deleted { .. }) {}
    for _ in 0..250 {
        if !checkpoints().contains(deleted_refs.as_str()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let left = checkpoints();
    assert!(!left.contains(deleted_refs.as_str()), "the deleted thread's checkpoints are still there: {left}");
    assert_eq!(left, format!("{kept_refs}0\n{kept_refs}1"), "another thread's checkpoints went with it");
}

/// Holds the next checkpoint part way through staging, so the test acts during it without waiting on a clock. A filter
/// of the test's own settings, which Git runs on `mine.txt`, holds Git only while it stages into an index of the
/// daemon's own, as only a checkpoint does here.
struct HeldCheckpoint {
    folder: PathBuf,
    /// Held open so that what is written to it stays until the filter reads it.
    release: std::fs::File,
}

impl HeldCheckpoint {
    fn beside(path: &SocketPath) -> Self {
        let folder = repository::folder_beside(path, "held");
        for pipe in ["entered", "release"] {
            assert!(repository::known("mkfifo").arg(folder.join(pipe)).status().unwrap().success());
        }
        let release = std::fs::File::options().read(true).write(true).open(folder.join("release")).unwrap();
        let at = text(&folder);
        let filter = format!(
            "if [ -n \"$GIT_INDEX_FILE\" ] && rmdir '{at}/armed' 2>/dev/null; then\n  echo > '{at}/entered'\n  \
             read released < '{at}/release'\nfi\nexec cat\n"
        );
        std::fs::write(folder.join("filter.sh"), filter).unwrap();
        std::fs::write(folder.join("attributes"), "mine.txt filter=held\n").unwrap();
        let settings =
            format!("[core]\n\tattributesFile = {at}/attributes\n[filter \"held\"]\n\tclean = sh '{at}/filter.sh'\n");
        std::fs::write(folder.join("settings"), settings).unwrap();
        Self { folder, release }
    }

    fn git(&self) -> Git {
        Git::with_settings(self.folder.join("settings")).with_limit(client::HUNG)
    }

    /// Only the next checkpoint waits.
    fn arm(&self) {
        std::fs::create_dir(self.folder.join("armed")).unwrap();
    }

    async fn entered(&self) {
        let (entered, (read, reading)) = (self.folder.join("entered"), tokio::sync::oneshot::channel());
        // On a thread of its own, which is left behind should no checkpoint ever be made.
        std::thread::spawn(move || read.send(std::fs::read(entered)));
        let waited = tokio::time::timeout(client::HUNG, reading).await;
        waited.expect("no checkpoint was made before the turn").unwrap().unwrap();
    }

    fn release(&self) {
        use std::io::Write;
        (&self.release).write_all(b"\n").unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_stopped_as_its_checkpoint_is_made_is_never_given_to_its_agent() {
    let path = SocketPath::new();
    let held = HeldCheckpoint::beside(&path);
    let agents = Agents::new().register("writer", |folder, _| -> Box<dyn Agent> {
        Box::new(Writer { folder: folder.to_owned(), rewound: Arc::default(), refuses: false })
    });
    client::start_daemon_with(&path, agents, held.git());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let start = ClientMessage::Start {
        agent: Some("writer".to_owned()),
        folder: text(&project).to_owned(),
        worktree: Some(NewWorktree::default()),
        first: None,
        send_id: SendId::new().unwrap(),
    };
    client.send(start).await;
    let mut thread = loop {
        if let Some(DaemonMessage::Opened { thread }) = client.message().await {
            break thread;
        }
    };
    let folder = PathBuf::from(&thread.folder);
    std::fs::write(folder.join("mine.txt"), "the user's").unwrap();

    held.arm();
    let (text, send_id) = ("first".to_owned(), SendId::new().unwrap());
    let send =
        ClientMessage::Send { thread: thread.id, text, send_id, selection: None, steer: None, attachments: vec![] };
    client.send(send).await;
    held.entered().await;
    client.send(ClientMessage::Stop { thread: thread.id }).await;
    // The daemon takes what a client sends in order, so it has stopped the thread once it answers this rewind, which it
    // refuses.
    client.send(ClientMessage::Rewind { thread: thread.id, message: ItemId(u64::MAX), files: false }).await;
    loop {
        match client.message().await.expect("the daemon answers") {
            DaemonMessage::NotRewound { .. } => break,
            DaemonMessage::Event { thread: id, event } if id == thread.id => thread.apply(&event),
            other => panic!("expected the rewind refused, got {other:?}"),
        }
    }
    held.release();
    client.follow_until(&mut thread, |thread| !thread.turns.is_empty() && thread.running_turn.is_none()).await;

    assert!(thread.items.iter().any(|item| item.kind == ItemKind::Interruption), "{:#?}", thread.items);
    assert!(!folder.join("first.txt").exists(), "the agent was given the message after the stop");
}
