//! Whether a thread the daemon sends is the one the interface holds a copy of, under the same number.
//!
//! A thread number names a thread only within one daemon's state: a daemon that comes back on the same socket with
//! other state numbers its own threads from the same start. A thread started since starts were named carries the
//! identifier of its start, which is random, so it is the thread held if, and only if, it carries the one the copy
//! carries, whatever either holds: what the daemon sends then replaces the copy, and the messages handed to the daemon
//! for it that it does not hold are its to be sent again. A thread kept before starts were named carries none, and
//! for it the interface can only guess, from what the copy holds: the daemon's thread only ever grows, so it is
//! likely the one held if it goes on from the copy, so far as the copy can tell, and it is not sent anything again.

use nullcode_protocol::{Item, ItemId, ItemKind, ItemState, SendId, Thread};

/// Whether `sent`, the daemon's thread as a new connection opens it, is the thread `held` is the interface's copy of,
/// for which the messages named `submitted` were handed to the daemon and not yet shown taken: by the identifier of
/// the start that made it, where both carry one, and by [`goes_on`] where neither does, for a thread kept before
/// starts were named. A thread that carries one where the copy carries none, or the other way round, is another.
pub fn same(held: &Thread, sent: &Thread, submitted: &[SendId]) -> bool {
    match (held.started_by, sent.started_by) {
        (Some(held_by), Some(sent_by)) => held_by == sent_by,
        (None, None) => goes_on(held, sent, submitted),
        _ => false,
    }
}

/// Whether `sent` goes on from `held`, so far as `held` can tell: of the same agent and folder, its items beginning
/// with those held, each as it was or, for one still being written, as it went on, and every message held as waiting
/// still there, waiting or in the conversation, by the same name; and, where `held` holds nothing, still empty or
/// beginning with a message of `submitted`. Threads that agree in everything the copy holds cannot be told apart this
/// way until they differ in something it holds.
fn goes_on(held: &Thread, sent: &Thread, submitted: &[SendId]) -> bool {
    let accounted = !held.items.is_empty()
        || !held.waiting.is_empty()
        || messages(sent).next().is_none_or(|(_, _, first)| first.is_some_and(|first| submitted.contains(&first)));
    held.agent == sent.agent
        && held.folder == sent.folder
        && accounted
        && held.items.len() <= sent.items.len()
        && held.items.iter().zip(&sent.items).all(|(held, sent)| item_goes_on(held, sent))
        && held.waiting.iter().all(|waiting| {
            messages(sent).any(|message| message == (waiting.id, waiting.text.as_str(), waiting.send_id))
        })
}

/// Whether `sent` is the item `held` as it went on: an item that has ended is as it was, and one still being written
/// may have grown, and ended, or been cut off: a daemon that stopped during it fails it, and may have lost the end of
/// its text that it had not yet written, which is up to its last second. Questions still open grow by their replies
/// in the same way, asking what they asked.
fn item_goes_on(held: &Item, sent: &Item) -> bool {
    let alike = held.id == sent.id
        && held.kind == sent.kind
        && held.request.map(|request| (request.call, request.deliberate))
            == sent.request.map(|request| (request.call, request.deliberate));
    let cut_off = sent.state == ItemState::Failed;
    match held.state {
        ItemState::Open => {
            alike
                && (sent.text.starts_with(&held.text) || cut_off && held.text.starts_with(&sent.text))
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

/// The user's messages in `thread`, waiting or in the conversation, by id, text, and name, the first first.
fn messages(thread: &Thread) -> impl Iterator<Item = (ItemId, &str, Option<SendId>)> {
    let spoken = thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage);
    let spoken = spoken.map(|item| (item.id, item.text.as_str(), item.send_id));
    spoken.chain(thread.waiting.iter().map(|waiting| (waiting.id, waiting.text.as_str(), waiting.send_id)))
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
            ThreadEvent::MessageWaiting { item: ItemId(2), text: "Next".to_owned(), send_id: None, selection: None },
            ThreadEvent::TurnStarted { message: ItemId(2) },
            ThreadEvent::ItemStarted { item: ItemId(3), kind: ItemKind::AssistantText, text: "Hello from".to_owned() },
        ]
    }

    /// A thread named by its start is the thread held if, and only if, it carries the identifier the copy carries,
    /// whatever either holds: one of another state, of the same number, agent, and folder, and empty as the copy is,
    /// is another; the thread held, to which another client sent its first message while the link was down, is the
    /// one held. A thread kept before starts were named is never taken for one named, nor the other way round.
    #[test]
    fn a_thread_named_by_its_start_is_the_one_held_by_that_name_alone() {
        let empty = Thread { started_by: Some(SendId::new().unwrap()), ..Thread::new(ThreadId(1), "test", "/srv/p") };
        let elsewhere = Thread { started_by: Some(SendId::new().unwrap()), ..empty.clone() };
        let sent_meanwhile = changed(
            empty.clone(),
            &[ThreadEvent::MessageWaiting {
                item: ItemId(0),
                text: "From elsewhere".to_owned(),
                send_id: None,
                selection: None,
            }],
        );
        let kept_before = Thread { started_by: None, ..empty.clone() };

        assert!(same(&empty, &sent_meanwhile, &[]), "the thread held, sent its first message meanwhile");
        assert!(same(&sent_meanwhile, &empty, &[]), "the thread held, as it came back after losing what it held");
        assert!(!same(&empty, &elsewhere, &[]), "another state's thread of the same number, as empty");
        assert!(!same(&empty, &kept_before, &[]), "a thread kept before starts were named");
        assert!(!same(&kept_before, &empty, &[]), "a thread named, for a copy of one kept before");
        assert!(same(&kept_before, &kept_before.clone(), &[]), "a thread kept before, as it was");
    }

    /// For a thread kept before starts were named, a message held as waiting is told by its name as well as its
    /// place and text: two messages of the same words, under different names, are two messages.
    #[test]
    fn a_message_held_as_waiting_goes_on_only_under_its_own_name() {
        let [mine, theirs] = [(); 2].map(|()| SendId::new().unwrap());
        let waiting = |send_id| {
            changed(
                earlier(),
                &[ThreadEvent::MessageWaiting {
                    item: ItemId(2),
                    text: "Same words".to_owned(),
                    send_id: Some(send_id),
                    selection: None,
                }],
            )
        };

        assert!(goes_on(&waiting(mine), &waiting(mine), &[]), "the same message");
        assert!(!goes_on(&waiting(mine), &waiting(theirs), &[]), "another message of the same words");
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
                        ThreadEvent::MessageWaiting {
                            item: ItemId(4),
                            text: "Another".to_owned(),
                            send_id: None,
                            selection: None,
                        },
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
            assert!(goes_on(&held, &sent, &[]), "{how}");
        }
        let waiting = changed(earlier(), &reply_started()[..1]);
        assert!(goes_on(&waiting, &held, &[]), "a message that waited joined the conversation");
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
            assert!(!goes_on(held, &sent, &[]), "{how}");
        }
    }

    /// A copy that holds nothing tells nothing of its thread: it is continued by a thread still empty, or by one
    /// whose first message was handed to the daemon for it, taken and answered while the link was down, which it
    /// tells by the message's name, never its text; any other thread of its number, folder, and agent is another.
    #[test]
    fn an_empty_copy_is_continued_only_by_what_it_can_account_for() {
        let empty = Thread::new(ThreadId(7), "test", "/srv/project");
        let [handed, elsewhere] = [(); 2].map(|()| SendId::new().unwrap());
        let answered = |send_id: Option<SendId>| {
            changed(
                empty.clone(),
                &[
                    ThreadEvent::MessageWaiting { item: ItemId(0), text: "Hello".to_owned(), send_id, selection: None },
                    ThreadEvent::TurnStarted { message: ItemId(0) },
                    ThreadEvent::ItemStarted { item: ItemId(1), kind: ItemKind::AssistantText, text: "Hi".into() },
                    ThreadEvent::ItemCompleted { item: ItemId(1) },
                    ThreadEvent::TurnCompleted,
                ],
            )
        };
        let submitted = [handed];

        assert!(goes_on(&empty, &empty, &submitted), "a thread still empty");
        assert!(goes_on(&empty, &answered(Some(handed)), &submitted), "its first message, taken and answered");
        let others = [("of the same text", Some(elsewhere)), ("of the same text, unnamed", None)];
        for (how, send_id) in others {
            assert!(!goes_on(&empty, &answered(send_id), &submitted), "another thread, its first message {how}");
            assert!(!goes_on(&empty, &answered(send_id), &[]), "another, with a draft only, its first message {how}");
        }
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

        assert!(goes_on(&held, &shorter(ItemState::Failed), &[]), "cut off");
        assert!(!goes_on(&held, &shorter(ItemState::Open), &[]), "still being written");
        assert!(!goes_on(&held, &shorter(ItemState::Complete), &[]), "complete");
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
                    ThreadEvent::MessageWaiting {
                        item: ItemId(2),
                        text: "Next".to_owned(),
                        send_id: None,
                        selection: None,
                    },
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

        assert!(goes_on(&held, &asking(1, ItemState::Open), &[]), "as it was");
        assert!(goes_on(&held, &asking(2, ItemState::Complete), &[]), "replied to meanwhile");
        assert!(goes_on(&held, &asking(0, ItemState::Failed), &[]), "cut off");
        assert!(!goes_on(&held, &asking(0, ItemState::Open), &[]), "fewer replies, still open");
        assert!(!goes_on(&held, &asked_otherwise, &[]), "asking otherwise");
    }
}
