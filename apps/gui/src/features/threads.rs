//! The projects and their threads, in the column on the left: for now each project this machine's daemon lists, by
//! name, or why there are none.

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
        let daemons = Daemons::global(cx);
        let mut titles: Vec<String> =
            daemons.snapshot().list().projects.values().map(|project| project.title.clone()).collect();
        titles.sort_by_key(|title| title.to_lowercase());
        let said = match daemons.link() {
            Link::Starting => Some("Linking to the daemon".to_owned()),
            Link::Down(reason) => Some(reason),
            Link::Linked if titles.is_empty() => Some("No projects yet".to_owned()),
            Link::Linked => None,
        };
        div()
            .size_full()
            .p(MARGIN)
            .flex()
            .flex_col()
            .gap(UNIT * 2.)
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.emit(Ask::TakeKeys)))
            .child(look::heading("Projects"))
            .children(said.map(|said| look::note(said, cx)))
            .children(titles.into_iter().map(|title| div().truncate().child(title)))
    }
}
