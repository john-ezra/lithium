mod client;

use client::{Client, Run, SocketPath, temp_folder};
use lithium_protocol::ItemKind;
use lithiumd::{Agent, Agents, Conversation, Turn, TurnFuture, TurnStart};
use std::sync::{Arc, Mutex};

/// Each message the agent answered, with the conversation the agent answering it was made on.
type Answered = Arc<Mutex<Vec<(String, Conversation)>>>;

/// Keeps a conversation of its provider's, as every agent that carries one on natively does.
struct Keeping {
    made_on: Conversation,
    answered: Answered,
}

impl Agent for Keeping {
    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        if let TurnStart::Message(text) = start {
            self.answered.lock().unwrap().push((text.to_owned(), self.made_on.clone()));
        }
        Box::pin(async move {
            turn.keep("the provider's session");
            let reply = turn.start_item(ItemKind::AssistantText, "Answered");
            turn.complete(reply);
            Ok(())
        })
    }
}

fn agents(answered: &Answered) -> Agents {
    let answered = answered.clone();
    Agents::new().register("test", move |_, made_on| Box::new(Keeping { made_on, answered: answered.clone() }))
}

/// Threads cleared by an earlier version hold a `cleared` line. One that failed to load would lose the user's thread,
/// and one that carried the session from before the line on would answer from a conversation the thread shows ended.
#[test]
fn a_thread_cleared_by_an_earlier_version_opens_and_answers_in_a_fresh_conversation() {
    let (path, answered) = (SocketPath::new(), Answered::default());
    let first = Run::start(&path, agents(&answered));
    let (id, next) = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client.exchange(&mut thread, "Remember this").await;
        (thread.id, thread.items.last().unwrap().id.0 + 1)
    });
    first.stop();
    let file = path.state().join("threads").join(format!("{}.jsonl", id.0));
    let cleared = format!("{{\"type\":\"cleared\",\"item\":{next},\"at\":1765238400000}}\n");
    let mut lines = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
    std::io::Write::write_all(&mut lines, cleared.as_bytes()).unwrap();
    drop(lines);

    let second = Run::start(&path, agents(&answered));
    let thread = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(id).await;
        client.exchange(&mut thread, "After the clear").await;
        thread
    });
    second.stop();

    let kinds: Vec<ItemKind> = thread.items.iter().map(|item| item.kind).collect();
    assert_eq!(
        kinds,
        [
            ItemKind::UserMessage,
            ItemKind::AssistantText,
            ItemKind::Cleared,
            ItemKind::UserMessage,
            ItemKind::AssistantText
        ]
    );
    let answered = answered.lock().unwrap().clone();
    assert_eq!(
        answered,
        [("Remember this".to_owned(), Conversation::New), ("After the clear".to_owned(), Conversation::New)]
    );
}
