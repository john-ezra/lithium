//! Choosing what a thread runs on, over the daemon's real socket with its state on a real disk, on the built-in test
//! agent, which takes the choice, and on one that does not.

mod client;

use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{ClientMessage, DaemonMessage, Model, ModelList, RuntimeMode, Selection, SendId, ThreadEvent};
use nullcoded::{Agents, TestAgent};
use std::time::Duration;

fn agents() -> Agents {
    let test = || Box::new(TestAgent::new(Duration::from_millis(5))) as _;
    Agents::new()
        .register_choosing("test", move |_, _| test(), TestAgent::lister())
        .register("unchosen", move |_, _| test())
}

/// The models the daemon lists for `agent`.
async fn models(client: &mut Client, agent: &str) -> ModelList {
    client.send(ClientMessage::Models { agent: agent.to_owned() }).await;
    match client.message().await {
        Some(DaemonMessage::Models { agent: listed, models }) if listed == agent => models,
        other => panic!("the daemon did not list the models: {other:?}"),
    }
}

/// A new thread runs in Full access on the agent's own model; each message runs on the choice it was sent with, not
/// on one sent after it while it waited, and the thread keeps the last, in its file, across a restart of the daemon.
#[test]
fn each_message_runs_on_the_choice_it_was_sent_with_which_is_kept_across_a_restart() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let second =
        Model { id: "second".to_owned(), name: "second".to_owned(), description: "The same reply.".to_owned() };
    let planning = Selection { model: Some(second), mode: RuntimeMode::AutoAcceptEdits, plan: true };
    let supervised = Selection { model: None, mode: RuntimeMode::ApprovalRequired, plan: false };
    let (new, ran_on, thread) = run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        let new = thread.selection.clone();
        // The second and third wait behind the first, sent together.
        for (text, selection) in [("First", None), ("Second", Some(&planning)), ("Third", Some(&supervised))] {
            let (text, send_id, selection) = (text.to_owned(), SendId::new().unwrap(), selection.cloned());
            client
                .send(ClientMessage::Send { thread: thread.id, text, send_id, selection, attachments: Vec::new() })
                .await;
        }
        let mut ran_on = Vec::new();
        for _ in 0..3 {
            for event in client.events_until_turn_completes(thread.id).await {
                thread.apply(&event);
                if let ThreadEvent::TurnStarted { .. } = event {
                    ran_on.push(thread.selection.clone());
                }
            }
        }
        (new, ran_on, thread)
    });
    run.stop();
    let reloaded = Run::start(&path, agents());
    let stored = reloaded.block_on(async { Client::join(&path.0).await.open(thread.id).await });

    assert_eq!(new, Some(Selection { model: None, mode: RuntimeMode::FullAccess, plan: false }));
    assert_eq!(ran_on, [new, Some(planning), Some(supervised.clone())]);
    assert_eq!(stored.selection, Some(supervised));
}

/// The chooser offers what the agent lists, and nothing for an agent that takes no choice, whose thread holds none.
#[test]
fn the_models_are_the_agents_own_and_an_agent_that_takes_no_choice_offers_none() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let (listed, unchosen, unlisted) = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let listed = models(&mut client, "test").await;
        let unchosen = client.start("unchosen", &temp_folder()).await;
        let unlisted = models(&mut client, "unchosen").await;
        (listed, unchosen, unlisted)
    });

    let ModelList::Listed { models } = listed else { panic!("{listed:?}") };
    assert_eq!(models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["first", "second"]);
    assert_eq!(unchosen.selection, None);
    assert!(matches!(unlisted, ModelList::Unavailable { .. }), "{unlisted:?}");
}
