//! The client library's limits, drawn in a terminal: its forms as spans, and a window's meter as a line of cells.

use crate::fit::columns;
use crate::theme::toned;
use lithium_client::limits::{Form, filled};
use lithium_client::palette::Tone;
use opentui::prelude::*;
use opentui::style::Span;

pub fn spans(Form(parts): &Form, theme: &Theme) -> Vec<Span<'static>> {
    parts.iter().map(|(text, tone)| text.clone().fg(toned(theme, *tone))).collect()
}

pub fn width(app: &App, Form(parts): &Form) -> usize {
    parts.iter().map(|(text, _)| columns(app, text)).sum()
}

/// `width` columns, the part used in its tone.
pub fn meter(width: usize, percent: u8, tone: Tone, theme: &Theme) -> Vec<Span<'static>> {
    let used = filled(width, percent);
    vec!["━".repeat(used).fg(toned(theme, tone)), "━".repeat(width - used).fg(theme.track)]
}
