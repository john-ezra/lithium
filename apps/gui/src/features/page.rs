//! The thread's own page: its bar, which names the thread and how it stands, what is said on the page under it, and
//! its conversation. With no thread there is a new one, which has said nothing yet.

use crate::daemons::{Daemons, Link};
use crate::feature::{Ask, Feature, Heard, Place, View};
use crate::look::{self, LANE, MARGIN, UNIT};
use crate::shown::Showing;
use gpui::{
    App, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, MouseButton, ParentElement, Render,
    Styled, Window, div,
};
use lithium_client::client::{Notice, Part};
use lithium_client::daemons::Page as Shows;

pub struct Page {
    focus: FocusHandle,
}

impl EventEmitter<Ask> for Page {}

impl View for Page {
    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    /// It draws what the page shows and what is said on it, and the machine it is on.
    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        if let Heard::Link | Heard::Shown | Heard::Notice(Notice::Changed(Part::Machines)) = heard {
            cx.notify();
        }
    }
}

impl Feature for Page {
    const PLACE: Place = Place::Page;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle() }
    }
}

impl Render for Page {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (daemons, showing) = (Daemons::global(cx), Showing::global(cx));
        let stands = match daemons.link() {
            Link::Starting => "linking".to_owned(),
            Link::Down(_) => "not linked".to_owned(),
            Link::Linked => {
                let machine = showing.machine();
                let machines = daemons.snapshot().machines();
                machines.into_iter().find(|state| state.machine == machine).map(|state| state.name).unwrap_or_default()
            }
        };
        let title = match showing.page() {
            Shows::New(_) => "New thread".to_owned(),
            Shows::Thread(at) => {
                daemons.snapshot().thread(at).map_or_else(String::new, |of| of.thread().title().into_owned())
            }
        };
        let bar = div().flex().flex_row().justify_between().child(look::heading(title)).child(look::note(stands, cx));
        let notes = showing.notes().iter().map(|note| look::note(note.clone(), cx));
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .px(MARGIN * 2.)
            .pt(MARGIN)
            .on_mouse_down(MouseButton::Left, cx.listener(|page, _, window, cx| window.focus(&page.focus, cx)))
            .child(div().w_full().max_w(LANE).flex().flex_col().gap(UNIT).child(bar).children(notes))
    }
}
