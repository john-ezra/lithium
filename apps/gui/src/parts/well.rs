//! The well: the surface of what is sunk into a pane to be read as it was printed, a piece of code or what a command
//! gave back.

use crate::look::{HAIRLINE, Look, round};
use gpui::{App, Div, Styled, div};

/// A well: its sunk tone, a hairline around it, and a block's corners. What it holds is added to it.
///
/// What it holds keeps inside its corners by standing clear of its edge, so give it padding. The one thing that runs
/// edge to edge in it is a head along its top, which [`super::card_head`] rounds to match.
pub fn well(cx: &App) -> Div {
    let tones = Look::global(cx).tones;
    div().rounded(round::BLOCK).border(HAIRLINE).border_color(tones.line).bg(tones.well)
}
