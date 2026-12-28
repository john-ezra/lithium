//! A switch: a setting that is on or off, changed where it stands.

use crate::look::Look;
use gpui::{App, Div, ParentElement, Pixels, Styled, div, px};

/// How wide a switch's track is and how high, and its knob's side.
const WIDE: Pixels = px(28.);
const HIGH: Pixels = px(16.);
const KNOB: Pixels = px(12.);

/// A switch, `on` or off: a track with a knob at its right where it is on, on the accent's fill, and at its left
/// where it is off, on a quiet track. Where the knob stands tells which, so that its color alone does not; the row
/// it is on says the same in words. A click belongs to that row, which the switch is drawn on.
pub fn switch(on: bool, cx: &App) -> Div {
    let look = Look::global(cx);
    let (track, knob) = match on {
        true => (look.colors.fill, look.colors.on_fill),
        false => (look.tones.edge, look.colors.muted),
    };
    let knob = div().flex_none().size(KNOB).rounded(KNOB / 2.).bg(knob);
    let switch = div().flex_none().w(WIDE).h(HIGH).p((HIGH - KNOB) / 2.).rounded(HIGH / 2.).bg(track).flex();
    if on { switch.justify_end() } else { switch }.child(knob)
}
