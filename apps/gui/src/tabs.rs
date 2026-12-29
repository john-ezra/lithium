//! Choices named side by side in words alone, as a dialog names the stretches of time it shows. The chosen one is told
//! by the text's color and its weight, never by a filled bar. Choices that each stand in a box, the one in force lit,
//! are [`crate::parts::choice`].

use crate::look::{EMPHASIS, Look};
use gpui::{App, Div, ElementId, FontWeight, InteractiveElement, ParentElement, Stateful, Styled, div};

/// A choice among others: chosen, it is in the text's color and weight, and else quiet until the pointer is on it,
/// whatever weight the words around it are in.
pub fn plain(id: impl Into<ElementId>, name: &'static str, chosen: bool, cx: &App) -> Stateful<Div> {
    let colors = Look::global(cx).colors;
    let choice = div().id(id).cursor_pointer().child(name);
    match chosen {
        true => choice.text_color(colors.foreground).font_weight(EMPHASIS),
        false => choice
            .text_color(colors.muted)
            .font_weight(FontWeight::NORMAL)
            .hover(|choice| choice.text_color(colors.foreground)),
    }
}
