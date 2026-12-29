//! The messages waiting their turn, shown at the foot of the conversation in the order they will go, each with a word
//! for how it waits, so that a message sent while a turn runs is seen to be kept.

use super::{activity, words};
use crate::comments;
use crate::data::{ItemId, Thread, WaitingMessage};

pub struct Waiting<'a> {
    pub message: &'a WaitingMessage,
    /// A notification from a pull request watch or a task the agent delegated.
    pub wake: bool,
    /// The user's words or a notification with its pending state inline.
    pub said: String,
    /// What to say over a message no person typed, as [`words::scheduled`] gives it.
    pub sent_by: Option<String>,
    /// The label under a message, empty for a notification or a turn about to start.
    pub word: &'static str,
    /// The message box edits it.
    pub edited: bool,
}

/// Those of the thread's waiting messages the conversation shows, in their order. A compaction about to start shows
/// only on the activity line, which says it is under way.
pub fn shown<'a>(
    thread: &'a Thread,
    reachable: bool,
    editing: Option<ItemId>,
    line: impl Fn(&str) -> String,
) -> Vec<Waiting<'a>> {
    let starting = activity::starting(thread, reachable).map(|message| message.id);
    let shown =
        thread.waiting.iter().filter(|message| !(message.requests_compaction() && starting == Some(message.id)));
    shown
        .map(|message| {
            let wake = words::wake(thread, message.id, &line);
            let edited = editing == Some(message.id);
            let word = match (edited, message.held) {
                (true, _) => "editing",
                (false, true) => "queue paused",
                (false, false) if message.steering => "waiting to be read",
                (false, false) if wake.is_none() && starting == Some(message.id) => "",
                (false, false) => "queued",
            };
            if let Some(wake) = wake {
                let said = format!("{wake} · {word}");
                return Waiting { message, wake: true, said, sent_by: None, word: "", edited: false };
            }
            let said = match message.requests_compaction() {
                true => words::COMPACTION.to_owned(),
                false => comments::shown(&message.text),
            };
            let sent_by = message.scheduled_task.as_deref().map(|title| words::scheduled(title, &message.text, &line));
            Waiting { message, wake: false, said, sent_by, word, edited }
        })
        .collect()
}

/// The word under a message sent whose daemon has yet to show it took it.
pub fn on_its_way(reachable: bool) -> &'static str {
    match reachable {
        true => "sending",
        false => "waiting for the connection",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::{ThreadEvent, ThreadId};

    #[test]
    fn a_queued_watch_update_keeps_its_source_even_when_the_user_sends_the_same_text() {
        let mut thread = Thread::new(ThreadId(1), "test", "/srv/p");
        let update = "#7: checks passed";
        thread.apply(&ThreadEvent::MessageWaiting {
            item: ItemId(1),
            text: update.to_owned(),
            agent: None,
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        });
        thread.apply(&ThreadEvent::WakeWaiting {
            item: ItemId(2),
            text: update.to_owned(),
            tasks: Vec::new(),
            news: Some(update.to_owned()),
            question: None,
            held: false,
        });

        let waiting = shown(&thread, true, None, str::to_owned);
        let sources: Vec<_> = waiting.iter().map(|row| (row.message.id, row.wake)).collect();
        assert_eq!(sources, [(ItemId(1), false), (ItemId(2), true)]);
    }
}
