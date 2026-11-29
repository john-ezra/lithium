//! A thread's checkpoints and its rewinding, served over a real Unix socket, as T3 Code keeps and rewinds them: each
//! turn's own changes, and a conversation taken back to before a message with its folder put back as it was then.

mod client;
mod repository;

use client::{Client, SocketPath, start_daemon};
use nullcode_protocol::{ClientMessage, DaemonMessage, Diff, ItemId, NewWorktree, SendId, Thread};
use nullcoded::{Agent, Agents, NotRewound, RewindFuture, Start, Turn, TurnFuture};
use repository::{git, repository, text};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// An agent that writes, in each turn, a file of its folder named by the turn's message, and that can rewind, saying
/// to `rewound` what it was rewound to before, unless its provider `refuses`, as Codex does for a turn from before the
/// daemon started.
struct Writer {
    folder: PathBuf,
    rewound: Arc<Mutex<Vec<ItemId>>>,
    refuses: bool,
}

impl Agent for Writer {
    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        if let Start::Message(text) = start {
            std::fs::write(self.folder.join(format!("{text}.txt")), text).unwrap();
        }
        Box::pin(async move {
            turn.taken_up();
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

/// What the daemon says turn `turn` of `thread` changed, as a list of paths, once its checkpoint is made, which may be
/// a moment after the turn ends.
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

/// Rewound to before its second message, files too, a thread in a worktree of its own holds only its first turn, its
/// agent is told which turn it goes back to before, and its folder holds what it did when that first turn ended:
/// each turn's changes having been its own.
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
        worktree: Some(NewWorktree { branch: None }),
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

/// A rewind with files that the provider refuses leaves the folder as it is, the user's staged changes included, as
/// T3 Code leaves it, asking the provider first.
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
        worktree: Some(NewWorktree { branch: None }),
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

/// Deleted, a thread takes its checkpoints out of its folder's repository, as T3 Code does, and leaves another
/// thread's of the same folder there.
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
        started.push((thread.id, format!("refs/nullcode/checkpoints/{send_id}/")));
    }
    let [(deleted, deleted_refs), (_, kept_refs)] = &started[..] else { unreachable!() };
    let checkpoints = || git(&project, &["for-each-ref", "--format=%(refname)", "refs/nullcode/checkpoints/"]);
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
