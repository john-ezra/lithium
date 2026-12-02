//! A view's keys line. A view says once which keys work in it now, as [`Hint`]s, the most useful first; its line, where
//! it has one, names every one of them, on as many rows as they take, and last the key that shows the keys view, which
//! lists them too, so that the two cannot say different things. A click on a key the line names presses it, so every
//! key a view names is within reach of the mouse too.
//!
//! Every line that names keys, in any view, reads the same way, as [`lit`] draws it: each key in the text's own color,
//! and what it does left in the muted color of the line, so that the keys are what the eye finds.

use crate::click::{Click, Clicks};
use crate::fit::{columns, cut_end};
use crate::keys::{Command, Hint, Keys, entry_of};
use opentui::input::KeyEvent;
use opentui::prelude::{App, Color, Theme, Widget};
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

    /// The line whose `keys` a click presses, each in its columns.
    pub fn keyed(keys: Vec<(Range<usize>, KeyEvent)>) -> Self {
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

    /// Takes `hints` as the keys that work in the view now, and gives the lines that name them in `room` columns, as
    /// [`Self::asked`] does, with the key that shows the keys view after them. A view that names no key names that one
    /// neither.
    pub fn row(&self, app: &App, hints: Vec<Hint>, room: usize) -> Vec<Span<'static>> {
        let more = match hints.is_empty() {
            true => None,
            false => {
                let shows = |command| command == Command::Keys;
                self.bindings.borrow().hint(Command::Keys, entry_of(Command::Keys).hint, shows)
            }
        };
        let named: Vec<Hint> = hints.iter().cloned().chain(more).collect();
        let lines = self.wrapped(app, &named, room);
        *self.named.borrow_mut() = hints;
        lines
    }

    /// Takes `hints` as the keys that answer what the view asks, and gives the lines that name them, whole, in `room`
    /// columns, as [`lines`] breaks them, [`lit`] and one under another, and no key besides: a question names its own
    /// keys alone.
    pub fn asked(&self, app: &App, hints: &[Hint], room: usize) -> Vec<Span<'static>> {
        let lines = self.wrapped(app, hints, room);
        *self.named.borrow_mut() = hints.to_vec();
        lines
    }

    /// How many rows the lines it last gave to show take.
    pub fn rows(&self) -> usize {
        self.shown.lines.borrow().len()
    }

    /// Gives the one row that names as many of `hints` as fit in `room` columns, as [`fitting`] chooses them, and no key
    /// besides, leaving the keys the view names as they were: for the few keys of what shows in the view's place.
    pub fn beside(&self, app: &App, hints: &[Hint], room: usize) -> Vec<Span<'static>> {
        self.shown_row(app, fitting(app, hints, room))
    }

    /// Takes `hints` as the keys that work in the view now, which the view names in rows of its own, or in none.
    pub fn take(&self, hints: Vec<Hint>) {
        self.shown.show(Vec::new());
        *self.named.borrow_mut() = hints;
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

    /// The lines that name `hints` in `room` columns, as [`lines`] breaks them, [`lit`] and one under another, which
    /// it takes as what shows. They are broken as narrow as takes no more lines, so that each line holds about as
    /// many keys as the others and the last is not left one or two of its own.
    fn wrapped(&self, app: &App, hints: &[Hint], room: usize) -> Vec<Span<'static>> {
        let rows = broken(app, hints, room, usize::MAX).len();
        let fits = |narrower: &usize| broken(app, hints, *narrower, usize::MAX).len() == rows;
        let narrowest = (1..room).rev().take_while(fits).last().unwrap_or(room);
        let broken = broken(app, hints, narrowest, usize::MAX);
        let lines: Vec<String> = broken.iter().map(|named| cut(app, named, room)).collect();
        self.show(app, &lines.iter().zip(broken.iter().cloned()).collect::<Vec<_>>());
        let theme = app.theme();
        let shown = lines.iter().zip(&broken).map(|(line, named)| {
            let (text, keys) = naming(named, " ");
            lit(line, &text, &keys, &theme)
        });
        stacked(shown.collect())
    }

    /// Takes `named` as the one row that shows, and gives it [`lit`].
    fn shown_row(&self, app: &App, named: Vec<&Hint>) -> Vec<Span<'static>> {
        let (row, keys) = naming(&named, " ");
        self.show(app, &[(&row, named)]);
        lit(&row, &row, &keys, &app.theme())
    }

    /// Takes `lines` as what shows, each with the hints it names in order, after a column and with ` · ` between.
    fn show(&self, app: &App, lines: &[(&String, Vec<&Hint>)]) {
        let line = |(text, named): &(&String, Vec<&Hint>)| Line::naming(app, 1, named, columns(app, text));
        self.shown.show(lines.iter().map(line).collect());
    }
}

/// `named` as one line names them, between two `margin`s, with ` · ` between: the line, and where each key is in it,
/// by bytes. A line that names nothing is empty, margins and all.
pub fn naming(named: &[&Hint], margin: &str) -> (String, Vec<Range<usize>>) {
    if named.is_empty() {
        return (String::new(), Vec::new());
    }
    let (mut line, mut keys) = (margin.to_owned(), Vec::with_capacity(named.len()));
    for (at, hint) in named.iter().enumerate() {
        if at > 0 {
            line.push_str(" · ");
        }
        keys.push(line.len()..line.len() + hint.key.len());
        line.push_str(&hint.to_string());
    }
    line.push_str(margin);
    (line, keys)
}

/// `line`, which is `text` or its start cut with an ellipsis, each key of `text`, at `keys` in it, that `line` shows
/// in the text color of `theme`, and the rest left in the color of what it is set in, which a view mutes.
pub fn lit(line: &str, text: &str, keys: &[Range<usize>], theme: &Theme) -> Vec<Span<'static>> {
    lit_in(line, text, keys, theme.foreground)
}

/// `line` as [`lit`] draws it, each key in `color`: for keys named on a fill of their own, such as a bar.
pub fn lit_in(line: &str, text: &str, keys: &[Range<usize>], color: Color) -> Vec<Span<'static>> {
    // What is left of `text` before the ellipsis, where it was cut.
    let kept = if text.starts_with(line) { line.len() } else { line.len().saturating_sub('…'.len_utf8()) };
    let (mut spans, mut from) = (Vec::new(), 0);
    for key in keys.iter().map(|key| key.start.min(kept)..key.end.min(kept)).filter(|key| !key.is_empty()) {
        spans.push(Span::from(line[from..key.start].to_owned()));
        spans.push(line[key.clone()].to_owned().fg(color));
        from = key.end;
    }
    spans.push(Span::from(line[from..].to_owned()));
    spans
}

/// `lines`, each a line of spans, one under another.
pub fn stacked(lines: Vec<Vec<Span<'static>>>) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for (at, line) in lines.into_iter().enumerate() {
        if at > 0 {
            spans.push(Span::from("\n"));
        }
        spans.extend(line);
    }
    spans
}

/// What `line` says, its colors aside.
pub fn plain(line: &[Span]) -> String {
    line.iter().map(|span| span.content.as_ref()).collect()
}

/// `named` as one line names them: after a column, with ` · ` between, and a column after.
fn joined(named: &[&Hint]) -> String {
    naming(named, " ").0
}

/// `named` as one of several lines names them: after a column, with ` · ` between, cut to `room` columns less one.
fn cut(app: &App, named: &[&Hint], room: usize) -> String {
    let named: Vec<String> = named.iter().map(|hint| hint.to_string()).collect();
    format!(" {}", cut_end(app, &named.join(" · "), room.saturating_sub(2)))
}

/// The hints of `hints`, the most useful first, that one row of at most `room` of `app`'s columns names: where they
/// do not all fit, those from the least useful end give way.
fn fitting<'a>(app: &App, hints: &'a [Hint], room: usize) -> Vec<&'a Hint> {
    let mut kept: Vec<&Hint> = hints.iter().collect();
    while columns(app, &joined(&kept)) > room {
        kept.pop();
    }
    kept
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

/// `hints`, the most useful first, in lines of at most `room` of `app`'s columns, each hint whole on its line and
/// set off as a row of them is, in at most `rows` lines, as a question names the keys that answer it: those the
/// lines have no room for are dropped from the least useful end, and a hint too long for a line alone is cut to it.
pub fn lines(app: &App, hints: &[Hint], room: usize, rows: usize) -> Vec<String> {
    broken(app, hints, room, rows).iter().map(|named| cut(app, named, room)).collect()
}
