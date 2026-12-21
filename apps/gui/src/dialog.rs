//! What a dialog is drawn with, whichever it is: its frame, with its title and what is said at the right of its bar;
//! and choices side by side, plain or boxed, as the usage dialog's views and times are. Square and flat, in the
//! look's palette, as the shell draws its confirmation.

use crate::look::{HAIRLINE, LINE, Look, MARGIN, UNIT};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, Stateful, Styled, div, px,
};

/// How wide a dialog is, as the terminal gives every dialog that shows a view the same eighty columns.
pub const WIDE: Pixels = px(640.);

/// The panel, with its bar: the title, and what is said at the right of it. What the dialog shows goes under it.
pub fn frame(title: impl IntoElement, status: Option<impl IntoElement>, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    let status = status.map(|status| div().min_w_0().truncate().text_color(colors.muted).child(status));
    let bar = div()
        .px(MARGIN)
        .pt(MARGIN)
        .pb(UNIT * 2.)
        .flex()
        .justify_between()
        .gap(UNIT * 4.)
        .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).line_height(LINE).child(title))
        .children(status);
    div()
        .w(WIDE)
        .self_start()
        .flex()
        .flex_col()
        .bg(colors.surface)
        .border(HAIRLINE)
        .border_color(colors.border)
        .child(bar)
}

/// A choice among others: chosen, it is in the text's color and weight, and else muted.
pub fn choice(id: impl Into<ElementId>, name: &'static str, chosen: bool, cx: &App) -> Stateful<Div> {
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
    choice(id, name, chosen, cx).px(UNIT * 2.).when(chosen, |choice| choice.bg(highlight))
}
