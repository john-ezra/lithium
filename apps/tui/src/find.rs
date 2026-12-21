use crate::dialog;
use crate::fit::columns;
use crate::frame::Room;
use crate::theme::{BAR, RIGHT, Themed, in_room, mixed};
use lithium_client::find::{ASKS, QUERY_MOST, Typing, count};
pub use lithium_client::find::{PAUSE, hints, occurrences, sought};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::{Span, Style};
use std::borrow::Cow;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

const WIDTH: u16 = 40;

const SIDES: u16 = 2;

/// Its line and a row clear above and below it. They are find's own, above the conversation rather than floating over
/// it as T3 Code's bar does, so that no match is ever under the panel.
pub const ROWS: u16 = 3;

const FOUND: f32 = 0.3;

#[derive(Clone, Copy)]
pub struct FindStyles {
    pub found: Style,
    pub active: Style,
}

impl FindStyles {
    pub fn new(theme: &Theme) -> Self {
        Self {
            found: Style::new().fg(theme.foreground).bg(mixed(theme.background, theme.warning, FOUND)),
            active: Style::new().fg(crate::theme::painted(theme).background).bg(theme.warning),
        }
    }
}

/// `ranges` are byte ranges of the pieces' texts read together; the range numbered `active` is marked more strongly.
pub fn marked<P: Clone>(
    pieces: Vec<P>,
    span: impl Fn(&mut P) -> &mut Span<'static>,
    ranges: &[Range<usize>],
    active: Option<usize>,
    look: &FindStyles,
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

/// `due` acts on a change only if it is the last, once typing has paused for `pause`.
pub fn after_pause<T: 'static>(
    owner: &Rc<RefCell<T>>,
    pause: Duration,
    typed: impl Fn(&mut T, &App) -> u64 + 'static,
    due: fn(&mut T, &App, u64),
) -> impl FnMut(&mut Cx<'_>) + 'static {
    let owner = Rc::downgrade(owner);
    move |cx| {
        let Some(held) = owner.upgrade() else { return };
        let Ok(mut held) = held.try_borrow_mut() else { return };
        let change = typed(&mut held, cx.app());
        let owner = owner.clone();
        cx.app().set_timeout(pause, move |cx| {
            if let Some(owner) = owner.upgrade() {
                due(&mut owner.borrow_mut(), cx.app(), change);
            }
        });
    }
}

pub struct FindLine {
    pub view: View,
    panel: View,
    says: Text,
    input: Input,
    count: Text,
    typing: Typing,
    room: Room,
}

impl FindLine {
    pub fn new(app: &App, room: &Room) -> Self {
        let says = Text::new(app, "Find ").shrink(0.0).wrap(WrapMode::None);
        let input = Input::new(app).placeholder(ASKS).max_length(QUERY_MOST).grow(1.0);
        let count = Text::new(app, "").shrink(0.0).wrap(WrapMode::None);
        let line = View::new(app).row().overflow(Overflow::Hidden).child(&says).child(&input).child(&count);
        let panel = dialog::panel(app).padding_x(SIDES).child(&line);
        // Its right edge lines up with the message box's.
        let view = View::new(app).row().justify(Justify::End).padding_edge(Edge::Right, RIGHT).child(&panel);
        view.visible(false);
        Self { view, panel, says, input, count, typing: Typing::default(), room: room.clone() }
    }

    pub fn is_open(&self) -> bool {
        self.typing.is_open()
    }

    pub fn open(&mut self, query: Option<&str>) {
        if let Some(query) = query {
            self.input.set_value(query);
        }
        self.typing.open();
        self.view.visible(true);
        self.input.focus();
    }

    pub fn close(&mut self) {
        self.typing.close();
        self.input.set_value("");
        self.count.set_text("");
        self.view.visible(false);
    }

    pub fn focus(&self) {
        if self.typing.is_open() && !self.input.is_focused() {
            self.input.focus();
        }
    }

    pub fn query(&self) -> String {
        self.input.value()
    }

    /// Numbers a change typed.
    pub fn changed(&mut self) -> u64 {
        self.typing.changed()
    }

    /// Whether find is open and has yet to look for the change numbered `typed`, the latest.
    pub fn due(&self, typed: u64) -> bool {
        self.typing.due(typed)
    }

    /// Whether find has looked for what was last typed.
    pub fn looked(&self) -> bool {
        self.typing.looked()
    }

    /// Find has looked for what was last typed.
    pub fn ran(&mut self) {
        self.typing.ran();
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    /// Numbered from one.
    pub fn show_count(&self, app: &App, found: Option<(usize, usize)>) {
        let theme = in_room(app.theme(), &self.room);
        let (said, color) = match count(found) {
            None => (String::new(), theme.muted),
            Some((said, none)) => (format!(" {said}"), if none { theme.error } else { theme.muted }),
        };
        let room = usize::from(self.width().saturating_sub(2 * SIDES));
        // The input keeps a column at least.
        self.count.visible(columns(app, "Find ") + columns(app, &said) < room).fg(color).set_text(said);
    }

    fn width(&self) -> u16 {
        WIDTH.min(self.room.width().saturating_sub(BAR + RIGHT))
    }

    /// Given fewer than [`ROWS`], it keeps its line and gives up the rows clear around it.
    pub fn lay_out(&self, app: &App, rows: u16) {
        let theme = in_room(app.theme(), &self.room);
        dialog::fill(&theme, &self.panel);
        self.says.fg(theme.muted);
        self.input.in_theme(&theme);
        self.panel.width(self.width()).padding_y(u16::from(rows >= ROWS));
        self.view.height(rows).visible(self.typing.is_open() && rows > 0);
    }
}
