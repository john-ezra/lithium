mod client;

use client::{Client, Run, SocketPath, temp_folder};
use lithium_protocol::{
    ClientMessage, DaemonMessage, OrganizeAction, RetitleOutcome, SendId, ThreadId, ThreadState, Writer,
};
use lithiumd::{Agents, TestAgent, WriteFn, WriteInput};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn agents() -> Agents {
    Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO)))
}

async fn organize(client: &mut Client, thread: ThreadId, change: OrganizeAction) -> DaemonMessage {
    client.send(ClientMessage::Organize { thread, change }).await;
    loop {
        match client.message().await {
            Some(DaemonMessage::Event { .. } | DaemonMessage::Listed { .. }) => {}
            Some(answer) => return answer,
            None => panic!("the daemon closed the connection"),
        }
    }
}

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
            (one.id, OrganizeAction::Rename("  Flaky test  ".to_owned())),
            (one.id, OrganizeAction::Pin),
            (other.id, OrganizeAction::Pin),
            (other.id, OrganizeAction::Settle),
            (other.id, OrganizeAction::Archive),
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

#[test]
fn a_settled_thread_sent_a_message_is_active_again_and_an_archived_one_takes_none() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.start("test", &temp_folder()).await;
        client.exchange(&mut thread, "Fix the flaky test").await;
        organize(&mut client, thread.id, OrganizeAction::Settle).await;
        organize(&mut client, thread.id, OrganizeAction::Archive).await;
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
        organize(&mut client, thread.id, OrganizeAction::Unarchive).await;
        client.exchange(&mut thread, "Once more").await;
        let answered = Client::join(&path.0).await.open(thread.id).await;

        assert!(archived.place.settled.is_some() && archived.waiting.is_empty(), "{archived:?}");
        assert!(answered.place.settled.is_none() && answered.place.archived.is_none(), "{:?}", answered.place);
        assert_eq!(answered.items.iter().filter(|item| item.text == "Once more").count(), 1);
        assert_eq!(answered.state(), ThreadState::Idle);
    });
}

#[test]
fn a_new_thread_is_titled_from_its_first_message_and_from_no_later_one() {
    let path = SocketPath::new();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asking = asked.clone();
    let write: WriteFn = Arc::new(move |writing: WriteInput| {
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

#[test]
fn a_thread_titled_again_takes_the_title_written_from_its_conversation_over_the_users() {
    let path = SocketPath::new();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asking = asked.clone();
    let write: WriteFn = Arc::new(move |writing: WriteInput| {
        asking.lock().unwrap().push(writing.prompt);
        Box::pin(async { Ok(json!({ "title": "Release Checklist" })) })
    });
    let run = Run::start(&path, agents().writing("test", write));
    let (retitled, listed) = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.start("test", &temp_folder()).await;
        client.exchange(&mut thread, "Plan the release").await;
        organize(&mut client, thread.id, OrganizeAction::Rename("Release".to_owned())).await;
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
    assert_eq!(retitled, RetitleOutcome::Renamed { title: "Release Checklist".to_owned() });
    assert_eq!(listed[0].title, "Release Checklist");
    assert!(asked[0].contains("The previous title was \"Release\"."), "{}", asked[0]);
    assert!(asked[0].contains("Thread contents:\nUSER:\nPlan the release\n\nASSISTANT:\n"), "{}", asked[0]);
}
