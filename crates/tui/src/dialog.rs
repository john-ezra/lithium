//! A dialog's panel is as tall as what it holds, so that it grows downward as rows come rather than moving about. A
//! view draws in the [`Room`] the layer gives it, which holds its header, its rows, and its keys; the panel's own space
//! around them is the layer's. A popup has no keys of its own: what it belongs to keeps the keyboard.

use crate::click::{Click, Clicks, PointerAction, RowClick};
use crate::conversation::ARM_AFTER;
use crate::fit::{columns, cut_end, one_line, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::{self, KeysLine};
use crate::picture;
use crate::theme::{self, Themed};
use crate::window::Window;
use lithium_client::data::{ItemId, ThreadId};
use opentui::input::{KeyCode, KeyEvent, KeyEventKind, Modifiers};
use opentui::layout::Length;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::{Color, Span};
use std::cell::Cell;
use std::ops::Range;
use std::rc::{Rc, Weak};

pub const VIEW: u16 = 80;
pub const QUESTION: u16 = 60;

/// Kept from each edge of a terminal narrower than the panel.
const MARGIN: u16 = 2;

/// The row chosen is filled into them.
const SIDES: u16 = 2;

/// One above and one below the view, the gap under its header, and the gap over its keys.
const SPACING: u16 = 4;

const CLEAR: u16 = 1;

/// A form such as a commit's review fills it. On a terminal too short to give it them a quarter of the way down, the
/// panel rises toward the top.
const LEAST: u16 = 20;

/// Whoever shows it fills it with [`fill`].
pub fn panel(app: &App) -> View {
    View::new(app).column().padding_y(1)
}

pub fn fill(theme: &Theme, panel: &View) {
    panel.bg(theme.surface);
}

pub fn popup(app: &App) -> View {
    panel(app).absolute().z_index(1).visible(false)
}

pub struct Layer {
    pub view: View,
    panel: View,
    room: Room,
    width: u16,
    /// Whether its panel is the whole screen, which leaves nothing of the page to dim.
    fills: Cell<bool>,
    dims: Cell<bool>,
}

impl Layer {
    pub fn new(app: &App, clicks: &Clicks, width: u16) -> Self {
        let panel = panel(app).padding_x(SIDES);
        let view = View::new(app)
            .absolute()
            .position(Edge::Top, 0)
            .position(Edge::Left, 0)
            .size(Length::percent(100.0), Length::percent(100.0))
            .z_index(1)
            .bg(theme::SCRIM)
            .column()
            .align_items(Align::Center)
            .child(&panel)
            .visible(false);
        // What the dialog dims is no longer what the user works on, so a click there puts the dialog away, as escape
        // does.
        clicks.around(&view, &panel, put_away());
        Self { view, panel, room: Room::default(), width, fills: Cell::new(false), dims: Cell::new(false) }
    }

    /// Shown, it dims the page, which the pictures there are told as [`picture::dim`] says.
    pub fn show(&self, shown: bool) {
        self.view.visible(shown);
        let dims = shown && !self.fills.get();
        if self.dims.replace(dims) != dims {
            picture::dim(dims);
        }
    }

    pub fn room(&self) -> &Room {
        &self.room
    }

    pub fn add(&self, dialog: &View) {
        self.panel.add(dialog);
    }

    /// Fills the panel here so that its fill is in the theme in force, since it is fitted each time the screen is drawn
    /// again. Where the dialog `fills`, its panel is the whole screen, with no space of its own around the view.
    pub fn fit(&self, app: &App, width: u16, height: u16, fills: bool) {
        fill(&app.theme(), &self.panel);
        self.fills.set(fills);
        if fills {
            self.panel.size(width, height).padding_x(0).padding_y(0);
            self.view.padding_edge(Edge::Top, 0);
            self.room.set(width, height);
            return;
        }
        let panel = self.width.min(width.saturating_sub(2 * MARGIN));
        let top = (height / 4).min(height.saturating_sub(LEAST + SPACING + CLEAR)).max(CLEAR);
        self.panel.size(panel, Length::Auto).padding_x(SIDES).padding_y(1);
        self.view.padding_edge(Edge::Top, top);
        self.room.set(panel.saturating_sub(2 * SIDES), height.saturating_sub(top + SPACING + CLEAR));
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        self.show(false);
    }
}

fn put_away() -> Click {
    Click::Key(KeyEvent::new(KeyCode::Escape, Modifiers::NONE))
}

/// A popup held beside what it belongs to, which it leaves in sight, undimmed. A click off it still puts it away, as
/// escape does, so that nothing under it is acted on while it shows.
pub struct AnchoredPopup {
    pub view: View,
    pub panel: View,
}

impl AnchoredPopup {
    pub fn new(app: &App, clicks: &Clicks) -> Self {
        let panel = panel(app).absolute();
        let view = View::new(app)
            .absolute()
            .position(Edge::Top, 0)
            .position(Edge::Left, 0)
            .size(Length::percent(100.0), Length::percent(100.0))
            .z_index(1)
            .child(&panel)
            .visible(false);
        clicks.around(&view, &panel, put_away());
        Self { view, panel }
    }

    /// From the screen's top left.
    pub fn place(&self, x: u16, y: u16, width: u16, height: u16) {
        self.panel.position(Edge::Left, x).position(Edge::Top, y).size(width, height);
    }
}

/// It shows once it is made visible, and only in a [`Layer`].
pub fn content(app: &App, title: &Text, aside: Option<&Text>, body: &View, keys: &Text) -> View {
    let header = View::new(app)
        .row()
        .justify(Justify::SpaceBetween)
        .padding_x(1)
        .margin_edge(Edge::Bottom, 1)
        .child(&title.bold());
    if let Some(aside) = aside {
        header.add(aside);
    }
    let keys = keys.margin_edge(Edge::Top, 1);
    View::new(app).column().child(&header).child(body).child(&keys).visible(false)
}

pub fn apply_theme(app: &App, title: &Text, aside: Option<&Text>, keys: &Text) {
    let theme = app.theme();
    title.fg(theme.foreground);
    for quiet in aside.into_iter().chain([keys]) {
        quiet.fg(theme.muted);
    }
}

/// True once [`ARM_AFTER`] has passed, for a question whose answer acts only after it has shown that long.
pub fn armed_after(app: &App) -> Rc<Cell<bool>> {
    armed_after_then(app, |_| {})
}

/// Like [`armed_after`], running `on_arm` once armed while the cell is still alive.
pub fn armed_after_then(app: &App, mut on_arm: impl FnMut(&mut Cx<'_>) + 'static) -> Rc<Cell<bool>> {
    let armed = Rc::new(Cell::new(false));
    let weak: Weak<Cell<bool>> = Rc::downgrade(&armed);
    app.set_timeout(ARM_AFTER, move |cx| {
        if let Some(armed) = weak.upgrade() {
            armed.set(true);
            on_arm(cx);
        }
    });
    armed
}

/// Handles backspace, ctrl+u, and plain/shifted character input on an inline text buffer.
pub fn edit_line(typed: &mut String, key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Backspace => {
            typed.pop();
            true
        }
        _ if key.matches("ctrl+u") => {
            typed.clear();
            true
        }
        KeyCode::Char(char) if (key.modifiers.without_locks() & !Modifiers::SHIFT).is_empty() => {
            typed.push(char);
            true
        }
        _ => false,
    }
}

pub enum PickerKey<R> {
    Back,
    Moved,
    Chose(R),
    Passed,
}

/// Shared searchable single-column dialog picker (used for branches and projects).
pub struct SearchPicker<R: Clone + PartialEq + 'static> {
    pub view: View,
    title: Text,
    pub input: Input,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    pub cursor: Option<R>,
    pub window: Window<R>,
    room: Room,
}

impl<R: Clone + PartialEq + 'static> SearchPicker<R> {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks, placeholder: &str) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let input = Input::new(app).placeholder(placeholder).grow(1.0);
        let typing = View::new(app).row().padding_x(1).child(&input);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&typing).child(&rows);
        let view = content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self { view, title, input, rows, keys, named, cursor: None, window, room: room.clone() }
    }

    pub fn show(&mut self, cursor: Option<R>) {
        self.cursor = cursor;
        self.input.set_value("");
        self.window.to_first();
        self.view.visible(true);
        self.input.focus();
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    pub fn typed(&mut self) {
        self.cursor = None;
        self.window.to_first();
    }

    pub fn point(&mut self, row: RowClick) -> Option<PointerAction> {
        self.cursor = Some(self.window.pointed(row)?);
        Some(PointerAction::enter())
    }

    pub fn at(&self, rows: &[R]) -> Option<usize> {
        let on = self.cursor.as_ref().and_then(|cursor| rows.iter().position(|row| row == cursor));
        on.or((!rows.is_empty()).then_some(0))
    }

    pub fn navigate(&mut self, key: &KeyEvent, rows: &[R], back: bool) -> PickerKey<R> {
        let at = self.at(rows);
        match () {
            () if key.matches("escape") || back => PickerKey::Back,
            () if key.matches("up") => {
                self.cursor = at.map_or(rows.first(), |at| rows.get(at.saturating_sub(1))).cloned();
                PickerKey::Moved
            }
            () if key.matches("down") => {
                self.cursor = rows.get(at.map_or(0, |at| (at + 1).min(rows.len().saturating_sub(1)))).cloned();
                PickerKey::Moved
            }
            () if key.matches("enter") => match at {
                Some(at) => PickerKey::Chose(rows[at].clone()),
                None => PickerKey::Moved,
            },
            () => PickerKey::Passed,
        }
    }

    pub fn draw(
        &mut self,
        app: &App,
        title: &str,
        hints: &[Hint],
        rows: &[R],
        said: Option<(&str, Color)>,
        render: impl Fn(&R, usize) -> Option<(String, String)>,
    ) {
        let theme = app.theme();
        apply_theme(app, &self.title, None, &self.keys);
        self.input.in_theme(&theme);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.title.set_text(cut_end(app, title, inside));
        self.keys.set_text(self.named.row(app, hints.to_vec(), usize::from(width)));
        let at = self.at(rows);
        self.cursor = at.map(|at| rows[at].clone());
        self.rows.clear();
        // A blank row apart from the row typed in.
        self.rows.add(&View::new(app).height(1));
        if let Some((said, color)) = said {
            let said = Text::new(app, cut_end(app, &one_line(app, said), inside)).fg(color).padding_x(1);
            self.rows.add(&said.wrap(WrapMode::None));
            if rows.is_empty() {
                return;
            }
        }
        // The row typed in, the blank row apart from it, and the keys.
        let room = usize::from(height).saturating_sub(2 + self.named.rows());
        let shown = self.window.show(rows.len(), room, at.map(|at| (rows[at].clone(), at..at + 1)));
        for row in &rows[shown] {
            let Some((name, badge)) = render(row, inside) else { continue };
            let on_cursor = Some(row) == self.cursor.as_ref();
            let view = View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).overflow(Overflow::Hidden);
            if on_cursor {
                view.bg(theme.highlight_bg);
            }
            let mark = if on_cursor { "› " } else { "  " };
            let beside = if badge.is_empty() { 0 } else { columns(app, &badge) + 2 };
            let name = cut_end(app, &name, inside.saturating_sub(columns(app, mark) + beside));
            view.add(&Text::new(app, format!("{mark}{name}")).wrap(WrapMode::None));
            if !badge.is_empty() {
                view.add(&Text::new(app, badge).fg(theme.muted).shrink(0.0).wrap(WrapMode::None));
            }
            self.window.row(&view, row.clone());
            self.rows.add(&view);
        }
    }
}

/// Shared thread-item picker dialog (used for Fork and Rewind).
pub struct ItemPicker {
    pub view: View,
    title: Text,
    said: Text,
    rows: View,
    pub keys: Text,
    pub named: KeysLine,
    pub thread: Option<ThreadId>,
    pub items: Vec<(ItemId, String)>,
    pub cursor: usize,
    window: Window<usize>,
    pub room: Room,
}

impl ItemPicker {
    pub fn new(app: &App, title: &str, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, title).wrap(WrapMode::None);
        let said = Text::new(app, "").padding_x(1).wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden).padding_edge(Edge::Top, 1);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = content(app, &title, None, &View::new(app).column().child(&said).child(&rows), &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            said,
            rows,
            keys,
            named,
            thread: None,
            items: Vec::new(),
            cursor: 0,
            window,
            room: room.clone(),
        }
    }

    pub fn show(&mut self, thread: ThreadId, items: Vec<(ItemId, String)>) {
        self.thread = Some(thread);
        self.items = items;
        self.cursor = self.items.len().saturating_sub(1);
        self.view.visible(true);
    }

    pub fn point(&mut self, row: RowClick) -> Option<PointerAction> {
        self.cursor = self.window.pointed(row)?;
        Some(PointerAction::Marked)
    }

    /// Handles up/down movement; returns `None` if the key is not navigation, `Some(moved)` otherwise.
    pub fn move_cursor(&mut self, key: &KeyEvent) -> Option<bool> {
        let last = self.items.len().saturating_sub(1);
        let moved = match () {
            () if key.matches("up") => self.cursor.saturating_sub(1),
            () if key.matches("down") => (self.cursor + 1).min(last),
            () => return None,
        };
        let changed = moved != self.cursor;
        self.cursor = moved;
        Some(changed)
    }

    pub fn is_repeat(key: &KeyEvent) -> bool {
        key.kind == KeyEventKind::Repeat
    }

    pub fn keys_line(&self, app: &App, hints: &[Hint]) -> Vec<Span<'static>> {
        self.named.asked(app, hints, usize::from(self.room.width()))
    }

    pub fn draw(
        &mut self,
        app: &App,
        said_text: &str,
        reserved_hints: &[Hint],
        on_window: impl FnOnce(&mut Self, Range<usize>, (u16, u16)) -> Vec<Span<'static>>,
    ) {
        let theme = app.theme();
        apply_theme(app, &self.title, None, &self.keys);
        self.said.fg(theme.muted);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let said = wrapped(app, said_text, inside);
        let keys = keys_line::lines(app, reserved_hints, usize::from(width), usize::MAX).len();
        let room = usize::from(height).saturating_sub(2 + keys + said.len());
        let shown = self.window.show_with(self.items.len(), room, self.cursor);
        let keys_spans = on_window(self, shown.clone(), (width, height));
        self.said.set_text(said.join("\n")).height(u16::try_from(said.len()).unwrap_or(u16::MAX));
        self.keys.set_text(keys_spans);
        self.rows.clear();
        for (at, (_, text)) in self.items.iter().enumerate().skip(shown.start).take(shown.len()) {
            let chosen = at == self.cursor;
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            self.window.row(&view, at);
            if chosen {
                view.bg(theme.highlight_bg);
            }
            let line = format!("{}{}", if chosen { "› " } else { "  " }, one_line(app, text));
            view.add(&Text::new(app, cut_end(app, &line, inside)).wrap(WrapMode::None));
            self.rows.add(&view);
        }
    }
}
