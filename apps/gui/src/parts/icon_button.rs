//! A button that is an icon alone.

use super::{Icon, icon, tip};
use crate::look::{Look, ROW, round};
use gpui::{
    App, Div, ElementId, InteractiveElement, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled,
    div,
};

/// A square button with its name in a [`tip`].
pub fn icon_button(id: impl Into<ElementId>, drawn: Icon, does: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let look = Look::global(cx);
    div()
        .id(id)
        .flex_none()
        .size(ROW)
        .flex()
        .items_center()
        .justify_center()
        .rounded(round::ROW)
        .cursor_pointer()
        .hover(|button| button.bg(look.tones.hover))
        .child(icon(drawn, look.colors.muted))
        .tooltip(tip(does))
}
