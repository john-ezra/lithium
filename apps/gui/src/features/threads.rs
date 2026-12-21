//! The projects and their threads, in the column on the left. With no daemon linked it says so, and lists nothing.

use crate::daemons::{Daemons, Link};
use crate::feature::{Ask, Feature, Place};
use crate::keys::Hint;
use crate::look::{self, MARGIN, UNIT};
use gpui::{
    App, Context, EventEmitter, InteractiveElement, IntoElement, Keystroke, MouseButton, ParentElement, Render, Styled,
    Window, div,
};

pub struct Threads;

impl EventEmitter<Ask> for Threads {}

impl Feature for Threads {
    const PLACE: Place = Place::Threads;

    fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self
    }

    /// Escape gives the keys back to the page, as in the terminal.
    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let back = keystroke.key == "escape" && !keystroke.modifiers.modified();
        if back {
            cx.emit(Ask::Leave);
        }
        back
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        vec![Hint::own("esc", "back")]
    }
}

impl Render for Threads {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let said = match Daemons::global(cx).link() {
            Link::NotLinked => "No daemon linked yet",
        };
        div()
            .size_full()
            .p(MARGIN)
            .flex()
            .flex_col()
            .gap(UNIT * 2.)
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.emit(Ask::TakeKeys)))
            .child(look::heading("Projects"))
            .child(look::note(said, cx))
    }
}
