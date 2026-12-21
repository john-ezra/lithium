//! The agent's list of its own work, as the conversation's row for it and the details column show it.

use crate::data::{ItemKind, Thread, Todo, TodoState};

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
