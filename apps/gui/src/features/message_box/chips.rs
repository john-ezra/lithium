//! The images a message's text places, as the box's field shows them: each marker that names one of the message's
//! images is a chip, which the caret steps over and Backspace takes as one thing, with a miniature of its picture and
//! the words it is named by. Chips are worked out from the text each time it changes, by the client library's rules in
//! [`placing`], and never kept beside it, so that the text stays all that says where an image is.

use crate::look::{HAIRLINE, Look, SMALL, UNIT, round, tabular};
use gpui::prelude::FluentBuilder as _;
use gpui::{App, Image, IntoElement, ObjectFit, ParentElement, Styled, StyledImage as _, div, img};
use gpui_component::input::{InlineToken, InlineTokenContext, InputContent};
use lithium_client::message_box::placing;
use std::sync::Arc;

/// `text` as the field takes it, with a chip over each marker that names one of its message's `images`.
pub(super) fn content(text: &str, images: usize) -> InputContent {
    let mut content = InputContent::new(text.to_owned());
    for (marker, number) in placing::placed(text, images) {
        let chip = InlineToken::new(number.to_string(), text[marker.clone()].to_owned());
        // The kit takes the content whole and gives nothing back where it refuses a chip, as over a marker an accent
        // joins: that marker stays words.
        if let Ok(chipped) = content.clone().with_token(marker, chip.with_label(format!("Image {number}"))) {
            content = chipped;
        }
    }
    content
}

/// The number of the image a chip names.
pub(super) fn number(chip: &InlineToken) -> Option<usize> {
    chip.id().parse().ok()
}

/// A chip as the field draws it, a little lower than its line so that two lines of them stand apart: the `miniature`
/// of its picture, where the box holds one, and its words, on the ground of what is set in a line of text, or on the
/// selection's where it is selected.
pub(super) fn chip(chip: &InlineTokenContext, miniature: Option<Arc<Image>>, cx: &App) -> impl IntoElement + use<> {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let high = chip.line_height() - UNIT / 2.;
    let side = high - UNIT;
    let (ground, edge) = if chip.is_selected() { (colors.selection, tones.keyed) } else { (tones.chosen, tones.line) };
    let picture = miniature
        .map(|image| img(image).flex_none().size(side).rounded(round::CHIP - HAIRLINE).object_fit(ObjectFit::Cover));
    div()
        .flex()
        .items_center()
        .gap(UNIT)
        .h(high)
        .max_w(chip.available_width())
        .map(|chip| if picture.is_some() { chip.pl(UNIT / 2. - HAIRLINE) } else { chip.pl(UNIT * 1.5) })
        .pr(UNIT * 1.5)
        .rounded(round::CHIP)
        .border(HAIRLINE)
        .border_color(edge)
        .bg(ground)
        .text_size(SMALL)
        .text_color(tones.rest)
        .font_features(tabular())
        .whitespace_nowrap()
        .children(picture)
        .child(chip.token().label().clone())
}
