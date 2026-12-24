use crate::click::{Click, Clicks, RowClick};
use opentui::input::KeyEvent;
use opentui::prelude::Widget;
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

pub struct Window<T = ()> {
    clicks: Clicks,
    among: u64,
    /// The first line shown, and whether the wheel put it there.
    first: Rc<Cell<(usize, bool)>>,
    /// Where the mark was when the lines last showed; the wheel's place stands until the mark moves from it.
    kept: RefCell<Option<T>>,
    drawn: RefCell<Vec<T>>,
}

impl<T: Clone + PartialEq> Window<T> {
    pub fn new(clicks: &Clicks) -> Self {
        let (kept, drawn) = (RefCell::new(None), RefCell::new(Vec::new()));
        Self { clicks: clicks.clone(), among: clicks.rows(), first: Rc::default(), kept, drawn }
    }

    pub fn over(clicks: &Clicks, widget: &impl Widget) -> Self {
        let window = Self::new(clicks);
        let first = window.first.clone();
        clicks.wheel(widget, move |by| first.set((first.get().0.saturating_add_signed(by), true)));
        window
    }

    pub fn show(&self, lines: usize, room: usize, mark: Option<(T, Range<usize>)>) -> Range<usize> {
        self.afresh();
        self.range(lines, room, mark)
    }

    /// For a view that keeps widgets and their click targets as rows scroll out of sight.
    pub fn range(&self, lines: usize, room: usize, mark: Option<(T, Range<usize>)>) -> Range<usize> {
        let (mut first, mut wheeled) = self.first.get();
        let (mark, on) = mark.unzip();
        wheeled &= mark == *self.kept.borrow();
        if let Some(on) = on.filter(|_| !wheeled) {
            first = first.min(on.start).max(on.end.saturating_sub(room));
        }
        first = first.min(lines.saturating_sub(room));
        self.first.set((first, wheeled));
        *self.kept.borrow_mut() = mark;
        first..lines.min(first + room)
    }

    pub fn afresh(&self) {
        self.drawn.borrow_mut().clear();
    }

    pub fn row(&self, widget: &impl Widget, mark: T) {
        self.clicks.on(widget, self.click(mark));
    }

    pub fn click(&self, mark: T) -> Click {
        let mut drawn = self.drawn.borrow_mut();
        let at = drawn.len();
        drawn.push(mark);
        Click::Row(RowClick { among: self.among, at })
    }

    /// Text standing for `marks`, of which `pick` chooses by the screen row clicked.
    pub fn text(
        &self,
        widget: &impl Widget,
        marks: impl IntoIterator<Item = T>,
        pick: impl Fn(u16) -> usize + 'static,
    ) {
        let mut drawn = self.drawn.borrow_mut();
        let (among, first) = (self.among, drawn.len());
        drawn.extend(marks);
        self.clicks.within(widget, move |_, _, y| Some(Click::Text(RowClick { among, at: first + pick(y) })));
    }

    pub fn key(&self, widget: &impl Widget, key: KeyEvent) {
        self.clicks.on(widget, Click::Key(key));
    }

    pub fn pointed(&self, row: RowClick) -> Option<T> {
        self.drawn.borrow().get(row.at).filter(|_| row.among == self.among).cloned()
    }

    pub fn count(&self) -> usize {
        self.drawn.borrow().len()
    }

    pub fn scroll(&self, by: isize) {
        self.first.set((self.first.get().0.saturating_add_signed(by), false));
    }

    pub fn start(&self) -> usize {
        self.first.get().0
    }

    pub fn restore(&self, first: usize) {
        self.first.set((first, false));
    }

    pub fn to_first(&self) {
        self.first.set((0, false));
    }

    pub fn follow(&self) {
        self.first.set((self.first.get().0, false));
    }
}

impl Window<usize> {
    pub fn show_with(&self, lines: usize, room: usize, at: usize) -> Range<usize> {
        self.show(lines, room, Some((at, at..at + 1)))
    }
}
