//! The rows of a view that show, of the lines it has: which line is first, and where the mark is on each row drawn.
//! The lines follow the view's mark, so that it is always in view, until the wheel moves them, and then stay where
//! the wheel left them until the mark moves. A view draws the lines its window gives it, says of each row a click
//! acts on where its mark is then, and is asked for that by the row's number when one is clicked.

use crate::click::{Click, Clicked, Clicks};
use opentui::input::KeyEvent;
use opentui::prelude::Widget;
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

/// A view's window on its lines, `T` being where its mark can be.
pub struct Window<T = ()> {
    clicks: Clicks,
    /// The number of its rows among all that are drawn.
    among: u64,
    /// The first line shown, and whether the wheel put it there, which each turn of the wheel changes as it comes.
    first: Rc<Cell<(usize, bool)>>,
    /// Where the mark was when the lines last showed: the wheel's place stands until it is elsewhere.
    kept: RefCell<Option<T>>,
    /// Where the mark is on each row drawn that a click acts on, in the order drawn.
    drawn: RefCell<Vec<T>>,
}

impl<T: Clone + PartialEq> Window<T> {
    /// A window from the first line.
    pub fn new(clicks: &Clicks) -> Self {
        let (kept, drawn) = (RefCell::new(None), RefCell::new(Vec::new()));
        Self { clicks: clicks.clone(), among: clicks.rows(), first: Rc::default(), kept, drawn }
    }

    /// A window from the first line, whose lines the wheel over `widget` moves, a line a turn.
    pub fn over(clicks: &Clicks, widget: &impl Widget) -> Self {
        let window = Self::new(clicks);
        let first = window.first.clone();
        clicks.wheel(widget, move |by| first.set((first.get().0.saturating_add_signed(by), true)));
        window
    }

    /// The lines to draw of `lines`, in `room` rows, and forgets the rows drawn before. With the `mark` somewhere, on
    /// the lines given with it, they are those that keep it in view, unless the wheel has moved them since it came
    /// there.
    pub fn show(&self, lines: usize, room: usize, mark: Option<(T, Range<usize>)>) -> Range<usize> {
        let (mut first, mut wheeled) = self.first.get();
        let (mark, on) = mark.unzip();
        wheeled &= mark == *self.kept.borrow();
        if let Some(on) = on.filter(|_| !wheeled) {
            first = first.min(on.start).max(on.end.saturating_sub(room));
        }
        first = first.min(lines.saturating_sub(room));
        self.first.set((first, wheeled));
        *self.kept.borrow_mut() = mark;
        self.afresh();
        first..lines.min(first + room)
    }

    /// Forgets the rows drawn before, as a view does that draws its rows anew by itself and shows them all.
    pub fn afresh(&self) {
        self.drawn.borrow_mut().clear();
    }

    /// Says that a click on `widget`, a row drawn, acts with the mark at `mark`.
    pub fn row(&self, widget: &impl Widget, mark: T) {
        let mut drawn = self.drawn.borrow_mut();
        self.clicks.on(widget, Click::Row(Clicked { among: self.among, at: drawn.len() }));
        drawn.push(mark);
    }

    /// Says that a click on `widget`, a row drawn, presses `key`, where the row names the key that acts on it.
    pub fn key(&self, widget: &impl Widget, key: KeyEvent) {
        self.clicks.on(widget, Click::Key(key));
    }

    /// Where the mark is on `row`, if it is one of the rows drawn here that a click acts on.
    pub fn pointed(&self, row: Clicked) -> Option<T> {
        self.drawn.borrow().get(row.at).filter(|_| row.among == self.among).cloned()
    }

    /// How many rows drawn a click acts on.
    pub fn count(&self) -> usize {
        self.drawn.borrow().len()
    }

    /// Moves the lines `by` lines, down for more, as far as they go.
    pub fn scroll(&self, by: isize) {
        self.first.set((self.first.get().0.saturating_add_signed(by), false));
    }

    /// Shows the lines from the first again, following the mark.
    pub fn to_first(&self) {
        self.first.set((0, false));
    }

    /// Has the lines follow the mark again, from where they are.
    pub fn follow(&self) {
        self.first.set((self.first.get().0, false));
    }
}

impl Window<usize> {
    /// The lines to draw of `lines`, in `room` rows, as [`Window::show`] gives them, with the mark on the line `at`.
    pub fn show_with(&self, lines: usize, room: usize, at: usize) -> Range<usize> {
        self.show(lines, room, Some((at, at..at + 1)))
    }
}
