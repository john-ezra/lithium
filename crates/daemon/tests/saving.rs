//! A thread whose file cannot be written, served over a real socket with its state on a real disk. The write fails
//! because the process may not grow a file past a limit, which applies to the whole process, so this test has its
//! own.

mod client;

use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{ClientMessage, DaemonMessage, ItemKind, ItemState, SendId, Thread, ThreadEvent};
use nullcoded::{Agent, Agents, REPLY, Start, TestAgent, Turn, TurnFuture, WakeFuture};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

/// Lets this process grow no file past `bytes`, or any file at all with `None`. A write past the limit then fails
/// with `EFBIG` rather than end the process with `SIGXFSZ`.
fn limit_file_size(bytes: Option<u64>) {
    let limit = libc::rlimit { rlim_cur: bytes.unwrap_or(libc::RLIM_INFINITY), rlim_max: libc::RLIM_INFINITY };
    // SAFETY: both calls only change this process's own settings, from values that are valid for them.
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0, "{}", std::io::Error::last_os_error());
    }
}

/// The test agent, which also starts a turn by itself, saying `Woken`, each time `bell` rings.
struct Waking {
    answering: TestAgent,
    bell: Arc<Notify>,
}

impl Agent for Waking {
    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        match start {
            Start::Message(_) => self.answering.run_turn(start, turn),
            Start::Woke => Box::pin(async {
                let reply = turn.start_item(ItemKind::AssistantText, "Woken");
                turn.complete(reply);
                Ok(())
            }),
        }
    }

    fn wake(&mut self) -> WakeFuture<'_> {
        Box::pin(async {
            self.bell.notified().await;
            "The bell rang.".to_owned()
        })
    }
}

fn agents(bell: &Arc<Notify>) -> Agents {
    let bell = bell.clone();
    Agents::new().register("test", move |_, _| {
        Box::new(Waking { answering: TestAgent::new(Duration::from_millis(5)), bell: bell.clone() })
    })
}

/// The kinds, texts, and states of the items from the `from`th on.
fn items(thread: &Thread, from: usize) -> Vec<(ItemKind, &str, ItemState)> {
    thread.items[from..].iter().map(|item| (item.kind, item.text.as_str(), item.state)).collect()
}

/// A message sent while the file cannot be written is not taken, and its sender is told why; a turn the agent starts
/// by itself meanwhile is its own already, so it runs, and the file catches up on it once it can be written.
#[test]
fn a_thread_that_cannot_be_saved_takes_no_new_message_until_it_can_and_then_loses_nothing() {
    let (path, bell) = (SocketPath::new(), Arc::new(Notify::new()));
    let run = Run::start(&path, agents(&bell));
    let (thread, not_kept) = run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        let file = path.state().join("threads").join(format!("{}.jsonl", thread.id.0));
        client
            .send(ClientMessage::Send {
                thread: thread.id,
                text: "Saved too late".to_owned(),
                send_id: SendId::new().unwrap(),
            })
            .await;
        // Once the reply streams, the turn has been written up to its reply, and the rest fails to be.
        loop {
            let Some(DaemonMessage::Event { event, .. }) = client.message().await else { panic!("not an event") };
            thread.apply(&event);
            if matches!(event, ThreadEvent::TextAppended { .. }) {
                break;
            }
        }
        limit_file_size(Some(std::fs::metadata(&file).unwrap().len()));
        for event in client.events_until_turn_completes(thread.id).await {
            thread.apply(&event);
        }
        let refused = SendId::new().unwrap();
        client.send(ClientMessage::Send { thread: thread.id, text: "Refused".to_owned(), send_id: refused }).await;
        let not_kept = match client.message().await {
            Some(DaemonMessage::NotKept { send_id, reason, .. }) if send_id == refused => reason,
            other => panic!("the daemon did not say it could not keep the message: {other:?}"),
        };
        bell.notify_one();
        for event in client.events_until_turn_completes(thread.id).await {
            thread.apply(&event);
        }
        limit_file_size(None);
        client.exchange(&mut thread, "Saved").await;
        (thread, not_kept)
    });
    run.stop();
    let reloaded = Run::start(&path, agents(&bell));
    let stored = reloaded.block_on(async { Client::join(&path.0).await.open(thread.id).await });

    use ItemKind::{AssistantText, UserMessage, Wake};
    use ItemState::Complete;
    assert!(not_kept.contains("File too large"), "the daemon does not say why it did not take the message: {not_kept}");
    assert_eq!(items(&thread, 0)[..2], [(UserMessage, "Saved too late", Complete), (AssistantText, REPLY, Complete)]);
    assert_eq!(items(&thread, 2)[..2], [(Wake, "The bell rang.", Complete), (AssistantText, "Woken", Complete)]);
    assert_eq!(items(&thread, 4), [(UserMessage, "Saved", Complete), (AssistantText, REPLY, Complete)]);
    assert_eq!(stored, thread, "the thread's file lacks what happened while it could not be written");
}
