//! The agent's list of its own work, as the conversation's row for it and the details column show it.

use lithium_client::data::{ItemKind, Thread, Todo, TodoState};
use opentui::prelude::*;
use opentui::style::Span;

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
pub fn count(todos: &[Todo], theme: &Theme) -> Span<'static> {
    let done = done(todos);
    format!("{done}/{}", todos.len()).fg(if done == todos.len() { theme.success } else { theme.muted })
}

pub fn mark(state: TodoState, theme: &Theme) -> Span<'static> {
    match state {
        TodoState::Done => "✓".fg(theme.success),
        TodoState::InProgress => "●".fg(theme.accent),
        TodoState::Pending => "○".fg(theme.muted),
    }
}

/// The text's color: only the one in progress stands out.
pub fn color(state: TodoState, theme: &Theme) -> Color {
    match state {
        TodoState::InProgress => theme.foreground,
        TodoState::Done | TodoState::Pending => theme.muted,
    }
}
