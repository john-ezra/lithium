use crate::client::{Client, Heard, Run, SocketPath, temp_folder};
use lithium_protocol::request;
use lithium_protocol::{
    ModelList, OptionValue, Options, RememberedChoice, RuntimeMode, Selection, SendId, ThreadEvent, WorkspaceUpdate,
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
    let listed = client.call(request::Models { agent: agent.to_owned() }).await;
    listed.unwrap_or_else(|failure| panic!("the daemon did not list the models: {}", failure.message))
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn opting_out_of_keeping_awake_survives_other_settings_and_a_restart() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    run.block_on(async {
        let mut client = Client::join(&path.0).await;
        assert_eq!(client.workspace().await.keep_awake, Some(true));
        client.call(request::SetKeepAwake { enabled: false }).await.unwrap();
        client.call(request::LetAgentsStartFast { allowed: true }).await.unwrap();
    });
    run.stop();
    let restarted = Run::start(&path, agents());
    let saved = restarted.block_on(async { Client::join(&path.0).await.workspace().await.keep_awake });
    assert_eq!(saved, Some(false));
}

#[test]
fn a_failed_permission_save_must_be_retried_before_setup_can_finish() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let defaults = path.state().join("defaults.json");
    let mode = RuntimeMode::ApprovalRequired;
    run.block_on(async {
        let mut client = Client::join(&path.0).await;
        std::fs::create_dir(&defaults).unwrap();
        assert!(client.call(request::SetDefaultMode { mode }).await.is_err());
        std::fs::remove_dir(&defaults).unwrap();
        client.call(request::SetDefaultMode { mode }).await.unwrap();
    });
    run.stop();
    let restarted = Run::start(&path, agents());
    let saved = restarted.block_on(async { Client::join(&path.0).await.workspace().await.default_mode });
    assert_eq!(saved, mode);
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
                .send(request::Send {
                    agent: None,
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
                Some(Heard::Workspace(WorkspaceUpdate::Remembered { agent, remembered })) => {
                    break (agent, remembered.selection());
                }
                Some(_) => continue,
                None => panic!("the daemon closed the list"),
            }
        }
    });
    run.stop();
    let reloaded = Run::start(&path, agents());
    let listed = reloaded.block_on(async {
        let workspace = Client::join(&path.0).await.workspace().await;
        workspace.remembered.get("test").map(RememberedChoice::selection)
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
        format!("{{\"format\":\"lithium-thread\",\"version\":4,\"id\":1,\"agent\":\"test\",\"folder\":{folder:?}}}"),
        r#"{"type":"selected","selection":{"model":{"id":"fable","name":"Fable 5.2"},"mode":"auto"}}"#.to_owned(),
    ];
    std::fs::write(threads.join("1.jsonl"), lines.map(|line| line + "\n").concat()).unwrap();

    let daemon = Run::start(&path, agents());
    let thread = daemon.block_on(async { Client::join(&path.0).await.open(lithium_protocol::ThreadId(1)).await });
    daemon.stop();

    let selection = thread.selection.expect("the thread holds no selection");
    assert_eq!((selection.model.as_deref(), selection.mode), (Some("fable"), RuntimeMode::Auto));
}
