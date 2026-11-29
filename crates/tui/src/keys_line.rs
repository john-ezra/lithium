//! A view's keys line. A view says once which keys work in it now, as [`Hint`]s, the most useful first; its line
//! names as many as fit on one row, and last the key that shows the rest: the keys view, which lists every hint the
//! line was given, so that the two cannot say different things.

use crate::fit::{columns, cut_end};
use crate::keys::{Command, Hint, Keys, entry_of};
use opentui::prelude::App;
use std::cell::RefCell;
use std::rc::Rc;

/// What a view names of its keys: the hints it was last given, whole, and the bindings that name the key that shows
/// them.
#[derive(Clone)]
pub struct KeysLine {
    bindings: Rc<RefCell<Keys>>,
    named: Rc<RefCell<Vec<Hint>>>,
}

impl KeysLine {
    pub fn new(bindings: &Rc<RefCell<Keys>>) -> Self {
        Self { bindings: bindings.clone(), named: Rc::default() }
    }

    /// Takes `hints` as the keys that work in the view now, and gives the row that names them in `room` columns, as
    /// [`row`] does, with the key that shows the rest. A view that names no key names none for the rest either.
    pub fn row(&self, app: &App, hints: Vec<Hint>, room: usize) -> String {
        let more = match hints.is_empty() {
            true => None,
            false => {
                let shows = |command| command == Command::Keys;
                self.bindings.borrow().hint(Command::Keys, entry_of(Command::Keys).hint, shows)
            }
        };
        let row = row(app, &hints, more.as_ref(), room);
        self.take(hints);
        row
    }

    /// Takes `hints` as the keys that answer what the view asks, and gives the row that names them in `room` columns,
    /// as [`row`] does, and no key besides: a question names its own keys alone.
    pub fn asked(&self, app: &App, hints: Vec<Hint>, room: usize) -> String {
        let row = row(app, &hints, None, room);
        self.take(hints);
        row
    }

    /// Takes `hints` as the keys that work in the view now, which the view names in rows of its own.
    pub fn take(&self, hints: Vec<Hint>) {
        *self.named.borrow_mut() = hints;
    }

    /// Every key the view last named, whether its row had room for it or not.
    pub fn all(&self) -> Vec<Hint> {
        self.named.borrow().clone()
    }
}

/// `hints`, the most useful first, joined in one row of at most `room` of `app`'s columns, `more` after them, which
/// is the last to give way: where they do not all fit, those that yield go first, the last of them first, and then
/// the rest from the least useful end.
pub fn row(app: &App, hints: &[Hint], more: Option<&Hint>, room: usize) -> String {
    let mut kept: Vec<&Hint> = hints.iter().collect();
    loop {
        let named: Vec<String> = kept.iter().copied().chain(more).map(Hint::to_string).collect();
        let row = if named.is_empty() { String::new() } else { format!(" {} ", named.join(" · ")) };
        if columns(app, &row) <= room {
            return row;
        }
        match kept.iter().rposition(|hint| hint.yields) {
            Some(last) => kept.remove(last),
            None if kept.is_empty() => return String::new(),
            None => kept.remove(kept.len() - 1),
        };
    }
}

/// `hints`, the most useful first, in lines of at most `room` of `app`'s columns, each hint whole on its line and
/// set off as [`row`] sets them off, in at most `rows` lines, as a question names the keys that answer it: those the
/// lines have no room for are dropped from the least useful end, and a hint too long for a line alone is cut to it.
pub fn lines(app: &App, hints: &[Hint], room: usize, rows: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for hint in hints {
        if let Some(last) = lines.last_mut() {
            let longer = format!("{last} · {hint}");
            if columns(app, &longer) < room {
                *last = longer;
                continue;
            }
        }
        if lines.len() == rows {
            break;
        }
        lines.push(format!(" {}", cut_end(app, &hint.to_string(), room.saturating_sub(2))));
    }
    lines
}
