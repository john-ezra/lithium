//! Renaming, pinning, settling, and archiving threads, over the daemon's real socket, as the interface asks for them.

mod client;

use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{ClientMessage, DaemonMessage, Organize, SendId, ThreadId, ThreadState};
use nullcoded::{Agents, TestAgent};
use std::time::Duration;

fn agents() -> Agents {
    Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO)))
}

/// Asks the daemon to make `change` to `thread`, and returns its answer, passing over the thread's events and the
/// list's changes that come meanwhile.
async fn organize(client: &mut Client, thread: ThreadId, change: Organize) -> DaemonMessage {
    client.send(ClientMessage::Organize { thread, change }).await;
    loop {
        match client.message().await {
            Some(DaemonMessage::Event { .. } | DaemonMessage::Listed { .. }) => {}
            Some(answer) => return answer,
            None => panic!("the daemon closed the connection"),
        }
    }
}

/// What the user gives a thread to be kept as is the thread's own, kept in its file, so a daemon that comes back
/// lists it as it was: renamed and pinned, or settled and archived.
#[test]
fn how_the_user_organized_a_thread_is_kept_and_listed_after_the_daemon_restarts() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents());
    let (renamed, archived) = first.block_on(async {
        let mut client = Client::join(&path.0).await;
        let (mut one, mut other) =
            (client.start("test", &temp_folder()).await, client.start("test", &temp_folder()).await);
        client.exchange(&mut one, "Fix the flaky test").await;
        client.exchange(&mut other, "Plan the release").await;
        let changes = [
            (one.id, Organize::Rename("  Flaky test  ".to_owned())),
            (one.id, Organize::Pin),
            (other.id, Organize::Pin),
            (other.id, Organize::Settle),
            (other.id, Organize::Archive),
        ];
        for (thread, change) in changes {
            assert_eq!(organize(&mut client, thread, change).await, DaemonMessage::Organized { thread });
        }
        (one.id, other.id)
    });
    first.stop();

    let second = Run::start(&path, agents());
    let listed = second.block_on(async { Client::join(&path.0).await.list().await });

    let renamed = listed.iter().find(|thread| thread.id == renamed).unwrap();
    let archived = listed.iter().find(|thread| thread.id == archived).unwrap();
    assert_eq!(renamed.title, "Flaky test");
    assert!(renamed.place.pinned.is_some() && renamed.place.settled.is_none(), "{renamed:?}");
    assert_eq!(archived.title, "Plan the release");
    assert!(archived.place.pinned.is_none(), "settling did not unpin it: {archived:?}");
    assert!(archived.place.settled.is_some() && archived.place.archived.is_some(), "{archived:?}");
}

/// A settled thread that takes a message is active again, as in T3 Code, so that its turn shows among the project's
/// active threads; an archived one takes no message until it is unarchived.
#[test]
fn a_settled_thread_sent_a_message_is_active_again_and_an_archived_one_takes_none() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.start("test", &temp_folder()).await;
        client.exchange(&mut thread, "Fix the flaky test").await;
        organize(&mut client, thread.id, Organize::Settle).await;
        organize(&mut client, thread.id, Organize::Archive).await;
        let send_id = SendId::new().unwrap();
        let text = "Once more".to_owned();
        client
            .send(ClientMessage::Send {
                thread: thread.id,
                text,
                send_id,
                selection: None,
                steer: None,
                attachments: Vec::new(),
            })
            .await;
        loop {
            match client.message().await {
                Some(DaemonMessage::NotKept { send_id: refused, .. }) if refused == send_id => break,
                Some(DaemonMessage::Event { .. }) => {}
                other => panic!("the archived thread took the message: {other:?}"),
            }
        }
        let archived = Client::join(&path.0).await.open(thread.id).await;
        organize(&mut client, thread.id, Organize::Unarchive).await;
        client.exchange(&mut thread, "Once more").await;
        let answered = Client::join(&path.0).await.open(thread.id).await;

        assert!(archived.place.settled.is_some() && archived.waiting.is_empty(), "{archived:?}");
        assert!(answered.place.settled.is_none() && answered.place.archived.is_none(), "{:?}", answered.place);
        assert_eq!(answered.items.iter().filter(|item| item.text == "Once more").count(), 1);
        assert_eq!(answered.state(), ThreadState::Idle);
    });
}
