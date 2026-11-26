use nullcode_protocol::{
    Attachment, ClientMessage, ContentHash, DaemonMessage, Hello, Item, ItemId, ItemKind, Thread, ThreadEvent,
    ThreadId, decode, encode,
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
    let attachments = vec![
        Attachment::Inline { media_type: "text/plain".to_owned(), text: text.clone() },
        Attachment::Stored {
            media_type: "text/plain".to_owned(),
            sha256: ContentHash([0xab; 32]),
            size: 40_000,
            preview: Some(text.clone()),
        },
        Attachment::Stored { media_type: "image/png".to_owned(), sha256: ContentHash([7; 32]), size: 9, preview: None },
    ];

    round_trip(&Hello::current());
    round_trip(&ClientMessage::Send { thread, text: text.clone() });
    round_trip(&DaemonMessage::Snapshot {
        thread: Thread {
            id: thread,
            agent: "Test agent".to_owned(),
            items: vec![
                Item {
                    id: ItemId(0),
                    kind: ItemKind::UserMessage,
                    text: text.clone(),
                    attachments: Vec::new(),
                    complete: true,
                },
                Item {
                    id: item,
                    kind: ItemKind::AssistantText,
                    text: text.clone(),
                    attachments: attachments.clone(),
                    complete: false,
                },
            ],
            turn_running: true,
        },
    });
    for event in [
        ThreadEvent::TurnStarted,
        ThreadEvent::ItemStarted { item, kind: ItemKind::AssistantText, text: text.clone() },
        ThreadEvent::TextAppended { item, text: text.clone() },
        ThreadEvent::AttachmentAdded { item, attachment: attachments[0].clone() },
        ThreadEvent::AttachmentAdded { item, attachment: attachments[1].clone() },
        ThreadEvent::AttachmentAdded { item, attachment: attachments[2].clone() },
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

/// The daemon names a stored file by its hash, so a hash is read only in its one written form.
#[test]
fn a_content_hash_is_written_as_64_lowercase_hex_digits_and_read_only_in_that_form() {
    let hash = ContentHash(std::array::from_fn(|n| n as u8 * 8));
    let written = "0008101820283038404850586068707880889098a0a8b0b8c0c8d0d8e0e8f0f8";

    assert_eq!(String::from_utf8(encode(&hash)).unwrap(), format!("\"{written}\"\n"));
    assert_eq!(decode::<ContentHash>(&format!("\"{written}\"")).unwrap(), hash);
    for malformed in [&written[..62], &written.to_uppercase(), &format!("{}/.", &written[..62]), "../../etc/passwd"] {
        assert!(decode::<ContentHash>(&format!("{malformed:?}")).is_err(), "{malformed:?} was read as a hash");
    }
}
