//! The theme can change while the interface runs, so views read it from [`App::theme`], the accent's area from [`fill`]
//! and code's colors from [`syntax`], where they draw, and keep no copy of any.

use crate::frame::Room;
use lithium_client::palette::{CODE, Given, Palette, RAISED, Rgb, Tone};
pub use lithium_client::theme::{Look, ThemeChoice};
use opentui::native::CursorStyle;
use opentui::prelude::*;
use opentui::syntax::SyntaxTheme;
use opentui::term::TerminalPalette;
use opentui::widget::DiffColors;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

pub const COLORS: u16 = 16;

const CHANGED: f32 = 0.2;

pub const SCRIM_ALPHA: u8 = 115;

pub const LEFT: u16 = 4;
pub const RIGHT: u16 = 2;

pub const BAR: u16 = 1;

/// The page's margins, the block's line, and the space within it.
pub const BLOCK_SIDES: u16 = LEFT + RIGHT + LEFT - BAR - 1;

pub struct Switched;

/// The accent as an area with text on it, which OpenTUI's theme has no name for.
#[derive(Clone, Copy, PartialEq)]
pub struct Fill {
    pub ground: Color,
    pub ink: Color,
}

/// The interface's colors and code's, from one palette.
#[derive(PartialEq)]
pub struct Colors {
    theme: Theme,
    fill: Fill,
    syntax: SyntaxTheme,
}

impl Colors {
    pub fn in_force(&self, app: &App) -> bool {
        self.theme == app.theme() && self.fill == fill() && SYNTAX.with_borrow(|syntax| self.syntax == **syntax)
    }

    pub fn apply(self, app: &App) {
        SYNTAX.set(Arc::new(self.syntax));
        FILL.set(self.fill);
        app.set_theme(self.theme);
    }
}

thread_local! {
    /// Views live on the interface's one thread, as the theme in force does.
    static SYNTAX: RefCell<Arc<SyntaxTheme>> = RefCell::new(Arc::new(drawn(&Palette::of(&Given::default())).syntax));
    static FILL: Cell<Fill> = Cell::new(drawn(&Palette::of(&Given::default())).fill);
    static CURSOR: Cell<CursorStyle> = const { Cell::new(CursorStyle::Default) };
}

/// Output can restart the terminal's blink timer. OpenTUI ignores the blink flag for Default, so a steady
/// cursor during replies and spinner updates needs an explicit shape.
pub fn steady_cursor(steady: bool) -> bool {
    let style = if steady { CursorStyle::Block } else { CursorStyle::Default };
    CURSOR.replace(style) != style
}

/// How code is colored by its language, from the same palette as [`App::theme`].
pub fn syntax() -> Arc<SyntaxTheme> {
    SYNTAX.with_borrow(Arc::clone)
}

/// From the same palette as [`App::theme`].
pub fn fill() -> Fill {
    FILL.get()
}

/// The colors chosen, from what the terminal reports of its own where the terminal's are chosen.
pub fn colors(look: &Look, app: &App) -> Colors {
    drawn(&look.palette(&given(&app.palette().unwrap_or_default())))
}

/// Omarchy's theme, where chosen, is followed as it switches.
pub fn follow(look: &mut Look, app: &App) {
    let proxy = app.proxy();
    look.follow(move || proxy.send(Switched).is_ok());
}

fn given(terminal: &TerminalPalette) -> Given {
    let rgb = |color: Color| Rgb { r: color.r, g: color.g, b: color.b };
    Given {
        ansi: terminal.colors.iter().map(|color| color.map(rgb)).collect(),
        foreground: terminal.foreground.map(rgb),
        background: terminal.background.map(rgb),
        mode: None,
        accent: None,
    }
}

fn color(color: Rgb) -> Color {
    Color::rgb(color.r, color.g, color.b)
}

/// The base is left unpainted: a painted base would end where the terminal's cells end and leave the terminal's padding
/// around it as a frame of another color.
fn drawn(palette: &Palette) -> Colors {
    let text = color(palette.foreground);
    let theme = Theme {
        background: color(palette.background).with_alpha(0),
        surface: color(palette.surface),
        foreground: text,
        muted: color(palette.muted),
        accent: color(palette.accent),
        border: color(palette.border),
        focus: color(palette.accent),
        selection_bg: color(palette.selection),
        selection_fg: text,
        highlight_bg: color(palette.highlight),
        highlight_fg: text,
        input_bg: color(palette.raised),
        input_focused_bg: color(palette.raised),
        cursor: text,
        track: color(palette.track),
        thumb: color(palette.thumb),
        success: color(palette.success),
        warning: color(palette.warning),
        error: color(palette.error),
    };
    let fill = Fill { ground: color(palette.fill), ink: color(palette.on_fill) };
    Colors { theme, fill, syntax: code(palette) }
}

/// By the names tree-sitter's highlight queries give, as [`CODE`] sets them.
fn code(palette: &Palette) -> SyntaxTheme {
    let mut styles = SyntaxTheme::new();
    for (names, set) in CODE {
        let mut style = Style::new();
        if let Some(hue) = set.hue {
            style = style.fg(color(palette.hues.of(hue)));
        }
        style = if set.bold { style.bold() } else { style };
        style = if set.italic { style.italic() } else { style };
        style = if set.underline { style.underline() } else { style };
        style = if set.strikethrough { style.strikethrough() } else { style };
        for name in *names {
            styles.set(*name, style);
        }
    }
    styles
}

/// The colors of a view in a room painted in the surface's color: what the page sets apart in that color is set apart
/// from the room by the next step.
pub fn in_room(theme: Theme, room: &Room) -> Theme {
    match room.filled() {
        true => Theme { surface: mixed(painted(&theme).background, theme.foreground, RAISED), ..theme },
        false => theme,
    }
}

/// The color the library names by its job.
pub fn toned(theme: &Theme, tone: Tone) -> Color {
    match tone {
        Tone::Foreground => theme.foreground,
        Tone::Muted => theme.muted,
        Tone::Accent => theme.accent,
        Tone::Fill => fill().ground,
        Tone::Border => theme.border,
        Tone::Track => theme.track,
        Tone::Success => theme.success,
        Tone::Warning => theme.warning,
        Tone::Error => theme.error,
        Tone::Shade(hundredths) => mixed(theme.surface, theme.foreground, f32::from(hundredths) / 100.0),
    }
}

pub fn mixed(from: Color, to: Color, by: f32) -> Color {
    let rgb = |color: Color| Rgb { r: color.r, g: color.g, b: color.b };
    color(rgb(from).mixed(rgb(to), by))
}

/// Opaque, because OpenTUI reads the base to choose between its light and dark colors.
pub fn painted(theme: &Theme) -> Theme {
    Theme { background: theme.background.with_alpha(255), ..*theme }
}

/// OpenTUI's own diff colors are fixed, so these are stepped from the page toward the success and error colors.
pub fn diff(theme: &Theme) -> DiffColors {
    let page = painted(theme);
    DiffColors {
        line_number: theme.muted,
        added_bg: mixed(page.background, theme.success, CHANGED),
        removed_bg: mixed(page.background, theme.error, CHANGED),
        added_sign: theme.success,
        removed_sign: theme.error,
        ..DiffColors::from_theme(&page)
    }
}

pub fn block(app: &App) -> View {
    View::new(app).column().border(BorderStyle::Heavy).border_sides(Sides::LEFT).padding_x(LEFT - BAR - 1)
}

/// OpenTUI colors an editing widget only as it makes one; giving the colors again lets one made earlier follow a change
/// of theme.
pub trait Themed {
    fn in_theme(&self, theme: &Theme) -> &Self;
}

macro_rules! editing {
    ($($widget:ty),*) => {$(
        impl Themed for $widget {
            fn in_theme(&self, theme: &Theme) -> &Self {
                self.colors(theme.foreground, theme.input_bg)
                    .focused_colors(theme.foreground, theme.input_focused_bg)
                    .placeholder_color(theme.muted)
                    .cursor_style(CURSOR.get(), false)
                    .cursor_color(theme.cursor);
                self
            }
        }
    )*};
}

editing!(Input, Textarea);

/// OpenTUI colors a scrollbox's bars only as it makes one, so a later theme must be given again.
pub fn scrollbars(scroll: &ScrollBox, theme: &Theme) {
    scroll.scrollbar_colors(theme.thumb, theme.track);
}
