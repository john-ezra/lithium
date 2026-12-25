//! A dialog draws its header, rows and keys in the [`Room`] the layer gives it. The layer leaves space around them.
//! A popup leaves the keyboard with the view that opened it.

use crate::click::{Click, Clicks};
use crate::frame::Room;
use crate::picture;
use crate::theme;
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::layout::Length;
use opentui::prelude::*;
use std::cell::Cell;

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// Keep the top steady as more rows arrive.
    Top,
    Center,
    FullScreen,
    /// A stable frame for related views. The navigation uses the reserved columns on the left.
    Fixed {
        width: u16,
        height: u16,
        left: u16,
    },
}

pub struct Layer {
    pub view: View,
    panel: View,
    room: Room,
    width: Cell<u16>,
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
        Self {
            view,
            panel,
            room: Room::default(),
            width: Cell::new(width),
            fills: Cell::new(false),
            dims: Cell::new(false),
        }
    }

    /// The widest its panel is from the next [`Layer::fit`], for one sized to what it shows.
    pub fn set_width(&self, width: u16) {
        self.width.set(width);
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

    pub fn fit(&self, app: &App, width: u16, height: u16, placement: Placement) {
        let theme = app.theme();
        let top = (height / 4).min(height.saturating_sub(LEAST + SPACING + CLEAR)).max(CLEAR);
        let (above, justify) = match placement {
            Placement::Top => (top, Justify::Start),
            Placement::Center | Placement::Fixed { .. } => (0, Justify::Center),
            Placement::FullScreen => (0, Justify::Start),
        };
        self.view.bg(theme.background.with_alpha(theme::SCRIM_ALPHA)).padding_edge(Edge::Top, above).justify(justify);
        fill(&theme, &self.panel);
        let fills = placement == Placement::FullScreen;
        self.fills.set(fills);
        let sides = if fills { 0 } else { SIDES };
        let left = if let Placement::Fixed { left, .. } = placement { left } else { 0 };
        // A physical edge overrides horizontal padding even after the next dialog opens.
        self.panel.padding_edge(Edge::Left, sides + left).padding_edge(Edge::Right, sides).padding_y(u16::from(!fills));
        if fills {
            self.panel.size(width, height);
            self.room.set(width, height);
            return;
        }
        if let Placement::Fixed { width, height, left } = placement {
            self.panel.size(width, height);
            self.room.set(width.saturating_sub(2 * SIDES + left), height.saturating_sub(SPACING));
            return;
        }
        let panel = self.width.get().min(width.saturating_sub(2 * MARGIN));
        self.panel.size(panel, Length::Auto);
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
    let footer = View::new(app).margin_edge(Edge::Top, Length::Auto).child(&keys);
    View::new(app).column().grow(1.0).basis(Length::Auto).child(&header).child(body).child(&footer).visible(false)
}

pub fn apply_theme(app: &App, title: &Text, aside: Option<&Text>, keys: &Text) {
    let theme = app.theme();
    title.fg(theme.foreground);
    for quiet in aside.into_iter().chain([keys]) {
        quiet.fg(theme.muted);
    }
}
