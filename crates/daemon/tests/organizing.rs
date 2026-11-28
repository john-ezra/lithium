//! Renaming, pinning, settling, and archiving threads, over the daemon's real socket, as the interface asks for them,
//! and the titles the user's provider writes for them.

mod client;

use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{ClientMessage, DaemonMessage, Organize, Retitled, SendId, ThreadId, ThreadState, Writer};
use nullcoded::{Agents, TestAgent, Write, Writing};
use serde_json::json;
use std::sync::{Arc, Mutex};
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

/// A new thread is titled by the user's provider from its first message, as it is sent, the title taken as T3 Code
/// takes it, without the quotes around it; a later message titles it no more.
#[test]
fn a_new_thread_is_titled_from_its_first_message_and_from_no_later_one() {
    let path = SocketPath::new();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asking = asked.clone();
    let write: Write = Arc::new(move |writing: Writing| {
        asking.lock().unwrap().push(writing.prompt);
        Box::pin(async { Ok(json!({ "title": "\"Flaky  Test Fix\"", "needsRefinement": false })) })
    });
    let run = Run::start(&path, agents().writing("test", write));
    let thread = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let writer = Writer { agent: "test".to_owned(), model: None, options: Default::default() };
        client.send(ClientMessage::SetWriter { writer }).await;
        let mut thread = client.start("test", &temp_folder()).await;
        client.exchange(&mut thread, "Fix the flaky test in CI").await;
        client.follow_until(&mut thread, |thread| thread.titled.is_some() && !thread.titling).await;
        client.exchange(&mut thread, "It fails on the Mac only").await;
        Client::join(&path.0).await.open(thread.id).await
    });

    let asked = asked.lock().unwrap();
    assert_eq!(thread.title(), "Flaky Test Fix");
    assert_eq!(asked.len(), 1, "a later message was titled too");
    assert!(asked[0].ends_with("User message:\nFix the flaky test in CI"), "{}", asked[0]);
}

/// Asked to, the user's provider titles a thread again from its conversation, given the title it has, in place of the
/// one the user gave it, as T3 Code's menu of a thread does.
#[test]
fn a_thread_titled_again_takes_the_title_written_from_its_conversation_over_the_users() {
    let path = SocketPath::new();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asking = asked.clone();
    let write: Write = Arc::new(move |writing: Writing| {
        asking.lock().unwrap().push(writing.prompt);
        Box::pin(async { Ok(json!({ "title": "Release Checklist" })) })
    });
    let run = Run::start(&path, agents().writing("test", write));
    let (retitled, listed) = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.start("test", &temp_folder()).await;
        client.exchange(&mut thread, "Plan the release").await;
        organize(&mut client, thread.id, Organize::Rename("Release".to_owned())).await;
        let writer = Writer { agent: "test".to_owned(), model: None, options: Default::default() };
        client.send(ClientMessage::SetWriter { writer }).await;
        client.send(ClientMessage::RegenerateTitle { thread: thread.id }).await;
        let retitled = loop {
            match client.message().await {
                Some(DaemonMessage::Retitled { retitled, .. }) => break retitled,
                Some(DaemonMessage::Event { .. }) => {}
                other => panic!("the thread was not titled again: {other:?}"),
            }
        };
        (retitled, Client::join(&path.0).await.list().await)
    });

    let asked = asked.lock().unwrap();
    assert_eq!(retitled, Retitled::Renamed { title: "Release Checklist".to_owned() });
    assert_eq!(listed[0].title, "Release Checklist");
    assert!(asked[0].contains("The previous title was \"Release\"."), "{}", asked[0]);
    assert!(asked[0].contains("Thread contents:\nUSER:\nPlan the release\n\nASSISTANT:\n"), "{}", asked[0]);
}
