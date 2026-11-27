//! What a thread the daemon sends says of the copy the interface held of it, and of the messages handed to the
//! daemon for it.
//!
//! A thread number names a thread only within one daemon's state: a daemon that comes back on the same socket with
//! other state numbers its own threads from the same start. The daemon's thread only ever grows, so the thread the
//! interface held is still the daemon's only if what the daemon sends goes on from it, and only so far as the copy
//! held can tell. The rule is one: what the daemon sends continues the copy if it begins with everything the copy
//! holds and holds nothing the copy, and the messages handed to the daemon for it, cannot account for at its start. A
//! copy that holds something tells its thread by it; a copy that holds nothing, as a new thread's before the daemon
//! shows its first message, tells nothing, so it is continued only by a thread still empty, or by one whose first
//! message is one handed to the daemon for it. Threads of two states that agree in everything the copy holds cannot
//! be told apart until they differ in something it holds.

use nullcode_protocol::{Item, ItemId, ItemKind, ItemState, Thread};

/// Whether `sent`, the daemon's thread as a new connection opens it, continues `held`, the interface's copy of the
/// thread of that number, for which `submitted` were handed to the daemon and not yet shown taken: of the same agent
/// and folder, its items beginning with those held, each as it was or, for one still being written, as it went on,
/// and every message held as waiting still there, waiting or in the conversation; and, where `held` holds nothing,
/// still empty or beginning with a message of `submitted`.
pub fn continues(held: &Thread, sent: &Thread, submitted: &[String]) -> bool {
    let accounted = !held.items.is_empty()
        || !held.waiting.is_empty()
        || messages(sent).next().is_none_or(|(_, first)| submitted.iter().any(|text| text == first));
    held.agent == sent.agent
        && held.folder == sent.folder
        && accounted
        && held.items.len() <= sent.items.len()
        && held.items.iter().zip(&sent.items).all(|(held, sent)| goes_on(held, sent))
        && held.waiting.iter().all(|waiting| messages(sent).any(|(id, text)| id == waiting.id && text == waiting.text))
}

/// Whether `sent` is the item `held` as it went on: an item that has ended is as it was, and one still being written
/// may have grown, and ended, or been cut off: a daemon that stopped during it fails it, and may have lost the end of
/// its text that it had not yet written, which is up to its last second. Questions still open grow by their replies
/// in the same way, asking what they asked.
fn goes_on(held: &Item, sent: &Item) -> bool {
    let same = held.id == sent.id
        && held.kind == sent.kind
        && held.request.map(|request| (request.call, request.deliberate))
            == sent.request.map(|request| (request.call, request.deliberate));
    let cut_off = sent.state == ItemState::Failed;
    match held.state {
        ItemState::Open => {
            same && (sent.text.starts_with(&held.text) || cut_off && held.text.starts_with(&sent.text))
                && (sent.attachments.starts_with(&held.attachments)
                    || cut_off && held.attachments.starts_with(&sent.attachments))
                && match (&held.questions, &sent.questions) {
                    (Some(held), Some(sent)) => {
                        held.asked == sent.asked
                            && (sent.replies.starts_with(&held.replies)
                                || cut_off && held.replies.starts_with(&sent.replies))
                    }
                    (held, sent) => held.is_none() && sent.is_none(),
                }
        }
        ItemState::Complete | ItemState::Failed => held == sent,
    }
}

/// The user's messages in `thread`, waiting or in the conversation, by id and text, the first first.
fn messages(thread: &Thread) -> impl Iterator<Item = (ItemId, &str)> {
    let spoken = thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage);
    let spoken = spoken.map(|item| (item.id, item.text.as_str()));
    spoken.chain(thread.waiting.iter().map(|waiting| (waiting.id, waiting.text.as_str())))
}

/// The messages `after`, a copy of a thread, holds that `before`, the copy it replaces, did not, in order.
pub fn gained<'a>(before: &Thread, after: &'a Thread) -> Vec<&'a str> {
    let known: Vec<ItemId> = messages(before).map(|(id, _)| id).collect();
    messages(after).filter(|(id, _)| !known.contains(id)).map(|(_, text)| text).collect()
}

/// Takes it that the daemon took what `gained`, the messages a copy of the thread gained, shows it took of
/// `submitted`, the texts handed to it for the thread and not yet shown taken: each message gained settles the first
/// of them with its text. The daemon says nothing of whose a message is, so one of the same text is taken as it.
pub fn settle<'a>(submitted: &mut Vec<String>, gained: impl IntoIterator<Item = &'a str>) {
    for gained in gained {
        if let Some(taken) = submitted.iter().position(|text| text == gained) {
            submitted.remove(taken);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::earlier;
    use nullcode_protocol::{Attachment, Choice, ItemId, ItemKind, Question, Reply, ThreadEvent, ThreadId};

    fn changed(mut thread: Thread, events: &[ThreadEvent]) -> Thread {
        for event in events {
            thread.apply(event);
        }
        thread
    }

    fn reply_started() -> Vec<ThreadEvent> {
        vec![
            ThreadEvent::MessageWaiting { item: ItemId(2), text: "Next".to_owned(), send_id: None },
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
                        ThreadEvent::MessageWaiting { item: ItemId(4), text: "Another".to_owned(), send_id: None },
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
            assert!(continues(&held, &sent, &[]), "{how}");
        }
        let waiting = changed(earlier(), &reply_started()[..1]);
        assert!(continues(&waiting, &held, &[]), "a message that waited joined the conversation");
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
            assert!(!continues(held, &sent, &[]), "{how}");
        }
    }

    /// A message the daemon holds that the copy held did not is the mark that it took one handed to it, in order.
    #[test]
    fn a_message_handed_to_the_daemon_is_settled_by_a_message_the_thread_gains_of_its_text() {
        let held = earlier();
        let sent = changed(
            earlier(),
            &[
                ThreadEvent::MessageWaiting { item: ItemId(2), text: "One".to_owned(), send_id: None },
                ThreadEvent::TurnStarted { message: ItemId(2) },
                ThreadEvent::MessageWaiting { item: ItemId(3), text: "Two".to_owned(), send_id: None },
            ],
        );
        let mut submitted = ["Earlier question", "One", "Two", "Two", "Three"].map(str::to_owned).to_vec();

        settle(&mut submitted, gained(&held, &sent));

        assert_eq!(submitted, ["Earlier question", "Two", "Three"]);
    }

    /// A copy that holds nothing tells nothing of its thread: it is continued by a thread still empty, or by one
    /// whose first message was handed to the daemon for it, taken and answered while the link was down; any other
    /// thread of its number, folder, and agent is another.
    #[test]
    fn an_empty_copy_is_continued_only_by_what_it_can_account_for() {
        let empty = Thread::new(ThreadId(7), "test", "/srv/project");
        let answered = |text: &str| {
            changed(
                empty.clone(),
                &[
                    ThreadEvent::MessageWaiting { item: ItemId(0), text: text.to_owned(), send_id: None },
                    ThreadEvent::TurnStarted { message: ItemId(0) },
                    ThreadEvent::ItemStarted { item: ItemId(1), kind: ItemKind::AssistantText, text: "Hi".into() },
                    ThreadEvent::ItemCompleted { item: ItemId(1) },
                    ThreadEvent::TurnCompleted,
                ],
            )
        };
        let submitted = ["Hello".to_owned()];

        assert!(continues(&empty, &empty, &submitted), "a thread still empty");
        assert!(continues(&empty, &answered("Hello"), &submitted), "its first message, taken and answered");
        assert!(!continues(&empty, &answered("Another state's question"), &submitted), "another thread");
        assert!(!continues(&empty, &answered("Another state's question"), &[]), "another, with a draft only");
    }

    /// A reply still being written that comes back shorter was cut off, which the daemon says by failing it; one it
    /// sends shorter and still being written, or complete, is not the reply held.
    #[test]
    fn a_reply_comes_back_shorter_only_as_cut_off() {
        let held = changed(earlier(), &reply_started());
        let shorter = |state| {
            let mut sent = held.clone();
            sent.items[3].text = "Hello".to_owned();
            sent.items[3].state = state;
            sent
        };

        assert!(continues(&held, &shorter(ItemState::Failed), &[]), "cut off");
        assert!(!continues(&held, &shorter(ItemState::Open), &[]), "still being written");
        assert!(!continues(&held, &shorter(ItemState::Complete), &[]), "complete");
    }

    /// Questions still open may have gained replies while the link was down, which continues them, as may questions
    /// a stopping daemon failed having lost replies it had not yet written; questions that ask otherwise, or that
    /// come back with fewer replies and still open, are not the ones held.
    #[test]
    fn open_questions_go_on_by_gaining_replies_and_come_back_with_fewer_only_as_cut_off() {
        let question = |text: &str| Question {
            header: String::new(),
            text: text.to_owned(),
            choices: ["A", "B"].map(|label| Choice { label: label.to_owned(), description: String::new() }).to_vec(),
            several: false,
        };
        let asking = |replies: usize, state| {
            let mut thread = changed(
                earlier(),
                &[
                    ThreadEvent::MessageWaiting { item: ItemId(2), text: "Next".to_owned(), send_id: None },
                    ThreadEvent::TurnStarted { message: ItemId(2) },
                    ThreadEvent::Questioned { item: ItemId(3), questions: vec![question("One?"), question("Two?")] },
                ],
            );
            for reply in [Reply::Chose(vec![0]), Reply::Chose(vec![1])].into_iter().take(replies) {
                thread.apply(&ThreadEvent::Replied { item: ItemId(3), reply });
            }
            thread.items[3].state = state;
            thread
        };
        let held = asking(1, ItemState::Open);
        let mut asked_otherwise = held.clone();
        asked_otherwise.items[3].questions.as_mut().unwrap().asked[1] = question("Three?");

        assert!(continues(&held, &asking(1, ItemState::Open), &[]), "as it was");
        assert!(continues(&held, &asking(2, ItemState::Complete), &[]), "replied to meanwhile");
        assert!(continues(&held, &asking(0, ItemState::Failed), &[]), "cut off");
        assert!(!continues(&held, &asking(0, ItemState::Open), &[]), "fewer replies, still open");
        assert!(!continues(&held, &asked_otherwise, &[]), "asking otherwise");
    }
}
