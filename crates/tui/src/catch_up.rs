//! What a thread the daemon sends on a new connection says of the copy the interface held of it.
//!
//! A thread number names a thread only within one daemon's store: a daemon that comes back on the same socket with
//! another store numbers its own threads from the same start. The daemon's thread only ever grows, so the thread the
//! interface held is still the daemon's only if what the daemon sends continues it.

use nullcode_protocol::{Item, ItemId, ItemKind, ItemState, Thread};

/// Whether `sent`, the daemon's thread as a new connection opens it, continues `held`, the interface's copy of the
/// thread of that number: of the same agent and folder, its items beginning with those held, each as it was or, for
/// one still being written, as it went on, and every message held as waiting still there, waiting or in the
/// conversation.
pub fn continues(held: &Thread, sent: &Thread) -> bool {
    held.agent == sent.agent
        && held.folder == sent.folder
        && held.items.len() <= sent.items.len()
        && held.items.iter().zip(&sent.items).all(|(held, sent)| goes_on(held, sent))
        && held.waiting.iter().all(|waiting| messages(sent).any(|(id, text)| id == waiting.id && text == waiting.text))
}

/// Whether `sent` is the item `held` as it went on: an item that has ended is as it was, and one still being written
/// may have grown and ended, or, cut off by the daemon stopping, ended without the end of its text that the daemon
/// had not yet written, which is up to its last second.
fn goes_on(held: &Item, sent: &Item) -> bool {
    let same = held.id == sent.id
        && held.kind == sent.kind
        && held.request.map(|request| (request.call, request.deliberate))
            == sent.request.map(|request| (request.call, request.deliberate));
    match held.state {
        ItemState::Open => {
            same && (sent.text.starts_with(&held.text) || held.text.starts_with(&sent.text))
                && (sent.attachments.starts_with(&held.attachments) || held.attachments.starts_with(&sent.attachments))
        }
        ItemState::Complete | ItemState::Failed => held == sent,
    }
}

/// The user's messages in `thread`, waiting or in the conversation, by id and text.
fn messages(thread: &Thread) -> impl Iterator<Item = (ItemId, &str)> {
    let spoken = thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage);
    let spoken = spoken.map(|item| (item.id, item.text.as_str()));
    spoken.chain(thread.waiting.iter().map(|waiting| (waiting.id, waiting.text.as_str())))
}

/// Which of `submitted`, the texts handed to the daemon for `held` that it had yet to show it took, `sent`, which
/// continues `held`, shows it never took: each that no message `sent` holds and `held` did not is, matched in order.
pub fn untaken(held: &Thread, sent: &Thread, submitted: Vec<String>) -> Vec<String> {
    let known: Vec<ItemId> = messages(held).map(|(id, _)| id).collect();
    let mut new: Vec<&str> = messages(sent).filter(|(id, _)| !known.contains(id)).map(|(_, text)| text).collect();
    submitted
        .into_iter()
        .filter(|text| match new.iter().position(|new| new == text) {
            Some(taken) => {
                new.remove(taken);
                false
            }
            None => true,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::earlier;
    use nullcode_protocol::{Attachment, ItemId, ItemKind, ThreadEvent};

    fn changed(mut thread: Thread, events: &[ThreadEvent]) -> Thread {
        for event in events {
            thread.apply(event);
        }
        thread
    }

    fn reply_started() -> Vec<ThreadEvent> {
        vec![
            ThreadEvent::MessageWaiting { item: ItemId(2), text: "Next".to_owned() },
            ThreadEvent::TurnStarted { message: ItemId(2) },
            ThreadEvent::ItemStarted { item: ItemId(3), kind: ItemKind::AssistantText, text: "Hello from".to_owned() },
        ]
    }

    /// The daemon's thread goes on from the copy held: a reply still arriving may have grown and ended, or, cut off
    /// by the daemon stopping, have lost the end it had not yet written; a message waiting may have joined the
    /// conversation; and more may follow.
    #[test]
    fn a_thread_that_went_on_from_the_copy_held_continues_it() {
        let held = changed(earlier(), &reply_started());
        let attached = Attachment::Inline { media_type: "text/plain".to_owned(), text: "out".to_owned() };
        let cases = [
            ("as it was", held.clone()),
            (
                "grown and ended, and more after",
                changed(
                    held.clone(),
                    &[
                        ThreadEvent::TextAppended { item: ItemId(3), text: " the agent".to_owned() },
                        ThreadEvent::AttachmentAdded { item: ItemId(3), attachment: attached },
                        ThreadEvent::ItemCompleted { item: ItemId(3) },
                        ThreadEvent::TurnCompleted,
                        ThreadEvent::MessageWaiting { item: ItemId(4), text: "Another".to_owned() },
                    ],
                ),
            ),
            (
                "cut off by the daemon stopping",
                changed(
                    earlier(),
                    &[
                        reply_started()[0].clone(),
                        reply_started()[1].clone(),
                        ThreadEvent::ItemStarted {
                            item: ItemId(3),
                            kind: ItemKind::AssistantText,
                            text: "Hello".into(),
                        },
                        ThreadEvent::ItemFailed { item: ItemId(3) },
                    ],
                ),
            ),
        ];
        for (how, sent) in cases {
            assert!(continues(&held, &sent), "{how}");
        }
        let waiting = changed(earlier(), &reply_started()[..1]);
        assert!(continues(&waiting, &held), "a message that waited joined the conversation");
    }

    /// Another thread of the same number, as a daemon with another store has, does not continue the copy held.
    #[test]
    fn a_thread_of_the_same_number_that_does_not_go_on_from_the_copy_held_is_another() {
        let held = changed(earlier(), &reply_started());
        let mut elsewhere = held.clone();
        elsewhere.folder = "/srv/elsewhere".to_owned();
        let mut on_another = held.clone();
        on_another.agent = "claude".to_owned();
        let mut asked_otherwise = held.clone();
        asked_otherwise.items[0].text = "Another question".to_owned();
        let mut shorter = earlier();
        shorter.items.truncate(1);
        let mut answered_otherwise = held.clone();
        answered_otherwise.items[1].text = "Earlier answer, and more".to_owned();
        let mut replied_otherwise = held.clone();
        replied_otherwise.items[3].text = "Goodbye".to_owned();
        let mut ended = earlier();
        ended.items[1].state = nullcode_protocol::ItemState::Failed;
        let waiting = changed(earlier(), &reply_started()[..1]);
        let cases = [
            ("in another folder", &held, elsewhere),
            ("on another agent", &held, on_another),
            ("asked another question", &held, asked_otherwise),
            ("shorter", &held, shorter),
            ("an ended item changed", &held, answered_otherwise),
            ("a reply arriving changed", &held, replied_otherwise),
            ("an ended item ended otherwise", &earlier(), ended),
            ("a message waiting gone", &waiting, earlier()),
            ("empty", &held, Thread::new(held.id, "test", held.folder.clone())),
        ];
        for (how, held, sent) in cases {
            assert!(!continues(held, &sent), "{how}");
        }
    }

    /// A message the daemon holds that the copy held did not is the mark that it took one handed to it, in order.
    #[test]
    fn a_message_handed_to_the_daemon_is_untaken_unless_the_thread_holds_it_anew() {
        let held = earlier();
        let sent = changed(
            earlier(),
            &[
                ThreadEvent::MessageWaiting { item: ItemId(2), text: "One".to_owned() },
                ThreadEvent::TurnStarted { message: ItemId(2) },
                ThreadEvent::MessageWaiting { item: ItemId(3), text: "Two".to_owned() },
            ],
        );
        let submitted = ["Earlier question", "One", "Two", "Two", "Three"].map(str::to_owned).to_vec();

        assert_eq!(untaken(&held, &sent, submitted), ["Earlier question", "Two", "Three"]);
    }
}
