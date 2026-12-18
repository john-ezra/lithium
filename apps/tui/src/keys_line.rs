//! A view gives its keys once, as [`Hint`]s, the most useful first; its keys line and the keys view both read them, so
//! the two cannot disagree. Where room runs out, hints give way from the least useful end.

use crate::click::{Click, Clicks};
use crate::fit::{columns, cut_end};
use crate::keys::{Command, Hint, Keys, entry_of};
use opentui::input::KeyEvent;
use opentui::prelude::{App, Color, Theme, Widget};
use opentui::style::{Span, Stylize};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

#[derive(Clone)]
pub struct KeysLine {
    bindings: Rc<RefCell<Keys>>,
    named: Rc<RefCell<Vec<Hint>>>,
    shown: NamedKeys,
}

#[derive(Clone)]
pub struct NamedKeys {
    clicks: Clicks,
    lines: Rc<RefCell<Vec<Line>>>,
}

pub struct Line {
    clicks: Vec<(Range<usize>, Click)>,
}

impl Line {
    /// A key's clickable columns stop at `wide`, where a part cut to fit ends.
    pub fn of<'a>(
        app: &App,
        from: usize,
        parts: impl IntoIterator<Item = (&'a str, Option<KeyEvent>)>,
        wide: usize,
    ) -> Self {
        let (mut clicks, mut from) = (Vec::new(), from);
        for (part, key) in parts {
            let to = (from + columns(app, part)).min(wide);
            clicks.extend(key.map(|key| (from..to, Click::Key(key))));
            from = to + 3;
        }
        Self { clicks }
    }

    pub fn clickable(clicks: Vec<(Range<usize>, Click)>) -> Self {
        Self { clicks }
    }

    pub fn with(mut self, clicks: impl IntoIterator<Item = (Range<usize>, Click)>) -> Self {
        self.clicks.extend(clicks);
        self
    }

    pub fn naming(app: &App, from: usize, hints: &[&Hint], wide: usize) -> Self {
        let named: Vec<(String, Option<KeyEvent>)> =
            hints.iter().map(|hint| (hint.to_string(), hint.pressed())).collect();
        Self::of(app, from, named.iter().map(|(text, key)| (text.as_str(), *key)), wide)
    }
}

impl NamedKeys {
    pub fn new(clicks: &Clicks) -> Self {
        Self { clicks: clicks.clone(), lines: Rc::default() }
    }

    pub fn show(&self, lines: Vec<Line>) {
        *self.lines.borrow_mut() = lines;
    }

    /// `widget` must show these lines and nothing else, one line to a row.
    pub fn clicked_in(&self, widget: &impl Widget) {
        let lines = self.lines.clone();
        self.clicks.within(widget, move |rect, x, y| {
            let lines = lines.borrow();
            let (left, top) = (rect.screen_x as usize, rect.screen_y as usize);
            let (x, y) = (usize::from(x), usize::from(y));
            let line = lines.get(y.checked_sub(top)?)?;
            let column = x.checked_sub(left)?;
            let (_, click) = line.clicks.iter().find(|(columns, _)| columns.contains(&column))?;
            Some(click.clone())
        });
    }
}

impl KeysLine {
    pub fn new(bindings: &Rc<RefCell<Keys>>, clicks: &Clicks) -> Self {
        Self { bindings: bindings.clone(), named: Rc::default(), shown: NamedKeys::new(clicks) }
    }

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

    pub fn asked(&self, app: &App, hints: &[Hint], room: usize) -> Vec<Span<'static>> {
        let lines = self.wrapped(app, hints, room);
        *self.named.borrow_mut() = hints.to_vec();
        lines
    }

    /// A view's own rows above the keys that work them, each clicked as its [`Line`] says.
    pub fn under(
        &self,
        app: &App,
        above: Vec<(Vec<Span<'static>>, Line)>,
        hints: &[Hint],
        room: usize,
    ) -> Vec<Span<'static>> {
        let keys = self.asked(app, hints, room);
        let (rows, lines): (Vec<_>, Vec<_>) = above.into_iter().unzip();
        self.shown.lines.borrow_mut().splice(0..0, lines);
        stacked(rows.into_iter().chain([keys]).collect())
    }

    pub fn rows(&self) -> usize {
        self.shown.lines.borrow().len()
    }

    /// Leaves [`Self::all`] as it was: for the few keys of what shows in the view's place.
    pub fn beside(&self, app: &App, hints: &[Hint], room: usize) -> Vec<Span<'static>> {
        self.shown_row(app, fitting(app, hints, room))
    }

    /// For a view that names its keys in rows of its own, or in none.
    pub fn take(&self, hints: Vec<Hint>) {
        self.shown.show(Vec::new());
        *self.named.borrow_mut() = hints;
    }

    /// Includes keys its row had no room for.
    pub fn all(&self) -> Vec<Hint> {
        self.named.borrow().clone()
    }

    /// `widget` must show what this gave and nothing else, one line to a row.
    pub fn clicked_in(&self, widget: &impl Widget) {
        self.shown.clicked_in(widget);
    }

    /// Broken as narrow as takes no more lines, so the lines hold about as many keys each and the last is not left with
    /// one or two.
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

    fn shown_row(&self, app: &App, named: Vec<&Hint>) -> Vec<Span<'static>> {
        let (row, keys) = naming(&named, " ");
        self.show(app, &[(&row, named)]);
        lit(&row, &row, &keys, &app.theme())
    }

    fn show(&self, app: &App, lines: &[(&String, Vec<&Hint>)]) {
        let line = |(text, named): &(&String, Vec<&Hint>)| Line::naming(app, 1, named, columns(app, text));
        self.shown.show(lines.iter().map(line).collect());
    }
}

/// Key ranges are in bytes. A line that names nothing is empty, margins and all.
pub fn naming(named: &[&Hint], margin: &str) -> (String, Vec<Range<usize>>) {
    if named.is_empty() {
        return (String::new(), Vec::new());
    }
    let (mut line, mut keys) = (margin.to_owned(), Vec::with_capacity(named.len()));
    for (at, hint) in named.iter().enumerate() {
        if at > 0 {
            line.push_str(" · ");
        }
        let text = hint.to_string();
        let lit = if hint.click == Some("enter") { text.len() } else { hint.key.len() };
        keys.push(line.len()..line.len() + lit);
        line.push_str(&text);
    }
    line.push_str(margin);
    (line, keys)
}

/// `line` is `text` or its start cut with an ellipsis; `keys` are byte ranges in `text`.
pub fn lit(line: &str, text: &str, keys: &[Range<usize>], theme: &Theme) -> Vec<Span<'static>> {
    lit_in(line, text, keys, theme.foreground)
}

pub fn lit_in(line: &str, text: &str, keys: &[Range<usize>], color: Color) -> Vec<Span<'static>> {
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

pub fn plain(line: &[Span]) -> String {
    line.iter().map(|span| span.content.as_ref()).collect()
}

fn joined(named: &[&Hint]) -> String {
    naming(named, " ").0
}

fn cut(app: &App, named: &[&Hint], room: usize) -> String {
    let named: Vec<String> = named.iter().map(|hint| hint.to_string()).collect();
    format!(" {}", cut_end(app, &named.join(" · "), room.saturating_sub(2)))
}

fn fitting<'a>(app: &App, hints: &'a [Hint], room: usize) -> Vec<&'a Hint> {
    let mut kept: Vec<&Hint> = hints.iter().collect();
    while columns(app, &joined(&kept)) > room {
        kept.pop();
    }
    kept
}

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

pub fn lines(app: &App, hints: &[Hint], room: usize, rows: usize) -> Vec<String> {
    broken(app, hints, room, rows).iter().map(|named| cut(app, named, room)).collect()
}
