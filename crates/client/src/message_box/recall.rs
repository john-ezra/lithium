//! The prompts sent earlier that Up and Down bring back into an empty box, newest first.

use lithium_protocol::{ItemId, ItemKind, Thread};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    message: ItemId,
    prompt: String,
}

/// The box is browsing the prompts while it holds that prompt exactly; once the user changes it, it is a draft of its
/// own again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position {
    message: ItemId,
    recalled: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Back,
    Forward,
}

/// A `position` of `None` is past the newest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub position: Option<Position>,
    pub prompt: String,
}

/// Leaves out what no one typed: the daemon's word to the agent of ended tasks, and a child thread's task from its
/// parent. A prompt sent twice in a row counts once, as the later message.
pub fn entries(thread: &Thread) -> Vec<Entry> {
    let task = thread.parent_task();
    let mut entries: Vec<Entry> = Vec::new();
    let typed = thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage);
    for item in typed.filter(|item| Some(item.id) != task && !thread.is_wake(item.id)) {
        let typed = crate::comments::typed(&item.text);
        let prompt = typed.trim();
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

/// Up from a box that is not browsing recalls only into an empty box, and Down does nothing, so that the keys move the
/// cursor instead.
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
