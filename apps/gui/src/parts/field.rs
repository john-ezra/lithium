//! The field: where typing goes, and the edge of what has the keys.

use crate::look::{HAIRLINE, Look, STROKE, round};
use gpui::{App, BoxShadow, Div, Styled, div, point, px};

/// A field: the fill of where typing goes, in an edge that has to be seen, with a row's corners. What it holds is
/// added to it, and stands clear of its corners by the padding it is given. With the keys it is [`keyed`].
pub fn field(cx: &App) -> Div {
    let tones = Look::global(cx).tones;
    div().rounded(round::ROW).border(HAIRLINE).border_color(tones.edge).bg(tones.field)
}

/// `holds` with the edge of what has the keys, and the glow outside that edge. For what has an edge and corners of its
/// own already, a [`field`] or a picture; given a style, it is what to refine one by while the keys are there.
pub fn keyed<S: Styled>(holds: S, cx: &App) -> S {
    let tones = Look::global(cx).tones;
    let glow = BoxShadow {
        color: tones.glow,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: STROKE,
        inset: false,
    };
    holds.border_color(tones.keyed).shadow(vec![glow])
}
