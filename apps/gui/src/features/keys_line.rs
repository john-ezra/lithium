//! The keys line at the foot of the page, naming the keys of what has the keys, each by the word the table gives it.
//! It names only keys the table resolves, so until the table is the client library's it names none, and keeps its row.

use crate::feature::{Ask, Feature, Place};
use crate::look::{LANE, LINE, MARGIN, SMALL};
use gpui::{Context, EventEmitter, IntoElement, ParentElement, Render, Styled, Window, div};

pub struct KeysLine;

impl EventEmitter<Ask> for KeysLine {}

impl Feature for KeysLine {
    const PLACE: Place = Place::KeysLine;

    fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for KeysLine {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let line = div().w_full().max_w(LANE).h(LINE).text_size(SMALL);
        div().w_full().flex().justify_center().px(MARGIN * 2.).pb(MARGIN).child(line)
    }
}
