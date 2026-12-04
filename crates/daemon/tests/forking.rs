mod client;

use ItemKind::{AssistantText, UserMessage};
use client::{Client, Run, SocketPath, temp_folder};
use lithium_protocol::{ItemKind, Thread};
use lithiumd::{Agents, REPLY, TestAgent};
use std::time::Duration;

fn agents() -> Agents {
    Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO)))
}

fn said(thread: &Thread) -> Vec<(ItemKind, &str)> {
    thread.items.iter().map(|item| (item.kind, item.text.as_str())).collect()
}

/// A fork keeps only where it was forked from, and shows that thread's items through the turn it was forked at, read
/// from that thread's own file, so it must find them again once the daemon starts again.
#[test]
fn a_fork_shows_the_conversation_through_the_turn_it_was_forked_at_and_still_does_after_a_restart() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents());
    let (source, fork) = first.block_on(async {
        let (mut client, mut source) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client.exchange(&mut source, "First").await;
        client.exchange(&mut source, "Second").await;
        let mut fork = client.fork(source.id, source.items[1].id).await;
        client.exchange(&mut fork, "Third").await;
        (source, fork)
    });
    first.stop();
    let second = Run::start(&path, agents());
    let (fork_again, source_again) = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        (client.open(fork.id).await, client.open(source.id).await)
    });
    second.stop();

    let carried_on = [(UserMessage, "First"), (AssistantText, REPLY), (UserMessage, "Third"), (AssistantText, REPLY)];
    assert_eq!(said(&fork), carried_on);
    assert_eq!(said(&fork_again), carried_on, "the fork lost what it carries on from");
    assert_eq!(fork_again.forked_from, fork.forked_from);
    assert_eq!(fork.forked_from.as_ref().map(|from| (from.thread, from.turn)), Some((source.id, source.turns[0])));
    assert_eq!(said(&source_again), said(&source), "the thread forked from changed");
}
