//! Where typing goes: the surface a text field stands on. The kit's text input draws the text and the caret and is
//! given no ground or edge of its own; this is what is around it, and what tells that it has the keys.

use super::Edge;
use crate::look::{HAIRLINE, Look, STROKE, round};
use gpui::{App, Div, Hsla, ParentElement, Pixels, Styled, div};

/// The surface of a text field, as large as the input added to it: the field tone within a hairline that shows on any
/// ground, as round as a row. With the keys, its edge is the one that tells where they are, with a soft ring about it.
///
/// The ring is drawn outside the field and takes no room, so whatever the field stands in leaves it [`STROKE`] clear
/// on every side and does not clip it.
pub fn field(edge: Edge, cx: &App) -> Div {
    surface(round::ROW, Look::global(cx).tones.field, edge, cx)
}

/// The message box's surface, and that of what stands in its place: a [`field`] as large as a block of the page, so as
/// round as the pane it stands in, and in a tone of its own.
pub fn message_field(edge: Edge, cx: &App) -> Div {
    surface(round::PANE, Look::global(cx).tones.message_box, edge, cx)
}

fn surface(round: Pixels, fill: Hsla, edge: Edge, cx: &App) -> Div {
    let look = Look::global(cx);
    let tones = look.tones;
    let line = match edge {
        Edge::Rest => tones.edge,
        Edge::Keyed => tones.keyed,
        Edge::Asking => look.colors.warning,
    };
    // About the field's edge, from outside it: what is placed in a box is placed from inside that box's edge.
    let ring = (edge == Edge::Keyed).then(|| {
        let out = -(HAIRLINE + STROKE);
        div().absolute().inset(out).rounded(round + STROKE).border(STROKE).border_color(tones.glow)
    });
    div().relative().rounded(round).border(HAIRLINE).border_color(line).bg(fill).children(ring)
}
