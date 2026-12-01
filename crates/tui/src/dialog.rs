//! What shows over the page as a dialog, as opencode's settings and pickers do: the screen behind it dimmed, and in
//! front of it a panel that holds one view at a time, with the view's header, what it holds, and its keys.
//!
//! The panel is [`WIDTH`] columns where the terminal has them, a quarter of the way down where that leaves it
//! [`LEAST`] rows, and as tall as what it holds, so that it grows downward as rows come rather than moving about. A
//! view draws in the [`Room`] the layer gives it, which holds its header, its rows, and its keys: the panel's own
//! space around them is the layer's.

use crate::click::{Click, Clicks};
use crate::frame::Room;
use crate::theme;
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::layout::Length;
use opentui::prelude::*;

/// The columns of the panel, where the terminal has them.
const WIDTH: u16 = 80;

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

/// The layer over the whole screen that the dialogs show in, one at a time.
pub struct Layer {
    pub view: View,
    panel: View,
    room: Room,
}

impl Layer {
    pub fn new(app: &App, clicks: &Clicks) -> Self {
        let panel = View::new(app).column().bg(app.theme().surface).padding_x(SIDES).padding_y(1);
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
        Self { view, panel, room: Room::default() }
    }

    /// The room every dialog draws in.
    pub fn room(&self) -> &Room {
        &self.room
    }

    /// Holds `dialog`, the view a dialog's [`content`] makes, which shows in the panel while it is visible.
    pub fn add(&self, dialog: &View) {
        self.panel.add(dialog);
    }

    /// Fits the panel to a terminal `width` columns by `height` rows, and gives the room to the dialogs.
    pub fn fit(&self, width: u16, height: u16) {
        let panel = WIDTH.min(width.saturating_sub(2 * MARGIN));
        let top = (height / 4).min(height.saturating_sub(LEAST + SPACING + CLEAR)).max(CLEAR);
        self.panel.width(panel);
        self.view.padding_edge(Edge::Top, top);
        self.room.set(panel.saturating_sub(2 * SIDES), height.saturating_sub(top + SPACING + CLEAR));
    }
}

/// What a dialog shows: a header of `title`, bold, with `aside` at its end, quiet, and a gap under it; what it holds,
/// `body`; and with a gap over them, its `keys`. It shows once it is made visible, and only in a [`Layer`].
pub fn content(app: &App, title: &Text, aside: Option<&Text>, body: &View, keys: &Text) -> View {
    let theme = app.theme();
    let header = View::new(app)
        .row()
        .justify(Justify::SpaceBetween)
        .padding_x(1)
        .margin_edge(Edge::Bottom, 1)
        .child(&title.fg(theme.foreground).bold());
    if let Some(aside) = aside {
        header.add(&aside.fg(theme.muted));
    }
    let keys = keys.margin_edge(Edge::Top, 1);
    View::new(app).column().child(&header).child(body).child(&keys).visible(false)
}
