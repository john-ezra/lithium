//! Find in the thread shown, as T3 Code's find bar finds: ctrl+f opens a line in a panel at the top of the page, at
//! its right, as T3 Code's sits at its thread's top right, and what is typed there is found in the conversation as it
//! reads, its case ignored, in the user's messages and the agent's finished replies; enter steps
//! to the next match and shift+enter to the one before, round from the last to the first, and escape closes the line.
//! Each match is marked, the one stepped to more strongly, and the conversation scrolls to bring that one to the
//! middle of its rows.

use crate::dialog;
use crate::fit::columns;
use crate::frame::Room;
use crate::theme::{BAR, RIGHT, Themed};
use lithium_protocol::folded;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::{Span, Style};
use std::borrow::Cow;
use std::ops::Range;
use std::time::Duration;

/// The most characters the line takes, as T3 Code's find does.
const QUERY_MOST: usize = 200;

/// How long typing pauses before what was typed is looked for, as T3 Code waits.
pub const PAUSE: Duration = Duration::from_millis(100);

/// The columns of the panel, where the page has them, about as wide as T3 Code's bar is beside its thread.
const WIDTH: u16 = 40;

/// The columns between the panel's sides and its line.
const SIDES: u16 = 2;

/// The rows find takes of the page, where it has them: its line, and a row clear above and below it. They are its
/// own, above the conversation rather than over it, so that no match is ever under the panel, where T3 Code's bar,
/// floating over its thread, scrolls a match clear of it.
pub const ROWS: u16 = 3;

/// How a match is marked, and how the one stepped to is.
#[derive(Clone, Copy)]
pub struct Look {
    pub found: Style,
    pub active: Style,
}

impl Look {
    pub fn new(theme: &Theme) -> Self {
        Self {
            found: Style::new().fg(theme.foreground).bg(theme.warning.darken(0.55)),
            active: Style::new().fg(crate::theme::painted(theme).background).bg(theme.warning),
        }
    }
}

/// `query`, as what is typed is looked for: without the white space around it, folded.
pub fn sought(query: &str) -> Vec<char> {
    query.trim().chars().map(folded).collect()
}

/// Where `sought` is in `text`, as byte ranges of it, from its start and never overlapping, as each character of it
/// folds.
pub fn occurrences(text: &str, sought: &[char]) -> Vec<Range<usize>> {
    if sought.is_empty() {
        return Vec::new();
    }
    let characters: Vec<(usize, char)> = text.char_indices().map(|(at, character)| (at, folded(character))).collect();
    let end_of = |index: usize| characters.get(index).map_or(text.len(), |(at, _)| *at);
    let mut ranges = Vec::new();
    let mut index = 0;
    while index + sought.len() <= characters.len() {
        if characters[index..index + sought.len()].iter().map(|(_, character)| character).eq(sought.iter()) {
            ranges.push(characters[index].0..end_of(index + sought.len()));
            index += sought.len();
        } else {
            index += 1;
        }
    }
    ranges
}

/// `pieces`, whose texts, which `span` reaches, read on one after another, each cut where one of `ranges`, byte ranges
/// of those texts read together, starts or ends, and those inside a range marked as `look` says: the range numbered
/// `active` the more strongly.
pub fn marked<P: Clone>(
    pieces: Vec<P>,
    span: impl Fn(&mut P) -> &mut Span<'static>,
    ranges: &[Range<usize>],
    active: Option<usize>,
    look: &Look,
) -> Vec<P> {
    let mut marked = Vec::with_capacity(pieces.len() + ranges.len() * 2);
    let mut start = 0;
    for mut piece in pieces {
        let content = span(&mut piece).content.to_string();
        let end = start + content.len();
        let mut cuts = vec![start, end];
        for range in ranges.iter().filter(|range| range.start < end && range.end > start) {
            cuts.extend([range.start.max(start), range.end.min(end)]);
        }
        cuts.sort_unstable();
        cuts.dedup();
        for pair in cuts.windows(2) {
            let (from, to) = (pair[0], pair[1]);
            let mut part = piece.clone();
            let shown = span(&mut part);
            shown.content = Cow::Owned(content[from - start..to - start].to_owned());
            if let Some(at) = ranges.iter().position(|range| range.start <= from && to <= range.end) {
                let mark = if active == Some(at) { look.active } else { look.found };
                shown.style = shown.style.patch(mark);
            }
            marked.push(part);
        }
        start = end;
    }
    marked
}

/// The line find is typed in, with how many matches there are and which is stepped to, in its panel.
pub struct FindLine {
    pub view: View,
    panel: View,
    says: Text,
    input: Input,
    count: Text,
    open: bool,
    /// Where it draws.
    room: Room,
}

impl FindLine {
    /// A line not open, hidden.
    pub fn new(app: &App, room: &Room) -> Self {
        let says = Text::new(app, "Find ").shrink(0.0).wrap(WrapMode::None);
        let input = Input::new(app).placeholder("Find in thread").max_length(QUERY_MOST).grow(1.0);
        let count = Text::new(app, "").shrink(0.0).wrap(WrapMode::None);
        let line = View::new(app).row().overflow(Overflow::Hidden).child(&says).child(&input).child(&count);
        let panel = dialog::panel(app).padding_x(SIDES).child(&line);
        // Its right side is the message box's.
        let view = View::new(app).row().justify(Justify::End).padding_edge(Edge::Right, RIGHT).child(&panel);
        view.visible(false);
        Self { view, panel, says, input, count, open: false, room: room.clone() }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Opens the line, or, where it is open, gives it the keyboard again, holding `query` if one is given.
    pub fn open(&mut self, query: Option<&str>) {
        if let Some(query) = query {
            self.input.set_value(query);
        }
        self.open = true;
        self.view.visible(true);
        self.input.focus();
    }

    /// Closes the line, forgetting what was typed in it.
    pub fn close(&mut self) {
        self.open = false;
        self.input.set_value("");
        self.count.set_text("");
        self.view.visible(false);
    }

    /// Gives the line the keyboard, if it is open.
    pub fn focus(&self) {
        if self.open {
            self.input.focus();
        }
    }

    /// What is typed in the line.
    pub fn query(&self) -> String {
        self.input.value()
    }

    /// Has `typed` run whenever what is typed in the line changes.
    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    /// Says which match is stepped to of how many, numbered from one, as `found` has them: nothing while nothing is
    /// looked for, and in red where nothing matches.
    pub fn show_count(&self, app: &App, found: Option<(usize, usize)>) {
        let theme = app.theme();
        let (said, color) = match found {
            None => (String::new(), theme.muted),
            Some((_, 0)) => (" 0/0".to_owned(), theme.error),
            Some((at, total)) => (format!(" {}/{total}", at + 1), theme.muted),
        };
        self.count.fg(color).set_text(said);
    }

    /// Shows the line, while it is open, in `rows` rows, none hiding it, with its count where the line has room for
    /// it, in the theme in force. Given fewer than [`ROWS`], it keeps its line and gives up the rows clear around it.
    pub fn lay_out(&self, app: &App, rows: u16) {
        dialog::fill(app, &self.panel);
        self.says.fg(app.theme().muted);
        self.input.in_theme(&app.theme());
        let width = WIDTH.min(self.room.width().saturating_sub(BAR + RIGHT));
        let room = usize::from(width.saturating_sub(2 * SIDES));
        let count = self.count.text();
        // The input keeps a column at least.
        self.count.visible(columns(app, "Find ") + columns(app, &count) < room);
        self.panel.width(width).padding_y(u16::from(rows >= ROWS));
        self.view.height(rows).visible(self.open && rows > 0);
    }
}
