//! The card: a block of its own set in what is read, with a row along its top that says what it is.

use super::{Icon, Lit, small_icon};
use crate::look::{CARD_HEAD, HAIRLINE, Look, SMALL, UNIT, round};
use gpui::{App, Div, InteractiveElement, ParentElement, SharedString, Styled, div};

/// A card: a hairline around it and a block's corners, on the ground it is set in. It lays what it holds one above
/// another: a [`card_head`], then the rest.
///
/// What it holds under its head keeps inside its corners by standing clear of its edge, so give that padding.
pub fn card(cx: &App) -> Div {
    div().flex().flex_col().rounded(round::BLOCK).border(HAIRLINE).border_color(Look::global(cx).tones.line)
}

/// The row along the top of a [`card`], or of a [`super::well`]: what it is in small quiet words, ruled off from what
/// is under it. It lays what it holds in a line, and what is pushed to its end stands nearer the edge than its words.
///
/// Its top corners are rounded to lie inside the card's own, a hairline in from them, so that a fill given to it
/// shows no square corner past the card's round ones.
pub fn card_head(cx: &App) -> Div {
    let tones = Look::global(cx).tones;
    div()
        .flex_none()
        .h(CARD_HEAD)
        .pl(UNIT * 3.)
        .pr(UNIT * 2.)
        .flex()
        .items_center()
        .gap(UNIT * 2.)
        .border_b(HAIRLINE)
        .border_color(tones.line)
        .rounded_t(round::BLOCK - HAIRLINE)
        .text_size(SMALL)
        .text_color(tones.note)
}

/// What a [`card_head`] offers at its end: an icon and a word, quiet until the pointer is on it, and filled while the
/// keys are.
pub fn card_action(drawn: Icon, word: impl Into<SharedString>, lit: Lit, cx: &App) -> Div {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let action =
        div().flex_none().h(UNIT * 5.5).px(UNIT * 1.5).flex().items_center().gap(UNIT * 1.25).rounded(round::ROW);
    let (action, ink) = match lit {
        Lit::Marked => (action.bg(colors.highlight), colors.foreground),
        Lit::Chosen => (action.bg(tones.chosen), colors.foreground),
        Lit::No => (action.cursor_pointer().hover(|action| action.bg(tones.hover)), tones.note),
        Lit::Off => (action, tones.note),
    };
    action.text_color(ink).child(small_icon(drawn, ink)).child(word.into())
}
