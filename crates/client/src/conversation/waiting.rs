//! The messages waiting their turn, shown at the foot of the conversation in the order they will go, each with a word
//! for how it waits, so that a message sent while a turn runs is seen to be kept.

use super::{activity, words};
use crate::comments;
use crate::data::{ItemId, Thread, WaitingMessage};

pub struct Waiting<'a> {
    pub message: &'a WaitingMessage,
    /// What it says, or what woke the agent, as the line `line` gives of each title or summary.
    pub said: String,
    /// How it waits, or nothing for the message about to start its turn.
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
            let said = match message.requests_compaction() {
                true => words::COMPACTION.to_owned(),
                false => words::wake(thread, message.id, &line).unwrap_or_else(|| comments::shown(&message.text)),
            };
            let edited = editing == Some(message.id);
            let word = match (edited, message.held) {
                (true, _) => "editing",
                (false, true) => "queue paused",
                (false, false) if message.steering => "waiting to be read",
                (false, false) if starting == Some(message.id) => "",
                (false, false) => "queued",
            };
            Waiting { message, said, word, edited }
        })
        .collect()
}
