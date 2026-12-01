//! The interface's look: its colors, the terminal's own background and three fills stepped from it toward its text,
//! the terminal's own accent and colors for success, warning, and error, and the columns its words keep to.
//!
//! What shows is on one of three levels. The page is the terminal's background, left unpainted. A panel is set off
//! from it: the columns beside the page, a popup, the user's own message. What is raised stands out of either: the
//! message box, an input, and, tinted with the accent, the row chosen. [`Theme`] names them `background`, `surface`,
//! `input_bg`, and `highlight_bg`.

use opentui::prelude::*;
use opentui::term::TerminalPalette;
use opentui::widget::DiffColors;
use std::time::Duration;

/// How long the terminal is given to say its colors, which is as long as OpenTUI gives it.
const WAIT: Duration = Duration::from_millis(250);

/// The terminal's sixteen colors, which are asked for, and the four of them the interface takes, as ANSI numbers
/// them.
const COLORS: u16 = 16;
const RED: usize = 1;
const GREEN: usize = 2;
const YELLOW: usize = 3;
const BLUE: usize = 4;

/// The least contrast with the page, as WCAG 2 measures it, at which a color of the terminal's is taken: WCAG's bar for
/// large text and for the marks that tell a state, which is what these colors draw: short words, signs, and lines.
const LEGIBLE: f32 = 3.0;

/// How far a panel is from the page toward the text, a raised fill, a scrollbar's track, and a border.
const PANEL: f32 = 0.05;
const RAISED: f32 = 0.10;
const TRACK: f32 = 0.14;
const BORDER: f32 = 0.24;

/// How far the row chosen is from a raised fill toward the accent, selected text from the page, and a line a diff
/// adds or removes from the page toward the color for success or for error.
const CHOSEN: f32 = 0.22;
const SELECTED: f32 = 0.38;
const CHANGED: f32 = 0.2;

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

/// The theme for the terminal the interface runs in, which is asked for its colors before the interface starts, so
/// that its first frame is drawn in them. OpenTUI follows the questions with one every terminal answers, so the asking
/// ends once the terminal has answered, and a terminal that answers nothing is waited for no longer than [`WAIT`].
pub fn of_terminal() -> Theme {
    on(&opentui::term::query_palette(COLORS, WAIT).ok().flatten().unwrap_or_default())
}

/// OpenTUI's own colors for a background as light or as dark as the `terminal`'s, with its fills stepped from that
/// background toward the terminal's text, so that each is as plain on a terminal of any color as on OpenTUI's, and
/// with the terminal's own blue for the accent, and its green, yellow, and red for success, warning, and error, each
/// where it is plain on the background. The base is the terminal's background, left unpainted: a base the interface
/// painted would end where the terminal's cells end, and leave the terminal's padding around it as a frame of another
/// color. For a terminal that says no background, OpenTUI's dark colors, its base unpainted; for one that says no
/// text, OpenTUI's; and for a color it does not say, or says too faint or too close to its background, OpenTUI's.
fn on(terminal: &TerminalPalette) -> Theme {
    let fixed = Theme::for_mode(terminal.mode().unwrap_or(ThemeMode::Dark));
    let base = terminal.background.unwrap_or(fixed.background);
    let text = terminal.foreground.unwrap_or(fixed.foreground);
    let own = |slot: usize, otherwise: Color| {
        let legible = |color: &Color| contrast(*color, base) >= LEGIBLE;
        terminal.colors.get(slot).copied().flatten().filter(legible).unwrap_or(otherwise)
    };
    // Blue, as OpenTUI's own accent is not: that is its mark of success too, and the two must be told apart.
    let accent = own(BLUE, fixed.focus);
    let raised = mixed(base, text, RAISED);
    Theme {
        background: Color::rgba(base.r, base.g, base.b, 0),
        surface: mixed(base, text, PANEL),
        foreground: text,
        accent,
        border: mixed(base, text, BORDER),
        focus: accent,
        selection_bg: mixed(base, accent, SELECTED),
        highlight_bg: mixed(raised, accent, CHOSEN),
        highlight_fg: text,
        input_bg: raised,
        input_focused_bg: raised,
        cursor: text,
        track: mixed(base, text, TRACK),
        success: own(GREEN, fixed.success),
        warning: own(YELLOW, fixed.warning),
        error: own(RED, fixed.error),
        ..fixed
    }
}

/// How far apart two colors are to the eye, as WCAG 2 measures it: from 1, for the same color, to 21, for black and
/// white.
fn contrast(one: Color, other: Color) -> f32 {
    let (one, other) = (luminance(one), luminance(other));
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

/// How much light a color gives, as WCAG 2 measures it: each channel turned from sRGB's steps back into light, and
/// weighted by how bright the eye sees it.
fn luminance(color: Color) -> f32 {
    let light = |channel: u8| {
        let step = f32::from(channel) / 255.0;
        if step <= 0.040_45 { step / 12.92 } else { ((step + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * light(color.r) + 0.7152 * light(color.g) + 0.0722 * light(color.b)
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

/// OpenTUI's colors for a diff in `theme`, with a line added marked in the color for success and a line removed in
/// the color for error, each filled with a step from the page toward its mark's color, where OpenTUI's own are fixed.
pub fn diff(theme: &Theme) -> DiffColors {
    let page = painted(theme);
    DiffColors {
        added_bg: mixed(page.background, theme.success, CHANGED),
        removed_bg: mixed(page.background, theme.error, CHANGED),
        added_sign: theme.success,
        removed_sign: theme.error,
        ..DiffColors::from_theme(&page)
    }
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
