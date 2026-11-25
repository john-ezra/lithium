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

    round_trip(&Hello::current());
    round_trip(&ClientMessage::Send { thread, text: text.clone() });
    round_trip(&DaemonMessage::Snapshot {
        thread: Thread {
            id: thread,
            agent: "Test agent".to_owned(),
            items: vec![
                Item { id: ItemId(0), kind: ItemKind::UserMessage, text: text.clone(), complete: true },
                Item { id: item, kind: ItemKind::AssistantText, text: text.clone(), complete: false },
            ],
            turn_running: true,
        },
    });
    for event in [
        ThreadEvent::TurnStarted,
        ThreadEvent::ItemStarted { item, kind: ItemKind::AssistantText, text: text.clone() },
        ThreadEvent::TextAppended { item, text: text.clone() },
        ThreadEvent::ItemCompleted { item },
        ThreadEvent::TurnCompleted,
    ] {
        round_trip(&DaemonMessage::Event { thread, event });
    }
}

/// Peers of different versions must still read each other's hello, so its wire form is fixed.
#[test]
fn the_hello_is_the_same_line_in_every_version() {
    assert_eq!(String::from_utf8(encode(&Hello { protocol: 1 })).unwrap(), "{\"protocol\":1}\n");
    assert_eq!(decode::<Hello>("{\"protocol\":9,\"added_later\":true}").unwrap(), Hello { protocol: 9 });
}
