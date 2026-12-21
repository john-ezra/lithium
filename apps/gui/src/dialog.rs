//! What every dialog is drawn in: a box over the layer, flat and square, its title at the top, and rows of choices in
//! it. Settings was the first dialog drawn with them; another dialog uses them as they are.

use crate::look::{self, HAIRLINE, LINE, Look, MARGIN, UNIT};
use gpui::prelude::FluentBuilder;
use gpui::{App, Div, ElementId, InteractiveElement, ParentElement, SharedString, Stateful, Styled, Window, div, px};

/// How wide a dialog is: room for a choice's name and what is said of it on one line.
pub const WIDE: gpui::Pixels = px(640.);

/// The box, as tall as what it holds, up to what the window leaves under the layer's margin. Its title heads it.
pub fn frame(title: impl Into<SharedString>, window: &Window, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    let room = window.viewport_size().height - px(96.) * 2.;
    div()
        .w(WIDE)
        .max_h(room.max(px(160.)))
        .flex()
        .flex_col()
        .bg(colors.surface)
        .border(HAIRLINE)
        .border_color(colors.border)
        .py(MARGIN / 2.)
        .child(look::heading(title).px(MARGIN).pb(UNIT * 2.))
}

/// A row that can be chosen: marked where the selection is, with `chosen` beside the value in force, its name, and
/// what is said of it, muted.
pub fn choice(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    said: impl Into<SharedString>,
    chosen: bool,
    selected: bool,
    cx: &App,
) -> Stateful<Div> {
    let look = Look::global(cx);
    let colors = look.colors;
    let said: SharedString = said.into();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(UNIT * 2.)
        .px(MARGIN)
        .min_h(LINE + UNIT * 2.)
        .when(selected, |row| row.bg(colors.highlight))
        .cursor_pointer()
        .child(div().w(UNIT * 3.).flex_none().text_color(colors.accent).child(if chosen { "●" } else { "" }))
        .child(div().flex_none().child(name.into()))
        .child(div().min_w_0().truncate().text_color(colors.muted).child(said))
}

/// A heading among the rows, which names a group of them or one setting.
pub fn heading(text: impl Into<SharedString>) -> Div {
    look::heading(text).px(MARGIN).pt(UNIT * 3.)
}

/// What is said among the rows, muted.
pub fn said(text: impl Into<SharedString>, cx: &App) -> Div {
    look::note(text, cx).px(MARGIN + UNIT * 5.)
}
