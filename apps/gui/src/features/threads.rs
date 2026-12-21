//! The projects and their threads, in the column on the left: for now how many projects the daemons list, or why
//! none are known.

use crate::daemons::{Daemons, Link};
use crate::feature::{Ask, Feature, Heard, Place, View};
use crate::keys::Hint;
use crate::look::{self, MARGIN, UNIT};
use gpui::{
    App, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke, MouseButton, ParentElement,
    Render, Styled, Window, div,
};
use lithium_client::client::{Notice, Part};

pub struct Threads {
    focus: FocusHandle,
}

impl EventEmitter<Ask> for Threads {}

impl View for Threads {
    /// Escape gives the keys back to the page, as in the terminal.
    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let back = keystroke.key == "escape" && !keystroke.modifiers.modified();
        if back {
            cx.emit(Ask::Close);
        }
        back
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        vec![Hint::own("esc", "back")]
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    /// It draws how the link stands and how many projects there are.
    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        if let Heard::Link | Heard::Notice(Notice::Changed(Part::List | Part::Machines)) = heard {
            cx.notify();
        }
    }
}

impl Feature for Threads {
    const PLACE: Place = Place::Threads;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle() }
    }
}

impl Render for Threads {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let daemons = Daemons::global(cx);
        let said = match daemons.link() {
            Link::Starting => "Linking to the daemon".to_owned(),
            Link::Down(reason) => reason,
            Link::Linked => match daemons.snapshot().list().projects.len() {
                0 => "No projects yet".to_owned(),
                1 => "1 project".to_owned(),
                many => format!("{many} projects"),
            },
        };
        div()
            .track_focus(&self.focus)
            .size_full()
            .p(MARGIN)
            .flex()
            .flex_col()
            .gap(UNIT * 2.)
            .on_mouse_down(MouseButton::Left, cx.listener(|threads, _, window, cx| window.focus(&threads.focus, cx)))
            .child(look::heading("Projects"))
            .child(look::note(said, cx))
    }
}
