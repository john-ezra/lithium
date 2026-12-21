//! What a dialog is drawn with, whichever it is: its frame, with its title and what is said at the right of its bar.
//! Square and flat, in the look's palette, as the shell draws its confirmation.

use crate::look::{HAIRLINE, LINE, Look, MARGIN, UNIT};
use gpui::{App, Div, FontWeight, IntoElement, ParentElement, Pixels, Styled, div, px};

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
