//! A thread's checkpoints and its rewinding, served over a real Unix socket, as T3 Code keeps and rewinds them: each
//! turn's own changes, and a conversation taken back to before a message with its folder put back as it was then.

mod client;
mod repository;

use client::{Client, SocketPath, start_daemon};
use lithium_protocol::{ClientMessage, DaemonMessage, Diff, ItemId, NewWorktree, SendId, Thread};
use lithiumd::{Agent, Agents, Git, NotRewound, RewindFuture, Start, Turn, TurnFuture};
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

/// A `git` for a test's daemon whose next checkpoint, once [`Self::arm`]ed, stops in the middle of staging the folder
/// until the test lets it go on, so that the test acts while the checkpoint is being made without waiting on a clock.
/// It holds Git in a filter of the test's own settings, which Git runs on the file `mine.txt` as it stages it, having
/// listed by then what the folder holds; and only while Git stages into an index of the daemon's own, as a checkpoint
/// does and nothing else here.
struct HeldCheckpoint {
    folder: PathBuf,
    /// The pipe the filter waits on, held open so that what is written to it stays until the filter reads it.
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

    /// Has the next checkpoint wait, which only one does.
    fn arm(&self) {
        std::fs::create_dir(self.folder.join("armed")).unwrap();
    }

    /// Returns once the checkpoint is being made and waits.
    async fn entered(&self) {
        let (entered, (read, reading)) = (self.folder.join("entered"), tokio::sync::oneshot::channel());
        // On a thread of its own, which is left behind should no checkpoint ever be made.
        std::thread::spawn(move || read.send(std::fs::read(entered)));
        let waited = tokio::time::timeout(client::HUNG, reading).await;
        waited.expect("no checkpoint was made before the turn").unwrap().unwrap();
    }

    /// Lets the checkpoint that waits go on.
    fn release(&self) {
        use std::io::Write;
        (&self.release).write_all(b"\n").unwrap();
    }
}

/// A thread of the agent `writer` in a worktree of its own of a new repository beside the socket, with a file of the
/// user's in its folder that Git has yet to see, and that folder.
async fn thread_with_a_file(client: &mut Client, path: &SocketPath) -> (Thread, PathBuf) {
    let project = repository(path, "project");
    let start = ClientMessage::Start {
        agent: Some("writer".to_owned()),
        folder: text(&project).to_owned(),
        worktree: Some(NewWorktree { branch: None }),
        first: None,
        send_id: SendId::new().unwrap(),
    };
    client.send(start).await;
    let thread = loop {
        if let Some(DaemonMessage::Opened { thread }) = client.message().await {
            break thread;
        }
    };
    let folder = PathBuf::from(&thread.folder);
    std::fs::write(folder.join("mine.txt"), "as sent").unwrap();
    (thread, folder)
}

/// Sends `text` to `thread` and returns the message's id once it waits.
async fn send(client: &mut Client, thread: &mut Thread, text: &str) -> ItemId {
    let (thread_id, send_id) = (thread.id, SendId::new().unwrap());
    let (text, selection, attachments) = (text.to_owned(), None, Vec::new());
    client.send(ClientMessage::Send { thread: thread_id, text, send_id, selection, steer: None, attachments }).await;
    client.follow_until(thread, |thread| !thread.waiting.is_empty()).await;
    thread.waiting[0].id
}

/// Returns once the task that answers `thread` is between turns again, having applied the events that came meanwhile:
/// a rewind is answered only there, and this one, to before a message the thread never had, is refused.
async fn between_turns(client: &mut Client, thread: &mut Thread) {
    client.send(ClientMessage::Rewind { thread: thread.id, message: ItemId(u64::MAX), files: false }).await;
    loop {
        match client.message().await.expect("the daemon answers") {
            DaemonMessage::NotRewound { .. } => return,
            DaemonMessage::Event { thread: id, event } if id == thread.id => thread.apply(&event),
            other => panic!("expected the rewind refused, got {other:?}"),
        }
    }
}

fn writers() -> Agents {
    Agents::new().register("writer", |folder, _| -> Box<dyn Agent> {
        Box::new(Writer { folder: folder.to_owned(), rewound: Arc::default(), refuses: false })
    })
}

/// Stopped while the checkpoint before its turn is being made, a message stays held and its agent is not given it;
/// and the turn it gets once resumed starts from the folder as it is then, so that rewinding it with its files keeps
/// what the user made in the folder while the message was held.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_stopped_as_its_checkpoint_is_made_stays_held_and_its_turn_starts_from_the_folder_as_resumed() {
    let path = SocketPath::new();
    let held = HeldCheckpoint::beside(&path);
    client::start_daemon_with(&path, writers(), held.git());
    let mut client = Client::join(&path.0).await;
    let (mut thread, folder) = thread_with_a_file(&mut client, &path).await;

    held.arm();
    let first = send(&mut client, &mut thread, "first").await;
    held.entered().await;
    client.send(ClientMessage::Stop { thread: thread.id }).await;
    client.follow_until(&mut thread, |thread| thread.waiting[0].held).await;
    held.release();
    between_turns(&mut client, &mut thread).await;
    assert!(thread.waiting.first().is_some_and(|message| message.held), "the message did not stay held");
    std::fs::write(folder.join("made-while-held.txt"), "the user's").unwrap();
    client.send(ClientMessage::Resume { thread: thread.id }).await;
    client.follow_until(&mut thread, |thread| !thread.turns.is_empty() && thread.running_turn.is_none()).await;
    assert!(folder.join("first.txt").exists());

    client.rewind(&mut thread, first, true).await;

    assert!(!folder.join("first.txt").exists(), "the file the rewound turn wrote is still there");
    let kept = std::fs::read_to_string(folder.join("made-while-held.txt")).ok();
    assert_eq!(
        kept.as_deref(),
        Some("the user's"),
        "the rewind took away what the user made while the message was held"
    );
}

/// Edited while the checkpoint before its turn is being made, a message is given to its agent as edited, as the
/// conversation shows it.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_edited_as_its_checkpoint_is_made_is_given_to_the_agent_as_edited() {
    let path = SocketPath::new();
    let held = HeldCheckpoint::beside(&path);
    client::start_daemon_with(&path, writers(), held.git());
    let mut client = Client::join(&path.0).await;
    let (mut thread, folder) = thread_with_a_file(&mut client, &path).await;

    held.arm();
    let item = send(&mut client, &mut thread, "first").await;
    held.entered().await;
    client.send(ClientMessage::EditWaiting { thread: thread.id, item, text: "edited".to_owned() }).await;
    client.follow_until(&mut thread, |thread| thread.waiting[0].text == "edited").await;
    held.release();
    client.follow_until(&mut thread, |thread| !thread.turns.is_empty() && thread.running_turn.is_none()).await;

    assert!(thread.items.iter().any(|item| item.id == thread.turns[0] && item.text == "edited"), "{:#?}", thread.items);
    assert!(folder.join("edited.txt").exists(), "the agent was not given the message as edited");
    assert!(!folder.join("first.txt").exists(), "the agent was given the message as first sent");
}
