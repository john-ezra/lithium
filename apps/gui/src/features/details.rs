//! The details column on the right, which says what the thread shown is and runs on: its context, its limits, its
//! panes and agents. With nothing known of the thread yet, it says so.

use crate::feature::{Ask, Feature, Place};
use crate::keys::Hint;
use crate::look::{self, MARGIN, UNIT};
use gpui::{
    App, Context, EventEmitter, InteractiveElement, IntoElement, Keystroke, MouseButton, ParentElement, Render, Styled,
    Window, div,
};

pub struct Details;

impl EventEmitter<Ask> for Details {}

impl Feature for Details {
    const PLACE: Place = Place::Details;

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

impl Render for Details {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let section = |name: &'static str, said: &'static str| {
            div().flex().flex_col().child(look::heading(name)).child(look::note(said, cx))
        };
        div()
            .size_full()
            .p(MARGIN)
            .flex()
            .flex_col()
            .gap(UNIT * 5.)
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.emit(Ask::TakeKeys)))
            .child(look::heading("New thread"))
            .child(section("Context", "not yet known"))
            .child(section("Limits", "not yet known"))
    }
}
