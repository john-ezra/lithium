//! The interface's look: its colors, the terminal's own background and three fills stepped from it toward its text,
//! and the columns its words keep to.
//!
//! What shows is on one of three levels. The page is the terminal's background, left unpainted. A panel is set off
//! from it: the columns beside the page, a popup, the user's own message. What is raised stands out of either: the
//! message box, an input, and, tinted with the accent, the row chosen. [`Theme`] names them `background`, `surface`,
//! `input_bg`, and `highlight_bg`.

use opentui::prelude::*;
use std::time::Duration;

/// How long the terminal is given to say its colors, which is as long as OpenTUI gives it.
const WAIT: Duration = Duration::from_millis(250);

/// How far a panel is from the page toward the text, a raised fill, a scrollbar's track, and a border.
const PANEL: f32 = 0.05;
const RAISED: f32 = 0.10;
const TRACK: f32 = 0.14;
const BORDER: f32 = 0.24;

/// How far the row chosen is from a raised fill toward the accent, and selected text from the page.
const CHOSEN: f32 = 0.22;
const SELECTED: f32 = 0.38;

/// What dims the screen behind a dialog: black, through which a little over half of each cell's color shows, on a
/// terminal of any color.
pub const SCRIM: Color = Color::rgba(0, 0, 0, 115);

/// The column the page's words begin in, and how many it leaves empty at its right: every row of it begins where
/// what a message says does, behind its line, and ends where the conversation does, before its scrollbar.
pub const LEFT: u16 = 4;
pub const RIGHT: u16 = 2;

/// The column of the line down the left of a [`block`].
pub const BAR: u16 = 1;

/// The columns a [`block`] across the page takes beside what it holds: the page's margins, its line, and the space
/// within it.
pub const BLOCK_SIDES: u16 = LEFT + RIGHT + LEFT - BAR - 1;

/// The theme for the terminal the interface runs in, which is asked for its colors before the interface starts.
pub fn of_terminal() -> Theme {
    let colors = opentui::term::query_colors(WAIT).ok().flatten();
    on(colors.as_ref().and_then(|colors| colors.background), colors.and_then(|colors| colors.foreground))
}

/// OpenTUI's palette for a background as light or as dark as `terminal`, a terminal's own, with its fills stepped
/// from that background toward `text`, the terminal's own text, so that each is as plain on a terminal of any color
/// as on the palette's. The base is the terminal's background, left unpainted: a base the interface painted would end
/// where the terminal's cells end, and leave the terminal's padding around it as a frame of another color. For a
/// terminal that says no background, the dark palette, its base unpainted, and for one that says no text, the
/// palette's.
fn on(terminal: Option<Color>, text: Option<Color>) -> Theme {
    let palette = Theme::for_mode(terminal.map_or(ThemeMode::Dark, ThemeMode::from_background));
    let base = terminal.unwrap_or(palette.background);
    let text = text.unwrap_or(palette.foreground);
    // The palette's accent is its mark of success too, and the two must be told apart.
    let accent = palette.focus;
    let raised = mixed(base, text, RAISED);
    Theme {
        background: Color::rgba(base.r, base.g, base.b, 0),
        surface: mixed(base, text, PANEL),
        foreground: text,
        accent,
        border: mixed(base, text, BORDER),
        selection_bg: mixed(base, accent, SELECTED),
        highlight_bg: mixed(raised, accent, CHOSEN),
        highlight_fg: text,
        input_bg: raised,
        input_focused_bg: raised,
        cursor: text,
        track: mixed(base, text, TRACK),
        ..palette
    }
}

/// The color `by` of the way from `from` to `to`.
pub fn mixed(from: Color, to: Color, by: f32) -> Color {
    let channel = |from: u8, to: u8| (f32::from(from) + (f32::from(to) - f32::from(from)) * by).round() as u8;
    Color::rgb(channel(from.r, to.r), channel(from.g, to.g), channel(from.b, to.b))
}

/// `theme` with its base a color to paint with: the color of text on a bright fill, and what OpenTUI reads to choose
/// between its own colors for a light theme and for a dark one.
pub fn painted(theme: &Theme) -> Theme {
    Theme { background: theme.background.with_alpha(255), ..*theme }
}

/// What is set off from the page as one thing, filled with `fill`, with a heavy line in `color` down its left side:
/// a message of the user's own, what asks, and the message box. In the column [`BAR`], what it holds begins in the
/// column [`LEFT`].
pub fn block(app: &App, color: Color, fill: Color) -> View {
    View::new(app)
        .column()
        .border(BorderStyle::Heavy)
        .border_sides(Sides::LEFT)
        .border_color(color)
        .bg(fill)
        .padding_x(LEFT - BAR - 1)
}
