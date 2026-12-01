//! What a click does. The keyboard comes first: a click is a second way to do what a key already does, and never
//! the only way to do anything.
//!
//! A view says of a widget it draws what a click on it does, as a [`Click`], and the screen asks what the pointer is
//! on. The answer comes by the way the terminal's mouse events already travel, from the widget under the pointer up
//! through what holds it, so the nearest widget that says anything is the one that answers, and no view works out
//! where on the screen its rows are.

use opentui::input::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use opentui::layout::Rect;
use opentui::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// What a click on a widget does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Click {
    /// What pressing the key does.
    Key(KeyEvent),
    /// What enter does with the view's mark on this row, of the rows the view drew, counted from its first.
    Row(usize),
}

/// What each widget says a click on it does, for the mouse event being handled: the views hold it to say so, and the
/// screen to ask.
#[derive(Clone, Default)]
pub struct Clicks(Rc<RefCell<Option<(MouseEvent, Click)>>>);

impl Clicks {
    /// Says that a click on `widget`, or on anything it holds that says nothing itself, does `click`.
    pub fn on(&self, widget: &impl Widget, click: Click) {
        widget.mouse_pointer(MousePointer::POINTER);
        self.within(widget, move |_, _, _| Some(click.clone()));
    }

    /// Says what a click on `widget` does by where in it the click is: `click` is given the widget's place on the
    /// screen and the cell clicked, and says nothing of a cell where a click does nothing.
    pub fn within(&self, widget: &impl Widget, click: impl Fn(Rect, u16, u16) -> Option<Click> + 'static) {
        let (said, widget, shown) = (self.0.clone(), widget.clone(), widget.downgrade());
        widget.on_mouse(move |_, event| {
            let pressed = MouseEventKind::Down(MouseButton::Left);
            let released = MouseEventKind::Up(MouseButton::Left);
            // A widget nearer the pointer has had the event first, and what it said stands.
            let answered = said.borrow().as_ref().is_some_and(|(of, _)| of == event);
            if answered || (event.kind != pressed && event.kind != released) {
                return;
            }
            let click = shown.upgrade().and_then(|shown| click(shown.rect(), event.x, event.y));
            *said.borrow_mut() = click.map(|click| (*event, click));
        });
    }

    /// What a click where `event` is does, if a widget there said: asked once the event has been to the widgets.
    pub fn under(&self, event: &MouseEvent) -> Option<Click> {
        self.0.borrow_mut().take().filter(|(of, _)| of == event).map(|(_, click)| click)
    }
}
