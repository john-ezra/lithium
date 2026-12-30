//! The keyboard comes first: a click is a second way to do what a key already does, and never the only way to do
//! anything. An answer travels as the terminal's mouse events do, from the widget under the pointer up through what
//! holds it, so the nearest widget that says anything answers, and no view works out where on the screen its rows are.

use crate::links::Target;
use lithium_client::keys::Command;
use lithium_client::machine::ThreadAt;
use opentui::input::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};
use opentui::layout::Rect;
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Click {
    Key(KeyEvent),
    /// Keys pressed one after another, as the one that puts the mark on a button and the one that chooses there.
    Keys(Vec<KeyEvent>),
    Command(Command),
    Row(RowClick),
    /// Text, which the left button selects to copy, so that only the right button clicks it.
    Text(RowClick),
    /// The file or address a link drawn names, which the left button follows, and the thread beside the one shown
    /// whose pane draws it, where one's does.
    Link(Target, Option<ThreadAt>),
}

/// `at` names what the row stands for, not where it shows, so that a press on one row and a release on another is no
/// click, though the first has moved from under the pointer between them; `among` names the window's set of rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowClick {
    pub among: u64,
    pub at: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerAction {
    Marked,
    Press(KeyEvent),
}

impl PointerAction {
    pub fn enter() -> Self {
        Self::Press(KeyEvent::new(KeyCode::Enter, Modifiers::NONE))
    }
}

#[derive(Clone, Default)]
pub struct Clicks {
    pub selecting: crate::selecting::Selecting,
    said: Rc<RefCell<Option<(MouseEvent, Click)>>>,
    turned: Rc<Cell<Option<MouseEvent>>>,
    rows: Rc<Cell<u64>>,
}

impl Clicks {
    pub fn new(app: &App) -> Self {
        let clicks = Self::default();
        clicks.selecting.listen(app);
        clicks
    }

    pub fn on(&self, widget: &impl Widget, click: Click) {
        widget.mouse_pointer(MousePointer::POINTER);
        self.within(widget, move |_, _, _| Some(click.clone()));
    }

    /// `click` gets the widget's place on the screen and the cell clicked. The button let go elsewhere is told to the
    /// widget it was pressed on, which says nothing of it, so that it is no click. Either button's press and release
    /// are answered alike: which button it was is the event's to say.
    pub fn within(&self, widget: &impl Widget, click: impl Fn(Rect, u16, u16) -> Option<Click> + 'static) {
        let (said, widget, shown) = (self.said.clone(), widget.clone(), widget.downgrade());
        widget.on_mouse(move |_, event| {
            let clicks = matches!(
                event.kind,
                MouseEventKind::Down(MouseButton::Left | MouseButton::Right)
                    | MouseEventKind::Up(MouseButton::Left | MouseButton::Right)
            );
            // A widget nearer the pointer has had the event first, and what it said stands.
            let answered = said.borrow().as_ref().is_some_and(|(of, _)| of == event);
            if answered || !clicks {
                return;
            }
            let rect = shown.upgrade().map(|shown| shown.rect()).filter(|rect| holds(rect, event.x, event.y));
            let click = rect.and_then(|rect| click(rect, event.x, event.y));
            *said.borrow_mut() = click.map(|click| (*event, click));
        });
    }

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

    /// Asked only once the event has been to the widgets.
    pub fn under(&self, event: &MouseEvent) -> Option<Click> {
        self.said.borrow_mut().take().filter(|(of, _)| of == event).map(|(_, click)| click)
    }

    /// `turn` gets how many lines it moves, positive down.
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

    /// Asked only once the event has been to the widgets.
    pub fn turned(&self, event: &MouseEvent) -> bool {
        self.turned.take() == Some(*event)
    }
}

fn holds(rect: &Rect, x: u16, y: u16) -> bool {
    let (x, y) = (f64::from(x), f64::from(y));
    let (right, bottom) = (rect.screen_x + f64::from(rect.width), rect.screen_y + f64::from(rect.height));
    x >= rect.screen_x && x < right && y >= rect.screen_y && y < bottom
}
