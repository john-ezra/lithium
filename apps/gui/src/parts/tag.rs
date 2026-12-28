//! A tag: a word that has to be seen among quiet ones, such as that a thread asks.

use super::{CHIP, CHIP_SIDE};
use crate::look::{self, EMPHASIS, KEY, round};
use gpui::{App, Div, Styled, div};
use lithium_client::palette::Tone;

/// How much of its tone a tag's ground is.
const TINT: f32 = 0.13;

/// A tag: a word in the tone it is told in, on a ground tinted with that tone, as high as a key's chip. The word is
/// added to it, and says what the tone alone would not.
pub fn tag(tone: Tone, cx: &App) -> Div {
    let color = look::tone(tone, cx);
    div()
        .flex_none()
        .h(CHIP)
        .px(CHIP_SIDE + look::HAIRLINE)
        .flex()
        .items_center()
        .rounded(round::CHIP)
        .bg(color.opacity(TINT))
        .text_size(KEY)
        .font_weight(EMPHASIS)
        .text_color(color)
        .whitespace_nowrap()
}
