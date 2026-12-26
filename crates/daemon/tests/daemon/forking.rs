use crate::client::{Client, Run, SocketPath, supervised, temp_folder};
use ItemKind::{AssistantText, UserMessage};
use lithium_protocol::{ItemKind, Thread};
use lithiumd::{Agents, REPLY, TestAgent};
use std::time::Duration;

fn agents() -> Agents {
    Agents::new().register_choosing("test", |_, _| Box::new(TestAgent::new(Duration::ZERO)), TestAgent::lister())
}

fn said(thread: &Thread) -> Vec<(ItemKind, &str)> {
    thread.items.iter().map(|item| (item.kind, item.text.as_str())).collect()
}

/// A fork keeps only where it was forked from, and shows that thread's items through the turn it was forked at, read
/// from that thread's own file, so it must find them again once the daemon starts again. It runs on what its source ran
/// on, which its own messages are sent with unchanged, so that too must be kept as the fork is made.
#[test]
fn a_fork_carries_on_the_conversation_and_the_choice_it_was_forked_with_and_still_does_after_a_restart() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents());
    let (source, fork) = first.block_on(async {
        let (mut client, mut source) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client.exchange_on(&mut source, "First", supervised()).await;
        client.exchange(&mut source, "Second").await;
        let mut fork = client.fork(source.id, source.items[1].id).await;
        let held = fork.selection.clone();
        client.exchange_on(&mut fork, "Third", held).await;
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
    assert_eq!((&fork.selection, &fork_again.selection), (&supervised(), &supervised()), "the fork's choice was lost");
    assert_eq!(
        fork.forked_from.as_ref().map(|from| (from.thread, from.turn)),
        Some((source.id, Some(source.turns[0])))
    );
    assert_eq!(said(&source_again), said(&source), "the thread forked from changed");
}

#[test]
fn a_handoff_starts_with_only_the_edited_briefing_even_after_a_restart() {
    use lithium_protocol::{SendId, request};
    let path = SocketPath::new();
    let fresh = || {
        Agents::new().register_choosing(
            "test",
            |_, conversation| {
                assert_eq!(conversation, lithiumd::Conversation::New);
                Box::new(TestAgent::new(Duration::ZERO))
            },
            TestAgent::lister(),
        )
    };
    let first = Run::start(&path, fresh());
    let (source, next) = first.block_on(async {
        let (mut client, mut source) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        client.exchange_on(&mut source, "Not part of the briefing", supervised()).await;
        let mut next = client
            .opened(request::Handoff {
                selection: None,
                agent: None,
                thread: source.id,
                send_id: SendId::new().unwrap(),
            })
            .await
            .unwrap();
        assert_eq!(next.selection, source.selection);
        assert_eq!(next.folder, source.folder);
        assert_eq!(next.project, source.project);
        client.exchange_on(&mut next, "Continue here", supervised()).await;
        (source, next)
    });
    first.stop();
    let second = Run::start(&path, fresh());
    second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let reopened = client.open(next.id).await;
        assert_eq!(reopened.summary().handed_off_from, Some(source.id));
        assert_eq!(said(&reopened), [(UserMessage, "Continue here"), (AssistantText, REPLY)]);
        assert_eq!(said(&client.open(source.id).await), said(&source));
    });
    second.stop();
}
