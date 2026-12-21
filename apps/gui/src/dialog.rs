//! What a dialog is drawn in, as the terminal interface's `dialog.rs` frames each: a panel over everything, with a
//! header of its title on the left and what goes beside it on the right, and choices side by side in either.

use crate::look::{HAIRLINE, LINE, Look, MARGIN, UNIT};
use gpui::{App, Div, ElementId, FontWeight, InteractiveElement, ParentElement, Pixels, Stateful, Styled, div, px};

/// Where the layer puts a dialog's top, and what it leaves under it, as the shell lays the layer out.
const ABOVE: Pixels = px(96.);
const BELOW: Pixels = px(48.);

/// The panel, `wide` at most and as tall as the window leaves it, `window_height` high.
pub fn panel(wide: Pixels, window_height: Pixels, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    // Its own height, which the layer's row would otherwise stretch to the window's.
    div()
        .self_start()
        .w(wide)
        .max_h((window_height - ABOVE - BELOW).max(LINE * 4.))
        .flex()
        .flex_col()
        .p(MARGIN)
        .bg(colors.surface)
        .border(HAIRLINE)
        .border_color(colors.border)
}

/// The title on the left and what is beside it on the right, a line apart from what is under them.
pub fn header(title: impl gpui::IntoElement, beside: impl gpui::IntoElement) -> Div {
    div().flex().justify_between().items_center().pb(UNIT * 3.).child(title).child(beside)
}

/// A choice among others: chosen, it is in the text's color and weight, and else muted.
pub fn choice(id: impl Into<ElementId>, name: &'static str, chosen: bool, cx: &App) -> Stateful<Div> {
    let colors = Look::global(cx).colors;
    let choice = div().id(id).cursor_pointer().line_height(LINE).child(name);
    if chosen {
        choice.text_color(colors.foreground).font_weight(FontWeight::SEMIBOLD)
    } else {
        choice.text_color(colors.muted)
    }
}

/// A choice in a box that is lit when chosen, as the dialog's views are named in its title. One not chosen keeps the
/// box's room, so that choosing moves none of them.
pub fn boxed(id: impl Into<ElementId>, name: &'static str, chosen: bool, cx: &App) -> Stateful<Div> {
    let colors = Look::global(cx).colors;
    let choice = div().id(id).cursor_pointer().px(UNIT * 2.).line_height(LINE).child(name);
    if chosen {
        choice.bg(colors.highlight).text_color(colors.foreground).font_weight(FontWeight::SEMIBOLD)
    } else {
        choice.text_color(colors.muted)
    }
}
