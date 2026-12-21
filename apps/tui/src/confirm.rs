//! Local choices start on the safe way out. Moving the mark and acting on it use different keys,
//! including on terminals that send a held key as a series of ordinary presses.
//!
//! Each choice is a button, and the fill of the one Enter takes sets it apart from the rest.

use crate::click::Click;
use crate::fit::columns;
use crate::keys::key_named;
use crate::keys_line::{self, KeysLine, Line};
use crate::theme::{mixed, painted};
use lithium_client::keys::Hint;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::prelude::{App, Style, Theme};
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

/// The colors of buttons, the one Enter takes filled as the page's own button is.
struct Fills {
    marked: Style,
    other: Style,
}

impl Fills {
    fn of(theme: &Theme) -> Self {
        let (ground, text) = (painted(theme).background, theme.foreground);
        Self {
            marked: Style::new().fg(ground).bg(theme.accent),
            other: Style::new().fg(text).bg(mixed(ground, text, FILL)),
        }
    }
}

/// Buttons side by side, or the clear row between two such rows.
#[derive(Default)]
pub struct Row {
    spans: Vec<Span<'static>>,
    columns: usize,
    buttons: Vec<(Range<usize>, usize)>,
}

impl Row {
    pub fn fits(&self, width: usize) -> bool {
        self.columns <= width
    }

    pub fn line(self, click: impl Fn(usize) -> Click) -> (Vec<Span<'static>>, Line) {
        let clicks = self.buttons.into_iter().map(|(columns, index)| (columns, click(index)));
        (self.spans, Line::clickable(clicks.collect()))
    }
}

/// A clear row separates the fills from the keys below and, in a pane, the details above.
pub fn buttons(
    app: &App,
    labels: impl IntoIterator<Item = &'static str>,
    selected: Option<usize>,
    width: usize,
    margin: usize,
    apart: bool,
) -> Vec<Row> {
    let fills = Fills::of(&app.theme());
    let mut rows = vec![Row::default()];
    if apart {
        rows.push(Row::default());
    }
    for (index, label) in labels.into_iter().enumerate() {
        let button = format!("{:PADDING$}{label}{:PADDING$}", "", "");
        let wide = columns(app, &button);
        if rows.last().is_some_and(|row| !row.buttons.is_empty() && row.columns + GAP + wide + margin > width) {
            rows.extend([Row::default(), Row::default()]);
        }
        let row = rows.last_mut().expect("a row was begun");
        let space = if row.buttons.is_empty() { margin } else { GAP };
        let from = row.columns + space;
        let fill = if selected == Some(index) { fills.marked } else { fills.other };
        row.spans.extend([Span::from(" ".repeat(space)), Span::styled(button, fill)]);
        row.buttons.push((from..from + wide, index));
        row.columns = from + wide;
    }
    rows.push(Row::default());
    rows
}

/// A review has no selection until the first move.
pub fn moved(key: &KeyEvent, at: Option<usize>, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    if key.matches("left") || key.matches("up") {
        Some(at.map_or(last, |at| at.saturating_sub(1)))
    } else if key.matches("right") || key.matches("down") {
        Some(at.map_or(0, |at| (at + 1).min(last)))
    } else if key.matches("home") {
        Some(0)
    } else if key.matches("end") {
        Some(last)
    } else {
        None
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

    fn above_keys(&self, app: &App, width: usize, apart: bool) -> Vec<Row> {
        buttons(app, self.labels().iter().copied(), Some(self.at), width, MARGIN, apart)
    }

    fn needs(&self, app: &App, width: usize, apart: bool) -> Option<usize> {
        let above = self.above_keys(app, width, apart);
        let whole = above.iter().all(|row| row.fits(width.saturating_sub(MARGIN)));
        whole.then(|| above.len() + keys_line::lines(app, &KEYS, width, usize::MAX).len())
    }

    fn drawn(&self, app: &App, line: &KeysLine, width: usize, rows: usize, apart: bool) -> Vec<Span<'static>> {
        self.visible(self.needs(app, width, apart).is_some_and(|needed| needed <= rows));
        let above =
            self.above_keys(app, width, apart).into_iter().map(|row| row.line(|index| Click::Key(self.click(index))));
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
        if let Some(at) = moved(key, Some(self.at), self.labels().len()) {
            self.at = at;
        }
        None
    }
}
