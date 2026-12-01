//! A view's keys line. A view says once which keys work in it now, as [`Hint`]s, the most useful first; its line
//! names as many as fit on one row, and last the key that shows the rest: the keys view, which lists every hint the
//! line was given, so that the two cannot say different things. A click on a key the line names presses it, so every
//! key a view names is within reach of the mouse too.

use crate::click::{Click, Clicks};
use crate::fit::{columns, cut_end};
use crate::keys::{Command, Hint, Keys, entry_of};
use opentui::input::KeyEvent;
use opentui::prelude::{App, Theme, Widget};
use opentui::style::{Span, Stylize};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

/// What a view names of its keys: the hints it was last given, whole, and the bindings that name the key that shows
/// them.
#[derive(Clone)]
pub struct KeysLine {
    bindings: Rc<RefCell<Keys>>,
    named: Rc<RefCell<Vec<Hint>>>,
    /// The lines it last gave to show.
    shown: Named,
}

/// The keys named in the lines of something shown, each of which a click presses.
#[derive(Clone)]
pub struct Named {
    clicks: Clicks,
    lines: Rc<RefCell<Vec<Line>>>,
}

/// A line that names keys, as it shows: the columns in it of each key a click presses.
pub struct Line {
    keys: Vec<(Range<usize>, KeyEvent)>,
}

impl Line {
    /// The line of `parts`, each with the key a click on it presses, if it names one, in order from the column
    /// `from` with ` · ` between, the line being `wide` columns in all, where a part cut to fit ends.
    pub fn of<'a>(
        app: &App,
        from: usize,
        parts: impl IntoIterator<Item = (&'a str, Option<KeyEvent>)>,
        wide: usize,
    ) -> Self {
        let (mut keys, mut from) = (Vec::new(), from);
        for (part, key) in parts {
            let to = (from + columns(app, part)).min(wide);
            keys.extend(key.map(|key| (from..to, key)));
            from = to + 3;
        }
        Self { keys }
    }

    /// The line that names `hints` in order from the column `from`, as [`Line::of`] makes it.
    pub fn naming(app: &App, from: usize, hints: &[&Hint], wide: usize) -> Self {
        let named: Vec<(String, Option<KeyEvent>)> =
            hints.iter().map(|hint| (hint.to_string(), hint.pressed())).collect();
        Self::of(app, from, named.iter().map(|(text, key)| (text.as_str(), *key)), wide)
    }
}

impl Named {
    pub fn new(clicks: &Clicks) -> Self {
        Self { clicks: clicks.clone(), lines: Rc::default() }
    }

    /// Takes `lines` as what shows now, the first line first.
    pub fn show(&self, lines: Vec<Line>) {
        *self.lines.borrow_mut() = lines;
    }

    /// Has a click on a key named in the lines that show press that key, `widget` being the text that shows them and
    /// nothing else, a line to a row.
    pub fn clicked_in(&self, widget: &impl Widget) {
        let lines = self.lines.clone();
        self.clicks.within(widget, move |rect, x, y| {
            let lines = lines.borrow();
            let (left, top) = (rect.screen_x as usize, rect.screen_y as usize);
            let (x, y) = (usize::from(x), usize::from(y));
            let line = lines.get(y.checked_sub(top)?)?;
            let column = x.checked_sub(left)?;
            let (_, key) = line.keys.iter().find(|(columns, _)| columns.contains(&column))?;
            Some(Click::Key(*key))
        });
    }
}

impl KeysLine {
    pub fn new(bindings: &Rc<RefCell<Keys>>, clicks: &Clicks) -> Self {
        Self { bindings: bindings.clone(), named: Rc::default(), shown: Named::new(clicks) }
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
        let named = fitting(app, &hints, more.as_ref(), room);
        let row = joined(&named);
        self.show(app, &[(&row, named)]);
        *self.named.borrow_mut() = hints;
        row
    }

    /// Takes `hints` as the keys that answer what the view asks, and gives the row that names them in `room` columns,
    /// as [`row`] does, and no key besides: a question names its own keys alone.
    pub fn asked(&self, app: &App, hints: Vec<Hint>, room: usize) -> String {
        let named = fitting(app, &hints, None, room);
        let row = joined(&named);
        self.show(app, &[(&row, named)]);
        *self.named.borrow_mut() = hints;
        row
    }

    /// Gives the row that names `hints` in `room` columns, as [`row`] does, and no key besides, leaving the keys the
    /// view names as they were: for the keys of what shows in the view's place.
    pub fn beside(&self, app: &App, hints: &[Hint], room: usize) -> String {
        let named = fitting(app, hints, None, room);
        let row = joined(&named);
        self.show(app, &[(&row, named)]);
        row
    }

    /// Takes `hints` as the keys that answer what the view asks, and gives the lines that name them, whole, in
    /// `room` columns, as [`lines`] does.
    pub fn asked_in_lines(&self, app: &App, hints: &[Hint], room: usize) -> Vec<String> {
        let broken = broken(app, hints, room, usize::MAX);
        let lines: Vec<String> = broken.iter().map(|named| cut(app, named, room)).collect();
        self.show(app, &lines.iter().zip(broken).collect::<Vec<_>>());
        *self.named.borrow_mut() = hints.to_vec();
        lines
    }

    /// Takes `hints` as the keys that work in the view now, which the view names in rows of its own, or in none.
    pub fn take(&self, hints: Vec<Hint>) {
        self.shown.show(Vec::new());
        *self.named.borrow_mut() = hints;
    }

    /// `row`, a row this line gave, with each key it names in the theme's text color and what the key does left in
    /// the color of the text it is set in, which a view has muted: the keys are what the eye looks for.
    pub fn lit(&self, row: String, theme: &Theme) -> Vec<Span<'static>> {
        let named = self.named.borrow();
        let shows = |command| command == Command::Keys;
        let more = self.bindings.borrow().hint(Command::Keys, entry_of(Command::Keys).hint, shows);
        let (mut spans, mut rest) = (Vec::new(), row.as_str());
        for hint in named.iter().chain(&more) {
            // Each key in turn, where the row names it whole; a hint the row had no room for is not in it.
            let Some(at) = rest.find(&format!("{hint}")) else { continue };
            let (before, from) = rest.split_at(at);
            let (key, after) = from.split_at(hint.key.len());
            spans.extend([Span::from(before.to_owned()), key.to_owned().fg(theme.foreground)]);
            rest = after;
        }
        spans.push(rest.to_owned().into());
        spans
    }

    /// Every key the view last named, whether its row had room for it or not.
    pub fn all(&self) -> Vec<Hint> {
        self.named.borrow().clone()
    }

    /// Has a click on a key named in what it gives to show press that key, `widget` being the text that shows it and
    /// nothing else, a line to a row.
    pub fn clicked_in(&self, widget: &impl Widget) {
        self.shown.clicked_in(widget);
    }

    /// Takes `lines` as what shows, each with the hints it names in order, after a column and with ` · ` between.
    fn show(&self, app: &App, lines: &[(&String, Vec<&Hint>)]) {
        let line = |(text, named): &(&String, Vec<&Hint>)| Line::naming(app, 1, named, columns(app, text));
        self.shown.show(lines.iter().map(line).collect());
    }
}

/// `named` as one line names them: after a column, with ` · ` between, and a column after.
fn joined(named: &[&Hint]) -> String {
    let named: Vec<String> = named.iter().map(|hint| hint.to_string()).collect();
    if named.is_empty() { String::new() } else { format!(" {} ", named.join(" · ")) }
}

/// `named` as one of several lines names them: after a column, with ` · ` between, cut to `room` columns less one.
fn cut(app: &App, named: &[&Hint], room: usize) -> String {
    let named: Vec<String> = named.iter().map(|hint| hint.to_string()).collect();
    format!(" {}", cut_end(app, &named.join(" · "), room.saturating_sub(2)))
}

/// The hints of `hints`, the most useful first, that one row of at most `room` of `app`'s columns names, `more`
/// after them, which is the last to give way: where they do not all fit, those that yield go first, the last of them
/// first, and then the rest from the least useful end.
fn fitting<'a>(app: &App, hints: &'a [Hint], more: Option<&'a Hint>, room: usize) -> Vec<&'a Hint> {
    let mut kept: Vec<&Hint> = hints.iter().collect();
    loop {
        let named: Vec<&Hint> = kept.iter().copied().chain(more).collect();
        if columns(app, &joined(&named)) <= room {
            return named;
        }
        match kept.iter().rposition(|hint| hint.yields) {
            Some(last) => kept.remove(last),
            None if kept.is_empty() => return Vec::new(),
            None => kept.remove(kept.len() - 1),
        };
    }
}

/// The hints of `hints`, the most useful first, that each of at most `rows` lines of `room` of `app`'s columns
/// names, each hint whole on its line: those the lines have no room for are dropped from the least useful end.
fn broken<'a>(app: &App, hints: &'a [Hint], room: usize, rows: usize) -> Vec<Vec<&'a Hint>> {
    let mut lines: Vec<Vec<&Hint>> = Vec::new();
    for hint in hints {
        if let Some(last) = lines.last_mut() {
            last.push(hint);
            if columns(app, &cut(app, last, usize::MAX)) < room {
                continue;
            }
            last.pop();
        }
        if lines.len() == rows {
            break;
        }
        lines.push(vec![hint]);
    }
    lines
}

/// `hints`, the most useful first, joined in one row of at most `room` of `app`'s columns, `more` after them, as
/// [`fitting`] chooses them.
pub fn row(app: &App, hints: &[Hint], more: Option<&Hint>, room: usize) -> String {
    joined(&fitting(app, hints, more, room))
}

/// `hints`, the most useful first, in lines of at most `room` of `app`'s columns, each hint whole on its line and
/// set off as [`row`] sets them off, in at most `rows` lines, as a question names the keys that answer it: those the
/// lines have no room for are dropped from the least useful end, and a hint too long for a line alone is cut to it.
pub fn lines(app: &App, hints: &[Hint], room: usize, rows: usize) -> Vec<String> {
    broken(app, hints, room, rows).iter().map(|named| cut(app, named, room)).collect()
}
