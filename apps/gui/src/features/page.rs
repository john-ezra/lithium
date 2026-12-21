//! The thread's own page: its bar, which names the thread and how it stands, and its conversation. With no thread
//! there is a new one, which has said nothing yet.

use crate::daemons::{Daemons, Link};
use crate::feature::{Ask, Feature, Place};
use crate::look::{self, LANE, MARGIN};
use gpui::{
    Context, EventEmitter, InteractiveElement, IntoElement, MouseButton, ParentElement, Render, Styled, Window, div,
};

pub struct Page;

impl EventEmitter<Ask> for Page {}

impl Feature for Page {
    const PLACE: Place = Place::Page;

    fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for Page {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let daemons = Daemons::global(cx);
        let stands = match daemons.link() {
            Link::Starting => "linking".to_owned(),
            Link::Down(_) => "not linked".to_owned(),
            Link::Linked => daemons.snapshot().machines().into_iter().next().map(|this| this.name).unwrap_or_default(),
        };
        let bar =
            div().flex().flex_row().justify_between().child(look::heading("New thread")).child(look::note(stands, cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .px(MARGIN * 2.)
            .pt(MARGIN)
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.emit(Ask::TakeKeys)))
            .child(div().w_full().max_w(LANE).child(bar))
    }
}
