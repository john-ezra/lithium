//! How many lines a change adds and removes, as `+12 −3`.

use crate::look::{Look, SMALL_CODE, UNIT, tabular};
use gpui::{App, Div, ParentElement, Styled, div};
use lithium_client::details;

/// The lines added in the success color and those removed in the error color, each behind its sign, so that neither
/// is told by its color alone: in the monospace face, its figures as wide as one another, so that the counts of
/// rows one above the other line up.
pub fn counts(added: u64, removed: u64, cx: &App) -> Div {
    let look = Look::global(cx);
    let (added, removed) = details::lines(added, removed);
    div()
        .flex_none()
        .flex()
        .gap(UNIT * 1.5)
        .font_family(look.mono.clone())
        .text_size(SMALL_CODE)
        .font_features(tabular())
        .whitespace_nowrap()
        .child(div().text_color(look.colors.success).child(added))
        .child(div().text_color(look.colors.error).child(removed))
}
