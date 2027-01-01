//! Where typing goes: the surface a text field stands on. The kit's text input draws the text and the caret and is
//! given no ground or edge of its own; this is what is around it, and what tells that it has the keys.

use super::Edge;
use crate::look::{HAIRLINE, Look, STROKE, UNIT, round};
use gpui::{App, Div, Entity, Focusable, Hsla, ParentElement, Pixels, SharedString, Styled, Window, div};
use gpui_component::input::{Textarea, TextareaState};

/// The surface of a text field, as large as the input added to it: the field tone within a hairline that shows on any
/// ground, as round as a row. With the keys, its edge is the one that tells where they are, with a soft ring about it.
///
/// Its [`ring`] is drawn outside the field and takes no room, so whatever the field stands in leaves it [`STROKE`]
/// clear on every side and does not clip it.
pub fn field(edge: Edge, cx: &App) -> Div {
    surface(round::ROW, Look::global(cx).tones.field, edge, cx)
}

/// The message box's surface, and that of what stands in its place: a [`field`] as large as a block of the page, so as
/// round as the pane it stands in, and in a tone of its own.
pub fn message_field(edge: Edge, cx: &App) -> Div {
    surface(round::PANE, Look::global(cx).tones.message_box, edge, cx)
}

/// A titled comment field at a pane's foot, lit while it has focus.
pub fn comment_field(title: impl Into<SharedString>, input: &Entity<TextareaState>, window: &Window, cx: &App) -> Div {
    let keyed = input.focus_handle(cx).is_focused(window);
    let box_field = field(if keyed { Edge::Keyed } else { Edge::Rest }, cx)
        .px(UNIT / 2.)
        .pt(UNIT * 2.)
        .pb(UNIT / 2.)
        .flex()
        .flex_col()
        .child(super::aside(title, cx).px(UNIT * 2.5).truncate())
        .child(Textarea::new(input).appearance(false));
    div().flex_none().p(UNIT * 3.).font_family(Look::global(cx).sans.clone()).child(box_field)
}

/// The soft ring about the edge of what has the keys, for what stands in a hairline and is `round` at its corners: a
/// field, and a picture the keys are on. It is added to what it rings, which is placed `relative`.
///
/// It is drawn outside what it rings and takes no room, so that does not clip it, and whatever that stands in leaves
/// it [`STROKE`] clear on every side.
pub fn ring(round: Pixels, cx: &App) -> Div {
    // About the edge, from outside it: what is placed in a box is placed from inside that box's edge.
    let out = -(HAIRLINE + STROKE);
    div().absolute().inset(out).rounded(round + STROKE).border(STROKE).border_color(Look::global(cx).tones.glow)
}

fn surface(round: Pixels, fill: Hsla, edge: Edge, cx: &App) -> Div {
    let look = Look::global(cx);
    let tones = look.tones;
    let line = match edge {
        Edge::Rest => tones.edge,
        Edge::Keyed => tones.keyed,
        Edge::Asking => look.colors.warning,
    };
    let ring = (edge == Edge::Keyed).then(|| ring(round, cx));
    div().relative().rounded(round).border(HAIRLINE).border_color(line).bg(fill).children(ring)
}
