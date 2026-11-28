//! Choosing what a thread runs on, over the daemon's real socket with its state on a real disk, on the built-in test
//! agent, which takes the choice, and on one that does not.

mod client;

use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{ClientMessage, DaemonMessage, Model, ModelList, RuntimeMode, Selection, ThreadId};
use nullcoded::{Agent, Agents, Start, TestAgent, Turn, TurnFuture};
use std::time::Duration;

/// The test agent, but taking no choice of what it runs on, as an agent Null Code cannot yet choose for.
struct Unchosen(TestAgent);

impl Agent for Unchosen {
    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        self.0.run_turn(start, turn)
    }
}

fn agents() -> Agents {
    Agents::new()
        .register("test", |_, _| Box::new(TestAgent::new(Duration::from_millis(5))))
        .register("unchosen", |_, _| Box::new(Unchosen(TestAgent::new(Duration::from_millis(5)))))
}

/// The models the daemon lists for `thread`.
async fn models(client: &mut Client, thread: ThreadId) -> ModelList {
    client.send(ClientMessage::Models { thread }).await;
    match client.message().await {
        Some(DaemonMessage::Models { thread: listed, models }) if listed == thread => models,
        other => panic!("the daemon did not list the models: {other:?}"),
    }
}

/// A new thread runs in Full access on the agent's own model; what the user chooses goes with the next message and
/// is kept, in the thread's file, across a restart of the daemon.
#[test]
fn a_choice_goes_with_the_next_message_and_is_kept_across_a_restart() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let second =
        Model { id: "second".to_owned(), name: "second".to_owned(), description: "The same reply.".to_owned() };
    let chosen = Selection { model: Some(second), mode: RuntimeMode::AutoAcceptEdits, plan: true };
    let (new, thread) = run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        let new = thread.selection.clone();
        client.send(ClientMessage::Select { thread: thread.id, selection: chosen.clone() }).await;
        client.exchange(&mut thread, "On the second").await;
        (new, thread)
    });
    run.stop();
    let reloaded = Run::start(&path, agents());
    let stored = reloaded.block_on(async { Client::join(&path.0).await.open(thread.id).await });

    assert_eq!(new, Some(Selection { model: None, mode: RuntimeMode::FullAccess, plan: false }));
    assert_eq!(thread.selection.as_ref(), Some(&chosen));
    assert_eq!(stored.selection, Some(chosen));
}

/// The chooser offers what the agent lists, and nothing for an agent that takes no choice, whose thread holds none.
#[test]
fn the_models_are_the_agents_own_and_an_agent_that_takes_no_choice_offers_none() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let (listed, unchosen, unlisted) = run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        let listed = models(&mut client, thread.id).await;
        let unchosen = client.start("unchosen", &temp_folder()).await;
        let unlisted = models(&mut client, unchosen.id).await;
        (listed, unchosen, unlisted)
    });

    let ModelList::Listed { models } = listed else { panic!("{listed:?}") };
    assert_eq!(models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["first", "second"]);
    assert_eq!(unchosen.selection, None);
    assert!(matches!(unlisted, ModelList::Unavailable { .. }), "{unlisted:?}");
}
