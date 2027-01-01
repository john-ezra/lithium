//! The agent's list of its own work, as the conversation's row for it and the details column show it.

use crate::data::{Item, ItemKind, Thread, Todo, TodoState};
use crate::palette::Tone;
use lithium_protocol::WORKFLOW_AGENT;

pub const HEADING: &str = "Tasks";

/// The list the agent last said, in the last turn it said one in; `None` where that list is empty.
pub fn latest(thread: &Thread) -> Option<&[Todo]> {
    last(thread).map(|list| &list.todos[..])
}

/// [`latest`], where the thread runs a workflow, whose steps it then is.
pub fn steps(thread: &Thread) -> Option<&Item> {
    last(thread).filter(|_| thread.agent == WORKFLOW_AGENT)
}

fn last(thread: &Thread) -> Option<&Item> {
    thread.items.iter().rfind(|item| item.kind == ItemKind::Todos).filter(|list| !list.todos.is_empty())
}

pub fn done(todos: &[Todo]) -> usize {
    todos.iter().filter(|todo| todo.state == TodoState::Done).count()
}

/// The one a run failed in, or else the one in progress, or else the first yet to start.
pub fn current(todos: &[Todo]) -> Option<&Todo> {
    let first = |state| todos.iter().find(|todo| todo.state == state);
    first(TodoState::Failed).or_else(|| first(TodoState::InProgress)).or_else(|| first(TodoState::Pending))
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
        TodoState::Failed => ("✕", Tone::Error),
    }
}

/// The text's tone: only the one in progress, or the one that failed, stands out.
pub fn tone(state: TodoState) -> Tone {
    match state {
        TodoState::InProgress | TodoState::Failed => Tone::Foreground,
        TodoState::Done | TodoState::Pending => Tone::Muted,
    }
}
