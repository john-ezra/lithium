//! Code in a reply, as a card: the kit draws the block and the code in it, and this sets that block as a well with a
//! head along its top, which names the language and offers to copy.
//!
//! The kit gives a block one place for what its caller adds, at the block's top right corner and only as wide as what
//! is put there. A head runs the whole width of its block, which nothing but the block's own layout knows, so the head
//! is laid out where the block is drawn: from the corner the kit gives across to the block's other side, which is the
//! left edge of what the block clips to.

use crate::look::{CARD_HEAD, INSET, Look, UNIT};
use crate::parts;
use gpui::{
    App, AvailableSpace, Div, IntoElement, ParentElement, Rems, SharedString, StyleRefinement, Styled, canvas, div,
    point, rems,
};

/// How far in from a block's top right corner the kit sets what the block offers.
const CORNER: Rems = rems(0.5);

/// The kit's block as a well, which clips to itself and keeps room over its code for the head.
pub(super) fn block(cx: &App) -> StyleRefinement {
    let room = UNIT * 3.;
    parts::well(cx).overflow_hidden().px(INSET).pt(CARD_HEAD + room).pb(room).style().clone()
}

/// The head of a block of code: its language, where it names one, and at its end what the block offers.
pub(super) fn head(language: Option<SharedString>, offers: Option<impl IntoElement>, cx: &App) -> Div {
    let sans = Look::global(cx).sans.clone();
    parts::card_head(cx).font_family(sans).children(language).child(div().flex_1()).children(offers)
}

/// `head` across the top of the block it is offered in.
pub(super) fn across(head: Div) -> impl IntoElement {
    canvas(
        move |corner, window, cx| {
            let inset = CORNER.to_pixels(window.rem_size());
            let left = window.content_mask().bounds.left();
            let mut head = head.w(corner.right() + inset - left).into_any_element();
            head.prepaint_as_root(point(left, corner.top() - inset), AvailableSpace::min_size(), window, cx);
            head
        },
        |_, mut head, window, cx| head.paint(window, cx),
    )
    .size_0()
}
