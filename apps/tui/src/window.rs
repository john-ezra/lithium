use crate::click::{Click, Clicks, RowClick};
use opentui::input::KeyEvent;
use opentui::prelude::Widget;
use std::cell::{Cell, RefCell};
use std::mem;
use std::ops::Range;
use std::rc::Rc;

/// The rows a drawing made, each by a number that stays with what the row stands for from one drawing to the next,
/// wherever it then shows, so that a click acts on the row it was made on.
pub struct Drawn<T> {
    now: Vec<(usize, T)>,
    before: Vec<(usize, T)>,
    /// Where in `before` the next row is likely to be, after the last one found there.
    next: usize,
    named: usize,
}

impl<T: PartialEq> Drawn<T> {
    pub fn new() -> Self {
        Self { now: Vec::new(), before: Vec::new(), next: 0, named: 0 }
    }

    pub fn afresh(&mut self) {
        self.before = mem::take(&mut self.now);
        self.next = 0;
    }

    /// The number of a row drawn for `mark`, one for all of those drawn for it one after another.
    pub fn row(&mut self, mark: T) -> usize {
        let same = |(_, drawn): &(usize, T)| *drawn == mark;
        let name = if let Some((name, _)) = self.now.last().filter(|row| same(row)) {
            *name
        } else {
            // Most rows follow the one they followed before, and a conversation has thousands.
            let next = Some(self.next).filter(|at| self.before.get(*at).is_some_and(same));
            if let Some(at) = next.or_else(|| self.before.iter().position(same)) {
                self.next = at + 1;
                self.before[at].0
            } else {
                self.named += 1;
                self.named
            }
        };
        self.now.push((name, mark));
        name
    }

    pub fn get(&self, name: usize) -> Option<&T> {
        self.now.iter().find(|(drawn, _)| *drawn == name).map(|(_, mark)| mark)
    }
}

pub struct Window<T = ()> {
    clicks: Clicks,
    among: u64,
    /// The first line shown, and whether the wheel put it there.
    first: Rc<Cell<(usize, bool)>>,
    /// Where the mark was when the lines last showed; the wheel's place stands until the mark moves from it.
    kept: RefCell<Option<T>>,
    drawn: RefCell<Drawn<T>>,
}

impl<T: Clone + PartialEq> Window<T> {
    pub fn new(clicks: &Clicks) -> Self {
        let (kept, drawn) = (RefCell::new(None), RefCell::new(Drawn::new()));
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
        self.drawn.borrow_mut().afresh();
    }

    pub fn row(&self, widget: &impl Widget, mark: T) {
        self.clicks.on(widget, self.click(mark));
    }

    pub fn click(&self, mark: T) -> Click {
        Click::Row(RowClick { among: self.among, at: self.drawn.borrow_mut().row(mark) })
    }

    /// Text standing for `marks`, of which `pick` chooses by the screen row clicked.
    pub fn text(
        &self,
        widget: &impl Widget,
        marks: impl IntoIterator<Item = T>,
        pick: impl Fn(u16) -> usize + 'static,
    ) {
        let among = self.among;
        let names: Vec<usize> = marks.into_iter().map(|mark| self.drawn.borrow_mut().row(mark)).collect();
        self.clicks.within(widget, move |_, _, y| Some(Click::Text(RowClick { among, at: *names.get(pick(y))? })));
    }

    pub fn key(&self, widget: &impl Widget, key: KeyEvent) {
        self.clicks.on(widget, Click::Key(key));
    }

    /// What the row clicked stands for, while one is still drawn for it.
    pub fn pointed(&self, row: RowClick) -> Option<T> {
        self.drawn.borrow().get(row.at).filter(|_| row.among == self.among).cloned()
    }

    /// One keyboard stop can span several clickable lines.
    pub fn count(&self) -> usize {
        self.drawn.borrow().now.chunk_by(|a, b| a.0 == b.0).count()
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
