//! A dialog's panel is as tall as what it holds, so that it grows downward as rows come rather than moving about. A
//! view draws in the [`Room`] the layer gives it, which holds its header, its rows, and its keys; the panel's own space
//! around them is the layer's. A popup has no keys of its own: what it belongs to keeps the keyboard.

use crate::click::{Click, Clicks};
use crate::conversation::ARM_AFTER;
use crate::frame::Room;
use crate::picture;
use crate::theme;
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::layout::Length;
use opentui::prelude::*;
use std::cell::Cell;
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
        let theme = app.theme();
        self.view.bg(theme.background.with_alpha(theme::SCRIM_ALPHA));
        fill(&theme, &self.panel);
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
    let armed = Rc::new(Cell::new(false));
    let weak: Weak<Cell<bool>> = Rc::downgrade(&armed);
    app.set_timeout(ARM_AFTER, move |_| {
        if let Some(armed) = weak.upgrade() {
            armed.set(true);
        }
    });
    armed
}
