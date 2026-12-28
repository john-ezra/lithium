//! Where typing goes: the ground and edge of a text field. What is typed into is added to it, drawn with no ground
//! or edge of its own.

use super::Edge;
use crate::look::{HAIRLINE, Look, STROKE, round};
use gpui::{App, BoxShadow, Div, Styled, div, point, px};

/// A text field's surface, as large as what is added to it: the field tone within a hairline that shows on any
/// ground, as round as a row. With the keys, its edge is the one that tells where they are, with a ring about it.
///
/// The ring is drawn outside the field and takes no room, so what the field stands in leaves it [`STROKE`] clear on
/// every side and does not clip it.
pub fn field(edge: Edge, cx: &App) -> Div {
    let look = Look::global(cx);
    let tones = look.tones;
    let field = div().rounded(round::ROW).border(HAIRLINE).bg(tones.field);
    match edge {
        Edge::Rest => field.border_color(tones.edge),
        Edge::Asking => field.border_color(look.colors.warning),
        Edge::Keyed => field.border_color(tones.keyed).shadow(vec![BoxShadow {
            color: tones.glow,
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: STROKE,
            inset: false,
        }]),
    }
}
