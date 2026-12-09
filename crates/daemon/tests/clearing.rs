mod client;

use client::{Client, Run, SocketPath, temp_folder};
use lithium_protocol::{ItemKind, Thread, request};
use lithiumd::{Agent, Agents, Conversation, Turn, TurnFuture, TurnStart};
use std::sync::{Arc, Mutex};

/// Each message the agent answered, with the conversation the agent answering it was made on and how many turns that
/// agent had answered before it: a fresh conversation is `(Conversation::New, 0)`.
type Answered = Arc<Mutex<Vec<(String, Conversation, usize)>>>;

/// Keeps a conversation of its provider's, as every agent that carries one on natively does.
struct Keeping {
    made_on: Conversation,
    turns: usize,
    answered: Answered,
}

impl Agent for Keeping {
    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        if let TurnStart::Message(text) = start {
            self.answered.lock().unwrap().push((text.to_owned(), self.made_on.clone(), self.turns));
        }
        self.turns += 1;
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
    Agents::new()
        .register("test", move |_, made_on| Box::new(Keeping { made_on, turns: 0, answered: answered.clone() }))
}

async fn clear(client: &mut Client, thread: &Thread) {
    let cleared = client.call(request::Clear { thread: thread.id }).await;
    cleared.unwrap_or_else(|failure| panic!("not cleared: {}", failure.message));
}

/// A thread the user believes cleared that carried its old conversation on would answer from what the user meant it
/// to forget, and look no different. A daemon that stops before the next message must come back to the fresh
/// conversation as well, though what the agent kept before the clear is still in the thread's file, while a thread not
/// cleared since its last turn carries on as before.
#[test]
fn a_cleared_thread_answers_its_next_message_in_a_fresh_conversation_even_after_a_restart() {
    let (path, answered) = (SocketPath::new(), Answered::default());
    let first = Run::start(&path, agents(&answered));
    let thread = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client.exchange(&mut thread, "Remember this").await;
        clear(&mut client, &thread).await;
        client.exchange(&mut thread, "Cleared while running").await;
        thread
    });
    first.stop();
    let second = Run::start(&path, agents(&answered));
    second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(thread.id).await;
        client.exchange(&mut thread, "Carried on").await;
        clear(&mut client, &thread).await;
    });
    second.stop();
    let third = Run::start(&path, agents(&answered));
    third.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(thread.id).await;
        client.exchange(&mut thread, "Cleared before a restart").await;
    });
    third.stop();

    let kept = Conversation::Kept("the provider's session".to_owned());
    let answered = answered.lock().unwrap().clone();
    assert_eq!(
        answered,
        [
            ("Remember this".to_owned(), Conversation::New, 0),
            ("Cleared while running".to_owned(), Conversation::New, 0),
            ("Carried on".to_owned(), kept, 0),
            ("Cleared before a restart".to_owned(), Conversation::New, 0),
        ]
    );
}
