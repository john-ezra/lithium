//! What a dialog is drawn with, whichever it is: its frame, with its title and what is said at the right of its bar;
//! the heading of a group of rows; and a row of a list, chosen or not, with its name and what is said at its right,
//! such as a key. Square and flat, in the look's palette, as the shell draws its confirmation.

use crate::look::{HAIRLINE, LINE, Look, MARGIN, SMALL, UNIT};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString, Stateful,
    Styled, div, px,
};

/// How wide a dialog of rows is.
pub const WIDE: Pixels = px(640.);

/// The panel, with its bar: the title, and what is said at the right of it. What the dialog shows goes under it.
pub fn frame(title: impl Into<SharedString>, status: Option<SharedString>, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    let status = status.map(|status| div().min_w_0().truncate().text_color(colors.muted).child(status));
    let bar = div()
        .px(MARGIN)
        .pt(MARGIN)
        .pb(UNIT * 2.)
        .flex()
        .justify_between()
        .gap(UNIT * 4.)
        .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).line_height(LINE).child(title.into()))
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

/// Over a group of rows.
pub fn heading(text: impl Into<SharedString>) -> Div {
    div().px(MARGIN).pt(UNIT * 3.).pb(UNIT).font_weight(FontWeight::SEMIBOLD).line_height(LINE).child(text.into())
}

/// A row of a list: what it is named, and muted at its right what is said beside it. The chosen row is marked by the
/// look's highlight. Lines under it, such as why a command cannot run, are added to it.
pub fn row(
    id: impl Into<ElementId>,
    chosen: bool,
    name: impl IntoElement,
    beside: Option<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let colors = Look::global(cx).colors;
    let beside =
        beside.map(|beside| div().flex_none().max_w(WIDE / 2.).truncate().text_color(colors.muted).child(beside));
    let first = div()
        .flex()
        .justify_between()
        .gap(UNIT * 4.)
        .line_height(LINE)
        .child(div().min_w_0().flex_1().truncate().child(name))
        .children(beside);
    div()
        .id(id)
        .px(MARGIN)
        .py(UNIT / 2.)
        .flex()
        .flex_col()
        .cursor_pointer()
        .when(chosen, |row| row.bg(colors.highlight))
        .child(first)
}

/// A line under a row's first, muted and smaller.
pub fn under(text: impl IntoElement, cx: &App) -> Div {
    div().text_size(SMALL).line_height(LINE).truncate().text_color(Look::global(cx).colors.muted).child(text)
}

/// Said in place of rows, or under them.
pub fn said(text: impl Into<SharedString>, cx: &App) -> Div {
    div().px(MARGIN).py(UNIT * 2.).text_color(Look::global(cx).colors.muted).line_height(LINE).child(text.into())
}
