mod client;

use client::{Client, Run, SocketPath, temp_folder};
use lithium_protocol::{
    ClientMessage, DaemonMessage, ModelList, OptionValue, Options, Remembered, RuntimeMode, Selection, SendId,
    ThreadEvent,
};
use lithiumd::{Agents, TestAgent};
use std::time::Duration;

fn agents() -> Agents {
    let test = || Box::new(TestAgent::new(Duration::from_millis(5))) as _;
    Agents::new()
        .register_choosing("test", move |_, _| test(), TestAgent::lister())
        .register("unchosen", move |_, _| test())
}

async fn models(client: &mut Client, agent: &str) -> ModelList {
    client.send(ClientMessage::Models { agent: agent.to_owned() }).await;
    match client.message().await {
        Some(DaemonMessage::Models { agent: listed, models }) if listed == agent => models,
        other => panic!("the daemon did not list the models: {other:?}"),
    }
}

#[test]
fn each_message_runs_on_the_choice_it_was_sent_with_which_is_kept_across_a_restart() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let second = "second".to_owned();
    let planning =
        Selection { model: Some(second), mode: RuntimeMode::AutoAcceptEdits, plan: true, ..Selection::default() };
    let supervised =
        Selection { model: None, mode: RuntimeMode::ApprovalRequired, plan: false, ..Selection::default() };
    let (new, ran_on, thread) = run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        let new = thread.selection.clone();
        // The second and third wait behind the first, sent together.
        for (text, selection) in [("First", None), ("Second", Some(&planning)), ("Third", Some(&supervised))] {
            let (text, send_id, selection) = (text.to_owned(), SendId::new().unwrap(), selection.cloned());
            client
                .send(ClientMessage::Send {
                    steer: None,
                    attachments: Vec::new(),
                    thread: thread.id,
                    text,
                    send_id,
                    selection,
                })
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

    assert_eq!(
        new,
        Some(Selection { model: None, mode: RuntimeMode::FullAccess, plan: false, ..Selection::default() })
    );
    assert_eq!(ran_on, [new, Some(planning), Some(supervised.clone())]);
    assert_eq!(stored.selection, Some(supervised));
}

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

    let ModelList::Listed { models, .. } = listed else { panic!("{listed:?}") };
    assert_eq!(models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["first", "second"]);
    assert_eq!(unchosen.selection, None);
    assert!(matches!(unlisted, ModelList::Unavailable { .. }), "{unlisted:?}");
}

#[test]
fn what_the_last_message_on_an_agent_ran_on_is_what_its_new_threads_start_on_across_a_restart() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let first = "first".to_owned();
    let high =
        OptionValue { id: "high".to_owned(), label: "high".to_owned(), description: String::new(), default: false };
    let options = Options::from([("effort".to_owned(), high)]);
    let chosen = Selection { model: Some(first), mode: RuntimeMode::ApprovalRequired, plan: true, options };
    let told = run.block_on(async {
        let mut lister = Client::join(&path.0).await;
        lister.list().await;
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client.exchange_on(&mut thread, "First", Some(chosen.clone())).await;
        loop {
            match lister.message().await {
                Some(DaemonMessage::Remembered { agent, remembered }) => break (agent, remembered.selection()),
                Some(_) => continue,
                None => panic!("the daemon closed the list"),
            }
        }
    });
    run.stop();
    let reloaded = Run::start(&path, agents());
    let listed = reloaded.block_on(async {
        let mut client = Client::join(&path.0).await;
        client.send(ClientMessage::List).await;
        match client.message().await {
            Some(DaemonMessage::List { remembered, .. }) => remembered.get("test").map(Remembered::selection),
            other => panic!("the daemon did not list its threads: {other:?}"),
        }
    });

    let starts_on = Selection { mode: RuntimeMode::FullAccess, plan: false, ..chosen };
    assert_eq!(told, ("test".to_owned(), starts_on.clone()));
    assert_eq!(listed, Some(starts_on));
}

#[test]
fn a_thread_kept_with_its_models_name_opens_running_on_that_model() {
    let path = SocketPath::new();
    let threads = path.state().join("threads");
    std::fs::create_dir_all(&threads).unwrap();
    let folder = temp_folder();
    let lines = [
        format!(
            "{{\"format\":\"lithium-thread\",\"version\":{},\"id\":1,\"agent\":\"test\",\"folder\":{folder:?}}}",
            lithiumd::THREAD_VERSION
        ),
        r#"{"type":"selected","selection":{"model":{"id":"fable","name":"Fable 5.2"},"mode":"auto"}}"#.to_owned(),
    ];
    std::fs::write(threads.join("1.jsonl"), lines.map(|line| line + "\n").concat()).unwrap();

    let daemon = Run::start(&path, agents());
    let thread = daemon.block_on(async { Client::join(&path.0).await.open(lithium_protocol::ThreadId(1)).await });
    daemon.stop();

    let selection = thread.selection.expect("the thread holds no selection");
    assert_eq!((selection.model.as_deref(), selection.mode), (Some("fable"), RuntimeMode::Auto));
}
