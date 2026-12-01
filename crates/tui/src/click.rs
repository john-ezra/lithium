//! What the mouse does. The keyboard comes first: a click is a second way to do what a key already does, and never
//! the only way to do anything.
//!
//! A view says of a widget it draws what a click on it does, as a [`Click`], and the screen asks what the pointer is
//! on. The answer comes by the way the terminal's mouse events already travel, from the widget under the pointer up
//! through what holds it, so the nearest widget that says anything is the one that answers, and no view works out
//! where on the screen its rows are. The wheel is told the same way: a view says of a widget what a turn over it
//! moves.

use opentui::input::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};
use opentui::layout::Rect;
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What a click on a widget does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Click {
    /// What pressing the key does.
    Key(KeyEvent),
    /// What the key that chooses does with the view's mark on this row.
    Row(Clicked),
}

/// A row a view drew that a click acts on: which of the rows drawn it is, counted from the first, and the rows it is
/// among, which are a window's own, so that a press on a row of one and a release on a row of another is no click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clicked {
    pub among: u64,
    pub at: usize,
}

/// What a click on a row comes to, once the view that drew it has put its mark there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointed {
    /// Nothing more than the mark's being there.
    Marked,
    /// What pressing the key then does, which is the key that chooses in the view.
    Press(KeyEvent),
}

impl Pointed {
    /// What pressing enter then does, as in most views.
    pub fn enter() -> Self {
        Self::Press(KeyEvent::new(KeyCode::Enter, Modifiers::NONE))
    }
}

/// What each widget says the mouse does on it, for the mouse event being handled: the views hold it to say so, and
/// the screen to ask.
#[derive(Clone, Default)]
pub struct Clicks {
    said: Rc<RefCell<Option<(MouseEvent, Click)>>>,
    turned: Rc<Cell<Option<MouseEvent>>>,
    /// How many sets of rows have been numbered.
    rows: Rc<Cell<u64>>,
}

impl Clicks {
    /// Says that a click on `widget`, or on anything it holds that says nothing itself, does `click`.
    pub fn on(&self, widget: &impl Widget, click: Click) {
        widget.mouse_pointer(MousePointer::POINTER);
        self.within(widget, move |_, _, _| Some(click.clone()));
    }

    /// Says what a click on `widget` does by where in it the click is: `click` is given the widget's place on the
    /// screen and the cell clicked, and says nothing of a cell where a click does nothing. The button let go
    /// elsewhere is told to the widget it was pressed on, which says nothing of it, so that it is no click.
    pub fn within(&self, widget: &impl Widget, click: impl Fn(Rect, u16, u16) -> Option<Click> + 'static) {
        let (said, widget, shown) = (self.said.clone(), widget.clone(), widget.downgrade());
        widget.on_mouse(move |_, event| {
            let pressed = MouseEventKind::Down(MouseButton::Left);
            let released = MouseEventKind::Up(MouseButton::Left);
            // A widget nearer the pointer has had the event first, and what it said stands.
            let answered = said.borrow().as_ref().is_some_and(|(of, _)| of == event);
            if answered || (event.kind != pressed && event.kind != released) {
                return;
            }
            let rect = shown.upgrade().map(|shown| shown.rect()).filter(|rect| holds(rect, event.x, event.y));
            let click = rect.and_then(|rect| click(rect, event.x, event.y));
            *said.borrow_mut() = click.map(|click| (*event, click));
        });
    }

    /// Says that a click on `widget` that is not on `held`, which it holds, does `click`: a click around what it holds.
    pub fn around(&self, widget: &impl Widget, held: &impl Widget, click: Click) {
        let held = held.downgrade();
        self.within(widget, move |_, x, y| {
            let on_held = held.upgrade().is_some_and(|held| holds(&held.rect(), x, y));
            (!on_held).then(|| click.clone())
        });
    }

    /// A number for a set of rows, which no other set has.
    pub fn rows(&self) -> u64 {
        self.rows.set(self.rows.get() + 1);
        self.rows.get()
    }

    /// What a click where `event` is does, if a widget there said: asked once the event has been to the widgets.
    pub fn under(&self, event: &MouseEvent) -> Option<Click> {
        self.said.borrow_mut().take().filter(|(of, _)| of == event).map(|(_, click)| click)
    }

    /// Has a turn of the wheel over `widget`, or over anything it holds that takes no turn itself, tell `turn` how
    /// many lines it moves, down for more.
    pub fn wheel(&self, widget: &impl Widget, turn: impl Fn(isize) + 'static) {
        let turned = self.turned.clone();
        widget.on_mouse(move |_, event| {
            let by = match event.kind {
                MouseEventKind::ScrollUp => -1,
                MouseEventKind::ScrollDown => 1,
                _ => return,
            };
            // A widget nearer the pointer has had the turn first.
            if turned.get() != Some(*event) {
                turned.set(Some(*event));
                turn(by);
            }
        });
    }

    /// Whether the turn of the wheel `event` moved anything: asked once the event has been to the widgets.
    pub fn turned(&self, event: &MouseEvent) -> bool {
        self.turned.take() == Some(*event)
    }
}

/// Whether the cell at `x` and `y` of the screen is one of `rect`'s.
fn holds(rect: &Rect, x: u16, y: u16) -> bool {
    let (x, y) = (f64::from(x), f64::from(y));
    let (right, bottom) = (rect.screen_x + f64::from(rect.width), rect.screen_y + f64::from(rect.height));
    x >= rect.screen_x && x < right && y >= rect.screen_y && y < bottom
}
