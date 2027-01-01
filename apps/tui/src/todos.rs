//! The agent's list of its own work, as the conversation's row for it and the details column show it.

use crate::theme::toned;
use lithium_client::conversation::todos;
use lithium_client::data::{Todo, TodoState};
use opentui::prelude::*;
use opentui::style::Span;

pub use lithium_client::conversation::todos::{HEADING, current, done};

/// How many are done of how many, lit as a success once all are.
pub fn count(list: &[Todo], theme: &Theme) -> Span<'static> {
    let (count, tone) = todos::count(list);
    count.fg(toned(theme, tone))
}

pub fn mark(state: TodoState, theme: &Theme) -> Span<'static> {
    let (mark, tone) = todos::mark(state);
    mark.fg(toned(theme, tone))
}

/// The text's color: only the one in progress, or the one that failed, stands out.
pub fn color(state: TodoState, theme: &Theme) -> Color {
    toned(theme, todos::tone(state))
}
