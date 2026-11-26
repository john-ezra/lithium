use nullcode_protocol::{
    ClientMessage, DaemonMessage, Hello, Item, ItemId, ItemKind, Thread, ThreadEvent, ThreadId, decode, encode,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fmt::Debug;

/// Encodes `message`, checks it is exactly one line, and decodes it back.
fn round_trip<T: Serialize + DeserializeOwned + PartialEq + Debug>(message: &T) {
    let line = encode(message);
    let text = std::str::from_utf8(&line).expect("a line is UTF-8");
    assert_eq!(text.find('\n'), Some(text.len() - 1), "one line, ending in its only newline: {text:?}");
    assert_eq!(&decode::<T>(text).expect("decodes"), message);
}

#[test]
fn every_message_survives_a_line_and_back_even_with_line_breaks_in_its_text() {
    let text = "two\nlines, a \"quote\", and a tab\t".to_owned();
    let thread = ThreadId(7);
    let item = ItemId(3);

    let snapshot = Thread {
        id: thread,
        agent: "Test agent".to_owned(),
        folder: "/home/someone/a \"quoted\" folder".to_owned(),
        items: [
            ItemKind::UserMessage,
            ItemKind::AssistantText,
            ItemKind::Thinking,
            ItemKind::ToolCall,
            ItemKind::Failure,
        ]
        .into_iter()
        .zip(0..)
        .map(|(kind, id)| Item { id: ItemId(id), kind, text: text.clone(), complete: id > 0, failed: id == 3 })
        .collect(),
        turn_running: true,
    };

    round_trip(&Hello::current());
    round_trip(&ClientMessage::Start { agent: "test".to_owned(), folder: snapshot.folder.clone() });
    round_trip(&ClientMessage::Send { thread, text: text.clone() });
    round_trip(&DaemonMessage::Started { thread: snapshot.clone() });
    round_trip(&DaemonMessage::Refused { reason: text.clone() });
    round_trip(&DaemonMessage::Snapshot { thread: snapshot });
    for event in [
        ThreadEvent::TurnStarted,
        ThreadEvent::ItemStarted { item, kind: ItemKind::AssistantText, text: text.clone() },
        ThreadEvent::TextAppended { item, text: text.clone() },
        ThreadEvent::ItemCompleted { item },
        ThreadEvent::ItemFailed { item },
        ThreadEvent::TurnCompleted,
    ] {
        round_trip(&DaemonMessage::Event { thread, event });
    }
}

#[test]
fn a_failed_item_is_complete_and_the_others_are_untouched() {
    let mut thread = Thread::new(ThreadId(1), "Test agent", "/");
    for event in [
        ThreadEvent::ItemStarted { item: ItemId(0), kind: ItemKind::ToolCall, text: "Read a.txt".to_owned() },
        ThreadEvent::ItemStarted { item: ItemId(1), kind: ItemKind::ToolCall, text: "Read b.txt".to_owned() },
        ThreadEvent::ItemFailed { item: ItemId(0) },
    ] {
        thread.apply(&event);
    }

    let states: Vec<_> = thread.items.iter().map(|item| (item.complete, item.failed)).collect();
    assert_eq!(states, [(true, true), (false, false)]);
}

/// Peers of different versions must still read each other's hello, so its wire form is fixed.
#[test]
fn the_hello_is_the_same_line_in_every_version() {
    assert_eq!(String::from_utf8(encode(&Hello { protocol: 1 })).unwrap(), "{\"protocol\":1}\n");
    assert_eq!(decode::<Hello>("{\"protocol\":9,\"added_later\":true}").unwrap(), Hello { protocol: 9 });
}
