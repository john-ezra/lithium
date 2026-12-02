//! What shows over the page: a dialog, as opencode's settings and pickers show, or a popup, as its autocomplete sits
//! on its prompt. Both are the same [`panel`], filled a step off the page.
//!
//! A dialog dims the screen behind it and holds one view at a time, with the view's header, what it holds, and its
//! keys, which have the keyboard while it shows. Its panel is [`VIEW`] columns where the terminal has them, or
//! [`QUESTION`] for one that asks the user something, a quarter of the way down where that leaves it [`LEAST`] rows,
//! and as tall as what it holds, so that it grows downward as rows come rather than moving about. A view draws in the
//! [`Room`] the layer gives it, which holds its header, its rows, and its keys: the panel's own space around them is
//! the layer's.
//!
//! A popup dims nothing and has no keys of its own: it floats over the page against what it belongs to, which keeps
//! the keyboard, as the menu of commands and files sits on the message box.

use crate::click::{Click, Clicks};
use crate::frame::Room;
use crate::theme;
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::layout::Length;
use opentui::prelude::*;

/// The columns of a dialog's panel, where the terminal has them: one that holds a view, and one that asks a question,
/// which is narrower, as T3 Code's dialog that confirms is narrower than its palette.
pub const VIEW: u16 = 80;
pub const QUESTION: u16 = 60;

/// The columns the panel keeps from each edge of a terminal narrower than it and those.
const MARGIN: u16 = 2;

/// The columns between the panel's sides and what it holds, which the row chosen is filled into.
const SIDES: u16 = 2;

/// The rows of the panel that hold nothing of the view's: one above and one below it, the gap under its header, and
/// the gap over its keys.
const SPACING: u16 = 4;

/// The rows the panel keeps clear above it and under it.
const CLEAR: u16 = 1;

/// The rows a dialog has at least, where the terminal has them, which a form such as a commit's review fills: on a
/// terminal too short to give it them a quarter of the way down, the panel rises toward the top.
const LEAST: u16 = 20;

/// What a dialog and a popup show in, and find: a fill a step off the page, which whoever shows it gives with
/// [`fill`], with a row clear above and below what it holds.
pub fn panel(app: &App) -> View {
    View::new(app).column().padding_y(1)
}

/// Fills `panel` a step off the page, in the theme in force.
pub fn fill(app: &App, panel: &View) {
    panel.bg(app.theme().surface);
}

/// A popup's [`panel`], hidden, which floats over the page, above what it covers, where whoever holds it places it
/// by its edges.
pub fn popup(app: &App) -> View {
    panel(app).absolute().z_index(1).visible(false)
}

/// The layer over the whole screen that dialogs show in, one at a time, in a panel `width` columns wide where the
/// terminal has them.
pub struct Layer {
    pub view: View,
    panel: View,
    room: Room,
    width: u16,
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
        // What the dialog dims is no longer what the user works on, and a click there puts the dialog away, as escape
        // does.
        clicks.around(&view, &panel, Click::Key(KeyEvent::new(KeyCode::Escape, Modifiers::NONE)));
        Self { view, panel, room: Room::default(), width }
    }

    /// The room every dialog draws in.
    pub fn room(&self) -> &Room {
        &self.room
    }

    /// Holds `dialog`, the view a dialog's [`content`] makes, which shows in the panel while it is visible.
    pub fn add(&self, dialog: &View) {
        self.panel.add(dialog);
    }

    /// Fits the panel to a terminal `width` columns by `height` rows, and gives the room to the dialogs; and fills it,
    /// as it is fitted each time the screen is drawn again.
    pub fn fit(&self, app: &App, width: u16, height: u16) {
        fill(app, &self.panel);
        let panel = self.width.min(width.saturating_sub(2 * MARGIN));
        let top = (height / 4).min(height.saturating_sub(LEAST + SPACING + CLEAR)).max(CLEAR);
        self.panel.width(panel);
        self.view.padding_edge(Edge::Top, top);
        self.room.set(panel.saturating_sub(2 * SIDES), height.saturating_sub(top + SPACING + CLEAR));
    }
}

/// What a dialog shows: a header of `title`, bold, with `aside` at its end, and a gap under it; what it holds,
/// `body`; and with a gap over them, its `keys`, each colored as [`dress`] colors them. It shows once it is made
/// visible, and only in a [`Layer`].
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

/// Colors a dialog's header and keys, as its [`content`] lays them out, in the theme in force: the title as text, and
/// the aside and the keys quiet.
pub fn dress(app: &App, title: &Text, aside: Option<&Text>, keys: &Text) {
    let theme = app.theme();
    title.fg(theme.foreground);
    for quiet in aside.into_iter().chain([keys]) {
        quiet.fg(theme.muted);
    }
}
