//! The fixed line under the conversation, which says what the agent is doing while a turn runs. It keeps its row when
//! there is nothing to say, so that the message box never moves.

use crate::feature::{Ask, Feature, Place, View};
use crate::look::{LANE, LINE, MARGIN, UNIT};
use gpui::{Context, EventEmitter, IntoElement, ParentElement, Render, Styled, Window, div};

pub struct Activity;

impl EventEmitter<Ask> for Activity {}

impl View for Activity {}

impl Feature for Activity {
    const PLACE: Place = Place::Activity;

    fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for Activity {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().w_full().flex().justify_center().px(MARGIN * 2.).py(UNIT).child(div().w_full().max_w(LANE).h(LINE))
    }
}
