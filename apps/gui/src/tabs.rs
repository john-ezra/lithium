//! Choices side by side, as a dialog names its views and the stretches of time it shows: plain, or in a box that is
//! lit when chosen. The chosen one is told by a quiet fill with a radius and by its weight, never by a filled bar.

use crate::look::{EMPHASIS, Look, UNIT, round};
use gpui::{App, Div, ElementId, FontWeight, InteractiveElement, ParentElement, Stateful, Styled, div};

/// A choice among others: chosen, it is in the text's color and weight, and else quiet until the pointer is on it.
pub fn plain(id: impl Into<ElementId>, name: &'static str, chosen: bool, cx: &App) -> Stateful<Div> {
    let foreground = Look::global(cx).colors.foreground;
    let choice = named(id, name, chosen, cx);
    if chosen { choice } else { choice.hover(|choice| choice.text_color(foreground)) }
}

/// A choice in a box that is lit when chosen, as a dialog's views are named in its title. One not chosen keeps the
/// box's room, so that choosing moves none of them.
pub fn boxed(id: impl Into<ElementId>, name: &'static str, chosen: bool, cx: &App) -> Stateful<Div> {
    let look = Look::global(cx);
    let (foreground, tones) = (look.colors.foreground, look.tones);
    let choice = named(id, name, chosen, cx).h(UNIT * 6.).px(UNIT * 2.).flex().items_center().rounded(round::ROW);
    if chosen { choice.bg(tones.chosen) } else { choice.hover(|choice| choice.bg(tones.hover).text_color(foreground)) }
}

/// The choice's name: in the text's color and weight where it is the one chosen, and else quiet and in the plain
/// weight, whatever weight the words around it are in.
fn named(id: impl Into<ElementId>, name: &'static str, chosen: bool, cx: &App) -> Stateful<Div> {
    let colors = Look::global(cx).colors;
    let choice = div().id(id).cursor_pointer().child(name);
    match chosen {
        true => choice.text_color(colors.foreground).font_weight(EMPHASIS),
        false => choice.text_color(colors.muted).font_weight(FontWeight::NORMAL),
    }
}
