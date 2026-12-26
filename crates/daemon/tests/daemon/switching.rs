use crate::client::{Client, HUNG, Run, SocketPath, temp_folder};
use lithium_protocol::{ItemId, ItemKind, SendId, Switch, Thread, ThreadId, request};
use lithiumd::{Agent, Agents, Conversation, FromUser, TestAgent, Turn, TurnFuture, TurnStart, WriteFn};
use std::sync::{Arc, Mutex};

/// Each message an agent was given: the agent, what it carried on from, what came ahead of the message, and it.
type Given = Arc<Mutex<Vec<(&'static str, Conversation, Option<String>, String)>>>;

struct Recording {
    name: &'static str,
    conversation: Conversation,
    given: Given,
}

impl Agent for Recording {
    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let TurnStart::Message(text) = start else { return Ok(()) };
            let given = (self.name, self.conversation.clone(), turn.ahead(None), text.to_owned());
            self.given.lock().unwrap().push(given);
            turn.keep(&format!("{}'s session", self.name));
            turn.say(ItemKind::AssistantText, &format!("{} heard {text}", self.name));
            if text == "Wait" {
                while turn.from_user().await != FromUser::Interrupt {}
            }
            Ok(())
        })
    }
}

fn agents(given: &Given) -> Agents {
    let recording = |name| {
        let given = given.clone();
        move |_: &std::path::Path, conversation| -> Box<dyn Agent> {
            Box::new(Recording { name, conversation, given: given.clone() })
        }
    };
    Agents::new().register("one", recording("one")).register("two", recording("two"))
}

fn to(agent: &str, thread: ThreadId, text: &str, steer: Option<ItemId>) -> request::Send {
    let (agent, text, send_id) = (Some(agent.to_owned()), text.to_owned(), SendId::new().unwrap());
    request::Send { thread, text, send_id, agent, selection: None, steer, attachments: Vec::new() }
}

pub(super) async fn exchange(client: &mut Client, thread: &mut Thread, agent: &str, text: &str) {
    client.send(to(agent, thread.id, text, None)).await;
    for event in client.events_until_turn_completes(thread.id).await {
        thread.apply(&event);
    }
}

#[test]
fn only_the_current_provider_receives_the_conversation_to_title_by_default() {
    let path = SocketPath::new();
    let reached = Arc::new(Mutex::new(Vec::new()));
    let writer = |name: &'static str| -> WriteFn {
        let reached = reached.clone();
        Arc::new(move |_| {
            reached.lock().unwrap().push(name);
            Box::pin(async move { Ok(serde_json::json!({ "title": name })) })
        })
    };
    let mut agents = Agents::new();
    for name in ["claude", "codex"] {
        agents = agents
            .register(name, |_, _| Box::new(TestAgent::new(std::time::Duration::ZERO)))
            .writing(name, writer(name));
    }
    let run = Run::start(&path, agents);
    run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
        client.exchange(&mut thread, "First").await;
        client.follow_until(&mut thread, |thread| !thread.titling).await;
        assert_eq!(*reached.lock().unwrap(), ["claude"]);

        exchange(&mut client, &mut thread, "codex", "Second").await;
        client.call(request::RegenerateTitle { thread: thread.id }).await.unwrap();
        assert_eq!(*reached.lock().unwrap(), ["claude", "codex"]);
    });
}

/// What a provider lacks of the conversation, or is told twice, shows nowhere: it only answers worse.
#[test]
fn a_thread_goes_on_with_another_provider_and_back_each_given_what_it_missed_even_after_a_restart() {
    let (path, given) = (SocketPath::new(), Given::default());
    let first = Run::start(&path, agents(&given));
    let before = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "one", &temp_folder()).await;
        exchange(&mut client, &mut thread, "one", "First").await;
        exchange(&mut client, &mut thread, "two", "Second").await;
        exchange(&mut client, &mut thread, "two", "Third").await;
        thread
    });
    first.stop();
    let second = Run::start(&path, agents(&given));
    let thread = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(before.id).await;
        assert_eq!((&thread.agent, &thread.items), (&before.agent, &before.items));
        exchange(&mut client, &mut thread, "one", "Fourth").await;
        thread
    });
    second.stop();

    let switches: Vec<_> = thread.items.iter().filter_map(|item| item.switch.clone()).collect();
    let switch = |from: &str, to: &str| Switch { from: from.to_owned(), to: to.to_owned() };
    assert_eq!(switches, [switch("one", "two"), switch("two", "one")]);

    let given = given.lock().unwrap();
    let [(_, new, none, _), (_, taken_up, all, second), (_, _, nothing, _), (_, resumed, missed, _)] = &given[..]
    else {
        panic!("{given:?}")
    };
    assert_eq!((new, none, nothing), (&Conversation::New, &None, &None));
    assert_eq!((taken_up, second.as_str()), (&Conversation::New, "Second"));
    assert!(all.as_ref().is_some_and(|all| all.contains("First") && all.contains("one heard First")), "{all:?}");
    assert_eq!(resumed, &Conversation::Kept("one's session".to_owned()));
    let missed = missed.as_deref().expect("the first provider was told nothing of what it missed");
    assert!(missed.contains("Second") && missed.contains("two heard Third") && !missed.contains("First"), "{missed}");
}

/// Steered in, it would reach the provider the user is leaving.
#[test]
fn a_message_for_another_provider_waits_for_the_running_turn_to_end() {
    let (path, given) = (SocketPath::new(), Given::default());
    let run = Run::start(&path, agents(&given));
    run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "one", &temp_folder()).await;
        client.send(to("one", thread.id, "Wait", None)).await;
        tokio::time::timeout(HUNG, client.follow_until(&mut thread, |thread| thread.items.len() == 2)).await.unwrap();
        let turn = thread.running_turn.unwrap();

        client.call(to("two", thread.id, "Next", Some(turn))).await.unwrap();

        client.follow_until(&mut thread, |thread| !thread.waiting.is_empty()).await;
        assert_eq!((thread.running_turn, given.lock().unwrap().len()), (Some(turn), 1));
        client.call(request::Interrupt { thread: thread.id, turn }).await.unwrap();
        client.call(request::Resume { thread: thread.id }).await.unwrap();
        client.follow_until(&mut thread, |thread| thread.agent == "two" && thread.running_turn.is_none()).await;
    });
    run.stop();

    let reached: Vec<_> = given.lock().unwrap().iter().map(|(agent, .., text)| (*agent, text.clone())).collect();
    assert_eq!(reached, [("one", "Wait".to_owned()), ("two", "Next".to_owned())]);
}
