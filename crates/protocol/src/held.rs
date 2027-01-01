//! What a client still holds of a thread it followed before, said as it opens the thread again, so that the daemon
//! sends only what its copy lacks.
//!
//! A thread's items and tasks change mostly near their ends, so an old copy of either list is right up to some entry
//! and stale from there. The client gives digests of stretches from the start of each list, the longest the whole of it
//! and the others ending ever further back; the daemon leaves out the longest that its own list starts with too. A
//! digest is of the entries themselves, so nothing is remembered of what was sent before, and an entry is left out only
//! where both ends hold the same one, whatever came between: a daemon that restarted, a rewind, or changes the client
//! never heard. Where no stretch matches, the thread is sent whole.

use crate::{ContentHash, Failure, Thread};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::iter;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    items: Stretches,
    tasks: Stretches,
}

impl Held {
    pub fn of(thread: &Thread) -> Self {
        Self { items: Stretches::of(&thread.items), tasks: Stretches::of(&thread.tasks) }
    }

    /// Takes out of `thread` what the client holds of it already; `None`, and `thread` as it was, where that is
    /// nothing.
    pub fn leave_out(&self, thread: &mut Thread) -> Option<LeftOut> {
        let left_out =
            LeftOut { items: self.items.shared_with(&thread.items), tasks: self.tasks.shared_with(&thread.tasks) };
        thread.items.drain(..left_out.items);
        thread.tasks.drain(..left_out.tasks);
        (left_out != LeftOut::default()).then_some(left_out)
    }
}

/// How many entries were left out from the start of each of a thread's lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    items: usize,
    tasks: usize,
}

impl LeftOut {
    /// The thread whole again, with what was left out put back from `held`, the copy the client named as it asked.
    /// Fails where that holds less than was left out.
    pub fn put_back(self, mut thread: Box<Thread>, held: Option<&Thread>) -> Result<Box<Thread>, Failure> {
        let short = || Failure::failed("the daemon left out more of the thread than is held here");
        let (items, tasks) = held.map_or((&[][..], &[][..]), |held| (&held.items, &held.tasks));
        let (items, tasks) = items.get(..self.items).zip(tasks.get(..self.tasks)).ok_or_else(short)?;
        thread.items.splice(0..0, items.iter().cloned());
        thread.tasks.splice(0..0, tasks.iter().cloned());
        Ok(thread)
    }
}

/// Of a list, how long each stretch from its start is and that stretch's digest, the shortest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
struct Stretches(Vec<(usize, ContentHash)>);

impl Stretches {
    /// The whole list, then all but its last entry, its last two, its last four, and so on. So a change some way from
    /// the end costs at most twice that way, and a list of thousands is named in a dozen digests.
    fn of(entries: &[impl Serialize]) -> Self {
        let back = iter::once(0).chain(iter::successors(Some(1_usize), |back| back.checked_mul(2)));
        let mut lengths: Vec<usize> = back.map_while(|back| entries.len().checked_sub(back)).collect();
        lengths.retain(|length| *length > 0);
        lengths.reverse();
        Self(digests(entries, lengths).collect())
    }

    /// The length of the longest that `entries` starts with too.
    fn shared_with(&self, entries: &[impl Serialize]) -> usize {
        let own = digests(entries, self.0.iter().map(|(length, _)| *length));
        own.zip(&self.0).take_while(|(own, held)| own == *held).last().map_or(0, |((length, _), _)| length)
    }
}

/// The digest of the first entries, as many as each of `lengths` says, until one is short of the one before or more
/// than there are.
fn digests(
    entries: &[impl Serialize],
    lengths: impl IntoIterator<Item = usize>,
) -> impl Iterator<Item = (usize, ContentHash)> {
    let (mut hashing, mut hashed, mut json) = (Sha256::new(), 0, Vec::new());
    lengths.into_iter().map_while(move |length| {
        for entry in entries.get(hashed..length)? {
            json.clear();
            serde_json::to_writer(&mut json, entry).expect("protocol messages have string keys and always encode");
            hashing.update(&json);
        }
        hashed = length;
        Some((length, ContentHash(hashing.clone().finalize().into())))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AcceptedAnswers, Answer, Attachment, ItemId, ItemKind, Task, TaskStatus, ThreadEvent, ThreadId, ThreadUpdate,
        decode, encode,
    };

    fn turn(thread: &mut Thread, first: u64, says: &str) {
        let (message, reply) = (ItemId(first), ItemId(first + 1));
        let waiting = ThreadEvent::MessageWaiting {
            item: message,
            text: format!("Say {says}"),
            send_id: None,
            agent: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        };
        let (kind, text) = (ItemKind::AssistantText, says.to_owned());
        for event in [
            waiting,
            ThreadEvent::TurnStarted { message, at: Some(first) },
            ThreadEvent::ItemStarted { item: reply, kind, text, at: Some(first) },
            ThreadEvent::ItemCompleted { item: reply, at: Some(first) },
            ThreadEvent::TurnCompleted { at: Some(first) },
        ] {
            thread.apply(&event);
        }
    }

    fn asked(item: u64) -> ThreadEvent {
        let (item, text, takes) = (ItemId(item), "Run it?".to_owned(), AcceptedAnswers::default());
        ThreadEvent::Asked { item, text, call: None, input: None, takes, at: Some(9) }
    }

    fn delegated(id: u32) -> ThreadEvent {
        let task = Task {
            id,
            child: ThreadId(100 + u64::from(id)),
            child_message: None,
            machine: None,
            member: None,
            title: "Look".to_owned(),
            agent: "test".to_owned(),
            selection: None,
            request: None,
            after: None,
            ended: None,
            delivered: None,
            native: None,
            progress: None,
            started: Some(1),
        };
        ThreadEvent::TaskStarted { task: Box::new(task) }
    }

    /// The quiet fault is a conversation that reads right and is not the daemon's: something missing, twice, or as it
    /// was before the link dropped.
    #[test]
    fn a_thread_opened_again_is_the_daemons_whatever_came_between_and_only_what_changed_is_sent() {
        let mut held = Thread::new(ThreadId(3), "test", "/work/project");
        for at in 0..20 {
            turn(&mut held, at * 2, "something");
        }
        held.apply(&asked(40));
        held.apply(&delegated(1));
        held.apply(&delegated(2));
        let with = |events: &[ThreadEvent]| {
            let mut thread = held.clone();
            events.iter().for_each(|event| thread.apply(event));
            thread
        };
        let rewound = ThreadEvent::Rewound { message: ItemId(30) };
        let mut taken_back_and_asked_anew = with(std::slice::from_ref(&rewound));
        turn(&mut taken_back_and_asked_anew, 41, "something else");
        let mut one_more_turn = held.clone();
        turn(&mut one_more_turn, 41, "more");
        let answered = ThreadEvent::Answered { item: ItemId(40), answer: Answer::Allow, at: Some(10) };
        let result = Attachment::Inline { media_type: "text/plain".to_owned(), text: "Found".to_owned() };
        let ended =
            ThreadEvent::TaskEnded { task: 1, status: TaskStatus::Completed, result, at: Some(11), unmade: false };
        let earlier_item = ThreadEvent::TextAppended { item: ItemId(29), text: " and then some".to_owned() };
        let mut another = Thread::new(ThreadId(3), "test", "/work/project");
        turn(&mut another, 0, "nothing alike");

        // With how many items and tasks each has sent, of the 41 and 2 held.
        for (now, sent, how) in [
            (held.clone(), (0, 0), "nothing changed"),
            (one_more_turn, (2, 0), "one more turn"),
            (with(&[answered]), (1, 0), "a request answered elsewhere"),
            (with(&[ended]), (0, 2), "a task ended"),
            (with(&[earlier_item]), (16, 0), "an earlier item changed"),
            (with(&[rewound]), (5, 0), "taken back"),
            (taken_back_and_asked_anew, (7, 0), "taken back and asked anew"),
            (another, (2, 0), "another conversation"),
        ] {
            let said: Held = decode(std::str::from_utf8(&encode(&Held::of(&held))).unwrap()).unwrap();
            let mut thread = Box::new(now.clone());
            let left_out = said.leave_out(&mut thread).unwrap_or_default();
            assert_eq!((thread.items.len(), thread.tasks.len()), sent, "{how}");
            let mut resumed = held.clone();
            resumed.take(ThreadUpdate::Resumed { thread, left_out }).unwrap();
            assert_eq!(resumed, now, "{how}");
        }
    }
}
