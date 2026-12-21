//! The agent's list of its own work, as the conversation's row for it and the details column show it.

use crate::data::{ItemKind, Thread, Todo, TodoState};
use crate::palette::Tone;

pub const HEADING: &str = "Tasks";

/// The list the agent last said, in the last turn it said one in; `None` where that list is empty, as T3 Code shows
/// none then.
pub fn latest(thread: &Thread) -> Option<&[Todo]> {
    let last = thread.items.iter().rfind(|item| item.kind == ItemKind::Todos)?;
    Some(&last.todos[..]).filter(|todos| !todos.is_empty())
}

pub fn done(todos: &[Todo]) -> usize {
    todos.iter().filter(|todo| todo.state == TodoState::Done).count()
}

/// The one in progress, or else the first yet to start.
pub fn current(todos: &[Todo]) -> Option<&Todo> {
    let first = |state| todos.iter().find(|todo| todo.state == state);
    first(TodoState::InProgress).or_else(|| first(TodoState::Pending))
}

/// How many are done of how many, lit as a success once all are.
pub fn count(todos: &[Todo]) -> (String, Tone) {
    let done = done(todos);
    let tone = if done == todos.len() { Tone::Success } else { Tone::Muted };
    (format!("{done}/{}", todos.len()), tone)
}

/// The mark before each, in its tone.
pub fn mark(state: TodoState) -> (&'static str, Tone) {
    match state {
        TodoState::Done => ("✓", Tone::Success),
        TodoState::InProgress => ("●", Tone::Accent),
        TodoState::Pending => ("○", Tone::Muted),
    }
}

/// The text's tone: only the one in progress stands out.
pub fn tone(state: TodoState) -> Tone {
    match state {
        TodoState::InProgress => Tone::Foreground,
        TodoState::Done | TodoState::Pending => Tone::Muted,
    }
}
