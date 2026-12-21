//! The agent's list of its own work, as the conversation's row for it and the details column show it.

use lithium_client::data::{Todo, TodoState};
use opentui::prelude::*;
use opentui::style::Span;

pub use lithium_client::conversation::todos::{HEADING, current, done, latest};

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
