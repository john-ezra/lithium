//! The interface's colors: OpenTUI's palette, on the terminal's own background.

use opentui::prelude::*;
use std::time::Duration;

/// How long the terminal is given to say its background, which is as long as OpenTUI gives it.
const WAIT: Duration = Duration::from_millis(250);

/// The theme for the terminal the interface runs in, which is asked for its background before the interface starts.
pub fn of_terminal() -> Theme {
    on(opentui::term::query_colors(WAIT).ok().flatten().and_then(|colors| colors.background))
}

/// OpenTUI's palette for a background as light or as dark as `terminal`, a terminal's own, moved onto it: the base
/// is the terminal's background, left unpainted, and each fill is as far from it as the palette has that fill from
/// its own base. A base the interface painted would end where the terminal's cells end, and leave the terminal's
/// padding around it as a frame of another color, and a fill left where the palette has it is lost on a terminal
/// whose background is close to it. For a terminal that says no background, the dark palette, its base unpainted.
fn on(terminal: Option<Color>) -> Theme {
    let palette = Theme::for_mode(terminal.map_or(ThemeMode::Dark, ThemeMode::from_background));
    let base = palette.background;
    let terminal = terminal.unwrap_or(base);
    let channel = |fill: u8, base: u8, terminal: u8| match terminal.checked_sub(base) {
        Some(lighter) => fill.saturating_add(lighter),
        None => fill.saturating_sub(base - terminal),
    };
    let moved = |fill: Color| {
        Color::rgb(
            channel(fill.r, base.r, terminal.r),
            channel(fill.g, base.g, terminal.g),
            channel(fill.b, base.b, terminal.b),
        )
    };
    Theme {
        background: Color::rgba(terminal.r, terminal.g, terminal.b, 0),
        surface: moved(palette.surface),
        selection_bg: moved(palette.selection_bg),
        highlight_bg: moved(palette.highlight_bg),
        input_bg: moved(palette.input_bg),
        input_focused_bg: moved(palette.input_focused_bg),
        track: moved(palette.track),
        ..palette
    }
}

/// `theme` with its base a color to paint with: the color of text on a bright fill, and what OpenTUI reads to choose
/// between its own colors for a light theme and for a dark one.
pub fn painted(theme: &Theme) -> Theme {
    Theme { background: theme.background.with_alpha(255), ..*theme }
}
