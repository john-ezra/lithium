//! Choices drawn as buttons, the fill of the one Enter takes setting it apart from the rest. Which is marked, and what
//! a key or a click chooses, is the client library's [`lithium_client::confirm`], as every app chooses: local choices
//! start on the safe way out, and moving the mark and acting on it use different keys, including on terminals that
//! send a held key as a series of ordinary presses.

use crate::click::Click;
use crate::fit::columns;
use crate::keys::{key_named, press};
use crate::keys_line::{self, KeysLine, Line};
use crate::theme::{fill, mixed, painted};
use lithium_client::confirm::Choosing;
pub use lithium_client::confirm::KEYS;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::{App, Style, Text, Theme, Widget};
use opentui::style::Span;
use std::cell::Cell;
use std::ops::Range;

/// Either side of a button's label, within its fill, as the page's own button has.
const PADDING: usize = 1;

/// Between two buttons.
pub const GAP: usize = 2;

/// Before a dialog's buttons, as before its keys.
const MARGIN: usize = 1;

/// How far a button that Enter does not take is filled from what it lies on toward the text there.
const FILL: f32 = 0.24;

/// How far the button of a value in force is filled from what it lies on toward the fill of the one Enter takes.
const IN_FORCE: f32 = 0.5;

#[derive(Clone, Debug)]
pub struct Confirm {
    labels: [&'static str; 3],
    choosing: Choosing,
    visible: Cell<bool>,
}

/// The colors of buttons, the one Enter takes filled as the page's own button is. Where the buttons are a setting's
/// values, the one `in_force` is filled half as strongly, so that it tells from the rest and from the one marked.
pub struct Fills {
    pub marked: Style,
    pub in_force: Style,
    pub other: Style,
}

impl Fills {
    pub fn of(theme: &Theme) -> Self {
        let (ground, text, fill) = (painted(theme).background, theme.foreground, fill());
        Self {
            marked: Style::new().fg(fill.ink).bg(fill.ground),
            in_force: Style::new().fg(text).bg(mixed(ground, fill.ground, IN_FORCE)),
            other: Style::new().fg(text).bg(mixed(ground, text, FILL)),
        }
    }
}

/// A button's label within its fill.
pub fn label(label: &str) -> String {
    format!("{:PADDING$}{label}{:PADDING$}", "", "")
}

/// The columns a button of the label takes.
pub fn wide(app: &App, of: &str) -> usize {
    columns(app, &label(of))
}

/// The columns a row of buttons of the labels takes, from the first's fill to the last's.
pub fn row_wide<'a>(app: &App, labels: impl IntoIterator<Item = &'a str>) -> usize {
    let wide: Vec<usize> = labels.into_iter().map(|label| wide(app, label)).collect();
    wide.iter().sum::<usize>() + GAP * wide.len().saturating_sub(1)
}

/// A button of the label in the fill, for a row that lays its own buttons out.
pub fn button(app: &App, of: &str, fill: Style) -> Text {
    let button = Text::new(app, "").wrap(WrapMode::None).shrink(0.0);
    button.set_text(vec![Span::styled(label(of), fill)]);
    button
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
        let (button, wide) = (self::label(label), wide(app, label));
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

impl Confirm {
    pub fn new(cancel: &'static str, action: &'static str) -> Self {
        Self { labels: [cancel, action, ""], choosing: Choosing::new(2), visible: Cell::new(false) }
    }

    pub fn also(mut self, action: &'static str) -> Self {
        self.labels[2] = action;
        self.choosing = Choosing::new(3);
        self
    }

    pub fn reset(&mut self) {
        self.choosing.reset();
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
        let key = match index.cmp(&self.choosing.at()) {
            std::cmp::Ordering::Equal => "enter",
            std::cmp::Ordering::Less if index == 0 => "home",
            std::cmp::Ordering::Greater if index == 2 => "end",
            std::cmp::Ordering::Less => "left",
            std::cmp::Ordering::Greater => "right",
        };
        key_named(key).expect("the keys that move the mark are keys")
    }

    fn above_keys(&self, app: &App, width: usize, apart: bool) -> Vec<Row> {
        buttons(app, self.labels().iter().copied(), Some(self.choosing.at()), width, MARGIN, apart)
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
        self.choosing.key(&press(key), self.visible.get())
    }
}
