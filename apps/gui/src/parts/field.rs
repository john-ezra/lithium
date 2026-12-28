//! Where typing goes, apart from the message box: a comment on a change, a reply on a pull request.

use crate::look::{HAIRLINE, Look, STROKE, round};
use gpui::{App, BoxShadow, Div, Styled, div, point, px};

/// A text field's ground and edge, which what is typed into is added to: the field tone within a hairline, and while
/// it has the keys, `keyed`, its edge in the accent with a glow around it.
///
/// It is rounded and does not clip what it holds, so that keeps inside its padding.
pub fn field(keyed: bool, cx: &App) -> Div {
    let tones = Look::global(cx).tones;
    let field = div().rounded(round::BLOCK).border(HAIRLINE).bg(tones.field);
    match keyed {
        true => field.border_color(tones.keyed).shadow(vec![BoxShadow {
            color: tones.glow,
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: STROKE,
            inset: false,
        }]),
        false => field.border_color(tones.edge),
    }
}
