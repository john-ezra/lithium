//! The prompts the user sent in a thread, which Up and Down put back in the message box one by one, as T3 Code's
//! composer recalls them: Up goes back from the newest, Down forward again, and past the newest the box is empty.

use nullcode_protocol::{ItemId, ItemKind, Thread};

/// A prompt the user sent, as the box holds it again, and the message it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    message: ItemId,
    prompt: String,
}

/// The prompt last put in the box, and the message it was. The box is browsing the prompts while it holds that prompt
/// exactly; once the user changes it, it is a draft of its own again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position {
    message: ItemId,
    recalled: String,
}

/// Which way through the prompts a key goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Up: to the prompt before the one in the box, or the newest.
    Back,
    /// Down: to the prompt after the one in the box, or past the newest to an empty box.
    Forward,
}

/// What the box holds after a step, and where it then stands among the prompts: nowhere, past the newest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub position: Option<Position>,
    pub prompt: String,
}

/// The prompts the user sent in `thread`, oldest first: each message the user typed, without white space at its
/// ends, but for those of nothing else, and those no one typed, as the daemon's word to the agent of ended tasks and a
/// child thread's task from its parent. A prompt sent twice in a row counts once, as the later message.
pub fn entries(thread: &Thread) -> Vec<Entry> {
    let task = thread.delegated_from.as_ref().and_then(|_| thread.items.first()).map(|first| first.id);
    let mut entries: Vec<Entry> = Vec::new();
    let typed = thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage);
    for item in typed.filter(|item| Some(item.id) != task && thread.woken_by(item.id).next().is_none()) {
        let prompt = item.text.trim();
        if prompt.is_empty() {
            continue;
        }
        let entry = Entry { message: item.id, prompt: prompt.to_owned() };
        match entries.last_mut() {
            Some(last) if last.prompt == entry.prompt => *last = entry,
            _ => entries.push(entry),
        }
    }
    entries
}

/// The step `direction` makes from `position` through `entries`, the box holding `current`, if it makes one. Only a
/// box that holds what was last recalled is browsing; Up from any other recalls only into an empty box, and Down from
/// it does nothing, so that the keys move the cursor instead.
pub fn step(direction: Direction, entries: &[Entry], position: Option<&Position>, current: &str) -> Option<Step> {
    let active = position.filter(|position| position.recalled == current).and_then(|position| {
        let by_message = entries.iter().position(|entry| entry.message == position.message);
        by_message.or_else(|| entries.iter().rposition(|entry| entry.prompt == position.recalled))
    });
    let next = match (direction, active) {
        (Direction::Back, None) if !current.is_empty() => return None,
        (Direction::Back, None) => Some(entries.last()?),
        (Direction::Back, Some(at)) => Some(entries.get(at.checked_sub(1)?)?),
        (Direction::Forward, None) => return None,
        (Direction::Forward, Some(at)) => entries.get(at + 1),
    };
    Some(match next {
        Some(entry) => Step {
            position: Some(Position { message: entry.message, recalled: entry.prompt.clone() }),
            prompt: entry.prompt.clone(),
        },
        None => Step { position: None, prompt: String::new() },
    })
}
