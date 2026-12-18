//! Local choices start on the safe way out. Moving the mark and acting on it use different keys,
//! including on terminals that send a held key as a series of ordinary presses.
//!
//! Each choice is a button, and the fill of the one Enter takes sets it apart from the rest.

use crate::click::Click;
use crate::fit::columns;
use crate::keys::{Hint, key_named};
use crate::keys_line::{self, KeysLine, Line};
use crate::theme::{mixed, painted};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::prelude::{App, Color, Style, Theme};
use opentui::style::Span;
use std::cell::Cell;
use std::ops::Range;

pub const KEYS: [Hint; 3] = [Hint::own("←→", "move"), Hint::own("enter", "choose"), Hint::own("esc", "back")];

/// Either side of a button's label, within its fill, as the page's own button has.
const PADDING: usize = 1;

/// Between two buttons.
const GAP: usize = 2;

/// Before a dialog's buttons, as before its keys.
const MARGIN: usize = 1;

/// How far a button that Enter does not take is filled from what it lies on toward the text there.
const FILL: f32 = 0.24;

#[derive(Clone, Debug)]
pub struct Confirm {
    labels: [&'static str; 3],
    at: usize,
    visible: Cell<bool>,
}

/// The colors of buttons on one ground.
#[derive(Clone, Copy)]
pub struct Fills {
    marked: Style,
    other: Style,
}

impl Fills {
    /// `text` reads on `ground`, and `lit` fills the button Enter takes.
    pub fn on(ground: Color, text: Color, lit: Color) -> Self {
        Self { marked: Style::new().fg(ground).bg(lit), other: Style::new().fg(text).bg(mixed(ground, text, FILL)) }
    }

    /// On the page and its panels, where the button Enter takes is filled as the page's own button is.
    pub fn of(theme: &Theme) -> Self {
        Self::on(painted(theme).background, theme.foreground, theme.accent)
    }
}

/// Buttons side by side, or the clear row between two such rows.
#[derive(Default)]
pub struct Row {
    pub spans: Vec<Span<'static>>,
    pub columns: usize,
    keys: Vec<(Range<usize>, KeyEvent)>,
}

impl Row {
    /// The key a click on `column` of the row presses.
    pub fn pressed(&self, column: usize) -> Option<KeyEvent> {
        self.keys.iter().find(|(columns, _)| columns.contains(&column)).map(|(_, key)| *key)
    }

    pub fn clicks(&self) -> impl Iterator<Item = (Range<usize>, Click)> + '_ {
        self.keys.iter().map(|(columns, key)| (columns.clone(), Click::Key(*key)))
    }
}

impl Confirm {
    pub fn new(cancel: &'static str, action: &'static str) -> Self {
        Self { labels: [cancel, action, ""], at: 0, visible: Cell::new(false) }
    }

    pub fn also(mut self, action: &'static str) -> Self {
        self.labels[2] = action;
        self
    }

    pub fn reset(&mut self) {
        self.at = 0;
        self.visible.set(false);
    }

    pub fn visible(&self, visible: bool) {
        self.visible.set(visible);
    }

    fn labels(&self) -> &[&'static str] {
        &self.labels[..if self.labels[2].is_empty() { 2 } else { 3 }]
    }

    /// A click on the marked button takes it, and a click on another only moves the mark there.
    fn click(&self, index: usize) -> KeyEvent {
        let key = match index.cmp(&self.at) {
            std::cmp::Ordering::Equal => "enter",
            std::cmp::Ordering::Less if index == 0 => "home",
            std::cmp::Ordering::Greater if index == 2 => "end",
            std::cmp::Ordering::Less => "left",
            std::cmp::Ordering::Greater => "right",
        };
        key_named(key).expect("the keys that move the mark are keys")
    }

    /// Each row starts `lead` columns in and ends within `width`, wherever a button alone does. A clear row parts
    /// two rows, whose fills would otherwise run together.
    pub fn buttons(&self, app: &App, fills: &Fills, lead: usize, width: usize) -> Vec<Row> {
        let mut rows: Vec<Row> = vec![Row::default()];
        for (index, label) in self.labels().iter().enumerate() {
            let button = format!("{:PADDING$}{label}{:PADDING$}", "", "");
            let wide = columns(app, &button);
            if rows.last().is_some_and(|row| !row.keys.is_empty() && row.columns + GAP + wide > width) {
                rows.extend([Row::default(), Row::default()]);
            }
            let row = rows.last_mut().expect("a row was begun");
            let space = if row.keys.is_empty() { lead } else { GAP };
            let from = row.columns + space;
            let fill = if index == self.at { fills.marked } else { fills.other };
            row.spans.extend([Span::from(" ".repeat(space)), Span::styled(button, fill)]);
            row.keys.push((from..from + wide, self.click(index)));
            row.columns = from + wide;
        }
        rows
    }

    /// Every button on one row, however wide.
    pub fn row(&self, app: &App, fills: &Fills) -> Row {
        self.buttons(app, fills, 0, usize::MAX).pop().expect("a confirmation has choices")
    }

    /// The rows above the keys that work the buttons: the buttons and a clear row under them, and a clear row over
    /// them where they are `apart`.
    fn above_keys(&self, app: &App, width: usize, apart: bool) -> Vec<Row> {
        let buttons = self.buttons(app, &Fills::of(&app.theme()), MARGIN, width.saturating_sub(MARGIN));
        apart.then(Row::default).into_iter().chain(buttons).chain([Row::default()]).collect()
    }

    fn needs(&self, app: &App, width: usize, apart: bool) -> Option<usize> {
        let above = self.above_keys(app, width, apart);
        let whole = above.iter().all(|row| row.columns + MARGIN <= width);
        whole.then(|| above.len() + keys_line::lines(app, &KEYS, width, usize::MAX).len())
    }

    fn drawn(&self, app: &App, line: &KeysLine, width: usize, rows: usize, apart: bool) -> Vec<Span<'static>> {
        self.visible(self.needs(app, width, apart).is_some_and(|needed| needed <= rows));
        let above = self.above_keys(app, width, apart).into_iter().map(|row| {
            let clicks = Line::clickable(row.clicks().collect());
            (row.spans, clicks)
        });
        line.under(app, above.collect(), &KEYS, width)
    }

    /// The rows [`Self::draw`] takes in a dialog `width` wide. None where a button does not fit one.
    pub fn rows(&self, app: &App, width: usize) -> Option<usize> {
        self.needs(app, width, false)
    }

    /// In a dialog, whose keys stand clear of what is above them.
    pub fn draw(&self, app: &App, line: &KeysLine, width: usize, rows: usize) -> Vec<Span<'static>> {
        self.drawn(app, line, width, rows, false)
    }

    /// In a pane, whose keys lie against what is above them, which a button's fill would run into.
    pub fn draw_apart(&self, app: &App, line: &KeysLine, width: usize, rows: usize) -> Vec<Span<'static>> {
        self.drawn(app, line, width, rows, true)
    }

    /// Zero always backs out. Only Enter accepts the marked choice.
    pub fn key(&mut self, key: &KeyEvent) -> Option<usize> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        if key.matches("escape") {
            return Some(0);
        }
        if !self.visible.get() {
            return None;
        }
        if key.matches("enter") {
            return Some(self.at);
        }
        let last = self.labels().len() - 1;
        if key.matches("left") || key.matches("up") {
            self.at = self.at.saturating_sub(1);
        } else if key.matches("right") || key.matches("down") {
            self.at = (self.at + 1).min(last);
        } else if key.matches("home") {
            self.at = 0;
        } else if key.matches("end") {
            self.at = last;
        }
        None
    }
}
