//! Choices side by side, as a dialog names its views and the stretches of time it shows: plain, or boxed and lit when
//! chosen. In the look's palette, flat and square as a dialog's frame.

use crate::look::{LINE, Look, UNIT};
use gpui::prelude::FluentBuilder as _;
use gpui::{App, Div, ElementId, FontWeight, InteractiveElement, ParentElement, Stateful, Styled, div};

/// A choice among others: chosen, it is in the text's color and weight, and else muted.
pub fn plain(id: impl Into<ElementId>, name: &'static str, chosen: bool, cx: &App) -> Stateful<Div> {
    let colors = Look::global(cx).colors;
    let choice = div().id(id).cursor_pointer().line_height(LINE).child(name);
    if chosen {
        choice.text_color(colors.foreground).font_weight(FontWeight::SEMIBOLD)
    } else {
        choice.text_color(colors.muted).font_weight(FontWeight::NORMAL)
    }
}

/// A choice in a box that is lit when chosen, as a dialog's views are named in its title. One not chosen keeps the
/// box's room, so that choosing moves none of them.
pub fn boxed(id: impl Into<ElementId>, name: &'static str, chosen: bool, cx: &App) -> Stateful<Div> {
    let highlight = Look::global(cx).colors.highlight;
    plain(id, name, chosen, cx).px(UNIT * 2.).when(chosen, |choice| choice.bg(highlight))
}
