//! A view supplies the full list of local shortcuts for the guide. Only actions needing their own mouse target
//! also appear in the view, named by what they do.

mod wrap;

use crate::click::{Click, Clicks};
use crate::fit::{columns, cut_end};
use crate::keys;
use lithium_client::keys::Hint;
use lithium_client::search::capitalized;
use opentui::prelude::{App, Widget};
use opentui::style::Span;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

#[derive(Clone)]
pub struct KeysLine {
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
        parts: impl IntoIterator<Item = (&'a str, Option<Click>)>,
        wide: usize,
    ) -> Self {
        let (mut clicks, mut from) = (Vec::new(), from);
        for (part, key) in parts {
            let to = (from + columns(app, part)).min(wide);
            clicks.extend(key.map(|key| (from..to, key)));
            from = to + 3;
        }
        Self { clicks }
    }

    pub fn clickable(clicks: Vec<(Range<usize>, Click)>) -> Self {
        Self { clicks }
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

pub struct Controls {
    pub rows: Vec<(Vec<Span<'static>>, Line)>,
    pub fit: bool,
}

pub fn controls(app: &App, hints: &[Hint], room: usize, margin: usize) -> Controls {
    let room = room.saturating_sub(2 * margin);
    let controls: Vec<_> = hints.iter().filter(|hint| hint.is_control()).cloned().collect();
    let width = |hint: &Hint| columns(app, &capitalized(hint.does));
    let fit = controls.iter().all(|hint| width(hint) <= room);
    let rows = wrap::wrapped(&controls, room, |row| {
        row.iter().map(|hint| width(hint)).sum::<usize>() + 3 * row.len().saturating_sub(1)
    });
    let rows = rows
        .into_iter()
        .map(|row| {
            let labels: Vec<_> = row.iter().map(|hint| capitalized(hint.does)).collect();
            let shown = cut_end(app, &labels.join(" · "), room);
            let parts = labels
                .iter()
                .zip(row)
                .map(|(label, hint)| (label.as_str(), hint.pressed().map(|key| Click::Key(keys::event(key)))));
            let line = Line::of(app, margin, parts, margin + columns(app, &shown));
            (vec![Span::from(format!("{:margin$}{shown}", ""))], line)
        })
        .collect();
    Controls { rows, fit }
}

impl KeysLine {
    pub fn new(clicks: &Clicks) -> Self {
        Self { named: Rc::default(), shown: NamedKeys::new(clicks) }
    }

    pub fn row(&self, app: &App, mut hints: Vec<Hint>, room: usize) -> Vec<Span<'static>> {
        // A terminal cannot tell Shift and Enter from Enter, so its new line is Ctrl+J.
        for hint in &mut hints {
            if *hint == Hint::NEWLINE {
                hint.key = "ctrl+j".into();
            }
        }
        self.buttons(controls(app, &hints, room, 1).rows, hints)
    }

    pub fn buttons(&self, buttons: Vec<(Vec<Span<'static>>, Line)>, hints: Vec<Hint>) -> Vec<Span<'static>> {
        let (rows, lines) = buttons.into_iter().unzip();
        self.shown.show(lines);
        *self.named.borrow_mut() = hints;
        stacked(rows)
    }

    pub fn rows(&self) -> usize {
        self.shown.lines.borrow().len()
    }

    pub fn all(&self) -> Vec<Hint> {
        self.named.borrow().clone()
    }

    /// The widget must show what this gave and nothing else, one line to a row.
    pub fn clicked_in(&self, widget: &impl Widget) {
        self.shown.clicked_in(widget);
    }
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
