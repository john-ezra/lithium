//! A thread whose file cannot be written, served over a real socket with its state on a real disk. The write fails
//! because the process may not grow a file past a limit, which applies to the whole process, so this test has its
//! own.

mod client;

use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{ClientMessage, DaemonMessage, ItemKind, ItemState, Thread, ThreadEvent};
use nullcoded::{Agents, REPLY, TestAgent};
use std::time::Duration;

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

fn agents() -> Agents {
    Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::from_millis(5))))
}

/// The kinds, texts, and states of the items from the `from`th on.
fn items(thread: &Thread, from: usize) -> Vec<(ItemKind, &str, ItemState)> {
    thread.items[from..].iter().map(|item| (item.kind, item.text.as_str(), item.state)).collect()
}

#[test]
fn a_thread_that_cannot_be_saved_takes_no_new_message_until_it_can_and_then_loses_nothing() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let thread = run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        let file = path.state().join("threads").join(format!("{}.jsonl", thread.id.0));
        client.send(ClientMessage::Send { thread: thread.id, text: "Saved too late".to_owned() }).await;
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
        client.exchange(&mut thread, "Refused").await;
        limit_file_size(None);
        client.exchange(&mut thread, "Saved").await;
        thread
    });
    run.stop();
    let reloaded = Run::start(&path, agents());
    let stored = reloaded.block_on(async { Client::join(&path.0).await.open(thread.id).await });

    use ItemKind::{AssistantText, Failure, UserMessage};
    use ItemState::Complete;
    assert_eq!(items(&thread, 0)[..2], [(UserMessage, "Saved too late", Complete), (AssistantText, REPLY, Complete)]);
    let [(UserMessage, "Refused", Complete), (Failure, why, Complete)] = items(&thread, 2)[..2] else {
        panic!("the message was not refused: {thread:#?}");
    };
    assert!(why.contains("cannot be saved") && why.contains("File too large"), "the refusal does not say why: {why}");
    assert_eq!(items(&thread, 4), [(UserMessage, "Saved", Complete), (AssistantText, REPLY, Complete)]);
    assert_eq!(stored, thread, "the thread's file lacks what happened while it could not be written");
}
