//! A text field's ground and edge, which whatever is typed into stands in.

use crate::look::{HAIRLINE, Look, STROKE, round};
use gpui::{App, BoxShadow, Div, Styled, div, point, px};

/// Where typing goes: the field tone within a hairline, and, while it has the keys (`keyed`), an edge in the tone of
/// what has them with a glow around it. What is typed into is added to it, drawn with no ground or edge of its own.
/// It is as round as a row, which is how high a field of one line is; one that is larger rounds itself to suit.
pub fn field(keyed: bool, cx: &App) -> Div {
    let tones = Look::global(cx).tones;
    let field = div().rounded(round::ROW).border(HAIRLINE).bg(tones.field);
    match keyed {
        false => field.border_color(tones.edge),
        true => field.border_color(tones.keyed).shadow(vec![BoxShadow {
            color: tones.glow,
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: STROKE,
            inset: false,
        }]),
    }
}
