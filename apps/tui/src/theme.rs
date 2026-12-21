//! The theme can change while the interface runs, so views read it from [`App::theme`], and code's colors from
//! [`syntax`], where they draw, and keep no copy of either.

use crate::frame::Room;
use opentui::native::CursorStyle;
use opentui::prelude::*;
use opentui::syntax::SyntaxTheme;
use opentui::term::TerminalPalette;
use opentui::widget::DiffColors;
use std::cell::{Cell, RefCell};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const COLORS: u16 = 16;
const RED: usize = 1;
const GREEN: usize = 2;
const YELLOW: usize = 3;
const BLUE: usize = 4;
const MAGENTA: usize = 5;
const CYAN: usize = 6;
const MUTED: usize = 8;

/// WCAG 2's contrast bar for large text and for marks that tell a state, which is what these colors draw.
const LEGIBLE: f32 = 3.0;

const PANEL: f32 = 0.05;
const RAISED: f32 = 0.10;
const TRACK: f32 = 0.14;
const THUMB: f32 = 0.55;
const BORDER: f32 = 0.24;

const CHOSEN: f32 = 0.22;
const SELECTED: f32 = 0.38;
const CHANGED: f32 = 0.2;

pub const SCRIM_ALPHA: u8 = 115;

pub const LEFT: u16 = 4;
pub const RIGHT: u16 = 2;

pub const BAR: u16 = 1;

/// The page's margins, the block's line, and the space within it.
pub const BLOCK_SIDES: u16 = LEFT + RIGHT + LEFT - BAR - 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    /// Omarchy sets these too, but its terminals never say their colors changed, so this choice does not follow its
    /// switches.
    #[default]
    Terminal,
    Omarchy,
}

impl ThemeChoice {
    pub const ALL: [ThemeChoice; 2] = [ThemeChoice::Terminal, ThemeChoice::Omarchy];

    /// Stored in the state directory's `theme` file.
    fn word(self) -> &'static str {
        match self {
            ThemeChoice::Terminal => "terminal",
            ThemeChoice::Omarchy => "omarchy",
        }
    }

    fn from_word(word: &str) -> Self {
        ThemeChoice::ALL.into_iter().find(|choice| choice.word() == word).unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            ThemeChoice::Terminal => "Terminal",
            ThemeChoice::Omarchy => "Omarchy",
        }
    }
}

pub struct Look {
    choice: ThemeChoice,
    kept: Option<PathBuf>,
    /// `~/.local/state/omarchy/current`, where Omarchy keeps the theme in force as `theme`, which a switch replaces
    /// whole.
    omarchy: Option<PathBuf>,
    watching: bool,
}

pub struct Switched;

/// The interface's colors and code's, from one palette.
#[derive(PartialEq)]
pub struct Colors {
    theme: Theme,
    syntax: SyntaxTheme,
}

impl Colors {
    pub fn in_force(&self, app: &App) -> bool {
        self.theme == app.theme() && SYNTAX.with_borrow(|syntax| self.syntax == **syntax)
    }

    pub fn apply(self, app: &App) {
        SYNTAX.set(Arc::new(self.syntax));
        app.set_theme(self.theme);
    }
}

thread_local! {
    /// Views live on the interface's one thread, as the theme in force does.
    static SYNTAX: RefCell<Arc<SyntaxTheme>> =
        RefCell::new(Arc::new(on(&TerminalPalette::default(), None, None).syntax));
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

impl Look {
    pub fn in_state(state: &Path, home: Option<&Path>) -> Self {
        let kept = state.join("theme");
        let choice = fs::read_to_string(&kept).map(|word| ThemeChoice::from_word(word.trim())).unwrap_or_default();
        let omarchy = home.map(|home| home.join(".local/state/omarchy/current"));
        Self { choice, kept: Some(kept), omarchy, watching: false }
    }

    pub fn kept_nowhere() -> Self {
        Self { choice: ThemeChoice::Terminal, kept: None, omarchy: None, watching: false }
    }

    pub fn choice(&self) -> ThemeChoice {
        self.choice
    }

    pub fn offered(&self) -> Vec<ThemeChoice> {
        let found = self.colors_file().is_some_and(|colors| colors.is_file());
        ThemeChoice::ALL
            .into_iter()
            .filter(|choice| *choice == ThemeChoice::Terminal || found || self.choice == *choice)
            .collect()
    }

    pub fn choose(&mut self, app: &App, choice: ThemeChoice) {
        self.choice = choice;
        if let Some(kept) = &self.kept {
            // A choice that fails to be written is still in force until the interface ends.
            let _ = fs::write(kept, choice.word());
        }
        self.follow(app);
    }

    pub fn follow(&mut self, app: &App) {
        if self.choice != ThemeChoice::Omarchy || self.watching {
            return;
        }
        let Some(folder) = &self.omarchy else { return };
        // Unwatched, Omarchy's theme is followed only when it is chosen again or the interface starts.
        self.watching = watch(folder, app.proxy()).is_ok();
    }

    pub fn colors(&self, app: &App) -> Colors {
        let omarchy = match self.choice {
            ThemeChoice::Omarchy => self.colors_file().and_then(|colors| omarchy(&colors)),
            ThemeChoice::Terminal => None,
        };
        omarchy.unwrap_or_else(|| on(&app.palette().unwrap_or_default(), None, None))
    }

    fn colors_file(&self) -> Option<PathBuf> {
        self.omarchy.as_ref().map(|folder| folder.join("theme/colors.toml"))
    }
}

#[cfg(target_os = "linux")]
fn watch(folder: &Path, proxy: AppProxy) -> io::Result<()> {
    use inotify::{Inotify, WatchMask};
    let mut inotify = Inotify::init()?;
    // Omarchy moves the new theme into place; older Omarchy made a link to it.
    inotify.watches().add(folder, WatchMask::MOVED_TO | WatchMask::CREATE)?;
    std::thread::Builder::new().name("omarchy".to_owned()).spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(events) = inotify.read_events_blocking(&mut buffer) {
            let switched = events.into_iter().any(|event| event.name.is_some_and(|name| name == "theme"));
            if switched && proxy.send(Switched).is_err() {
                return;
            }
        }
    })?;
    Ok(())
}

/// Omarchy runs on Linux alone.
#[cfg(not(target_os = "linux"))]
fn watch(_: &Path, _: AppProxy) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Colors the file leaves out are found as Omarchy's own `omarchy-theme-color` finds them.
fn omarchy(colors: &Path) -> Option<Colors> {
    let table: toml::Table = fs::read_to_string(colors).ok()?.parse().ok()?;
    let color = |keys: &[&str]| keys.iter().find_map(|key| table.get(*key)?.as_str().and_then(Color::parse));
    let palette = TerminalPalette {
        colors: vec![
            None,
            color(&["red", "color1"]),
            color(&["green", "color2"]),
            color(&["yellow", "color3"]),
            color(&["blue", "color4"]),
            color(&["magenta", "color5", "purple"]),
            color(&["cyan", "color6"]),
            None,
            color(&["muted", "color8", "dark_foreground", "dark_fg"]),
        ],
        foreground: color(&["foreground", "fg", "color7"]),
        background: color(&["background", "bg", "color0"]),
        cursor: None,
    };
    let said = ["mode", "theme_type"].iter().find_map(|key| table.get(*key)?.as_str());
    let mode = match said {
        Some("light") => ThemeMode::Light,
        Some("dark") => ThemeMode::Dark,
        _ if colors.with_file_name("light.mode").exists() => ThemeMode::Light,
        // Omarchy's own measure of a light background.
        _ => match palette.background {
            Some(background) if u32::from(background.r) + u32::from(background.g) + u32::from(background.b) > 382 => {
                ThemeMode::Light
            }
            _ => ThemeMode::Dark,
        },
    };
    Some(on(&palette, Some(mode), color(&["accent"])))
}

/// The base is left unpainted: a painted base would end where the terminal's cells end and leave the terminal's padding
/// around it as a frame of another color.
fn on(terminal: &TerminalPalette, mode: Option<ThemeMode>, accent: Option<Color>) -> Colors {
    let slot = |index: usize| terminal.colors.get(index).copied().flatten();
    let background = terminal.background.or_else(|| slot(0));
    let mode = mode.or_else(|| background.map(ThemeMode::from_background)).unwrap_or(ThemeMode::Dark);
    let fixed = Theme::for_mode(mode);
    let base = background.unwrap_or(fixed.background);
    let text = terminal
        .foreground
        .or_else(|| slot(7).filter(|color| contrast(*color, base) >= LEGIBLE))
        .unwrap_or(fixed.foreground);
    let raised = mixed(base, text, RAISED);
    let track = mixed(base, text, TRACK);
    let thumb = legible(mixed(base, text, THUMB), text, track);

    // Some terminals report their foreground and background but no ANSI colors.
    let ansi = |index| slot(index).or_else(|| slot(index + 8));
    let has_colors = accent.is_some() || (RED..=CYAN).any(|index| ansi(index).is_some());
    let fallback = |default| if has_colors { text } else { default };
    let hue = |index, otherwise| legible(ansi(index).unwrap_or(otherwise), text, base);
    let blue = hue(BLUE, accent.unwrap_or_else(|| fallback(fixed.focus)));
    let accent = legible(accent.unwrap_or(blue), text, base);
    let highlight_bg = mixed(raised, accent, CHOSEN);
    // Commands and descriptions keep their muted color even on the highlighted row.
    let muted = legible(slot(MUTED).unwrap_or(thumb), text, highlight_bg);
    let hues = Hues {
        muted,
        red: hue(RED, fallback(fixed.error)),
        green: hue(GREEN, fallback(fixed.success)),
        yellow: hue(YELLOW, fallback(fixed.warning)),
        blue,
        magenta: hue(MAGENTA, accent),
        cyan: hue(CYAN, accent),
    };
    let theme = Theme {
        background: base.with_alpha(0),
        surface: mixed(base, text, PANEL),
        foreground: text,
        muted,
        accent,
        border: mixed(base, text, BORDER),
        focus: accent,
        selection_bg: legible(mixed(base, accent, SELECTED), base, text),
        selection_fg: text,
        highlight_bg,
        highlight_fg: text,
        input_bg: raised,
        input_focused_bg: raised,
        cursor: text,
        track,
        thumb,
        success: hues.green,
        warning: hues.yellow,
        error: hues.red,
    };
    Colors { theme, syntax: code(&hues) }
}

struct Hues {
    muted: Color,
    red: Color,
    green: Color,
    yellow: Color,
    blue: Color,
    magenta: Color,
    cyan: Color,
}

/// By the names tree-sitter's highlight queries give, each taking the style of its longest dotted prefix named here, as
/// a terminal editor colors code from the terminal's own palette.
fn code(hues: &Hues) -> SyntaxTheme {
    let fg = |color: Color| Style::new().fg(color);
    let comment = fg(hues.muted).italic();
    let mut styles = SyntaxTheme::new();
    for (names, style) in [
        (&["keyword", "conditional", "repeat", "include", "import", "exception", "preproc"][..], fg(hues.magenta)),
        (&["string", "character", "markup.raw", "text.literal"], fg(hues.green)),
        (
            &["escape", "string.escape", "string.regexp", "string.special", "character.special", "punctuation.special"],
            fg(hues.cyan),
        ),
        (&["type", "constructor", "namespace", "module", "label"], fg(hues.cyan)),
        (&["number", "float", "boolean", "constant", "attribute", "markup.list"], fg(hues.yellow)),
        (&["function", "method", "markup.link", "text.reference"], fg(hues.blue)),
        (&["tag", "variable.builtin"], fg(hues.red)),
        (&["comment", "markup.quote"], comment),
        (&["markup.heading", "text.title"], fg(hues.blue).bold()),
        (&["markup.strong", "markup.bold", "text.strong"], Style::new().bold()),
        (&["markup.italic", "text.emphasis"], Style::new().italic()),
        (&["markup.strikethrough"], Style::new().strikethrough()),
        (&["markup.link.url", "text.uri"], fg(hues.cyan).underline()),
    ] {
        for name in names {
            styles.set(*name, style);
        }
    }
    styles
}

/// Preserve the supplied color when possible, including on light themes where more contrast means darker text.
fn legible(color: Color, toward: Color, against: Color) -> Color {
    (0..100)
        .step_by(5)
        .map(|percent| mixed(color, toward, percent as f32 / 100.0))
        .find(|candidate| contrast(*candidate, against) >= LEGIBLE)
        .unwrap_or(toward)
}

/// WCAG 2's contrast ratio, from 1 for the same color to 21 for black and white.
fn contrast(one: Color, other: Color) -> f32 {
    let (one, other) = (luminance(one), luminance(other));
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

/// WCAG 2's relative luminance.
fn luminance(color: Color) -> f32 {
    let light = |channel: u8| {
        let step = f32::from(channel) / 255.0;
        if step <= 0.040_45 { step / 12.92 } else { ((step + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * light(color.r) + 0.7152 * light(color.g) + 0.0722 * light(color.b)
}

/// The colors of a view in a room painted in the surface's color: what the page sets apart in that color is set apart
/// from the room by the next step.
pub fn in_room(theme: Theme, room: &Room) -> Theme {
    match room.filled() {
        true => Theme { surface: mixed(painted(&theme).background, theme.foreground, RAISED), ..theme },
        false => theme,
    }
}

pub fn mixed(from: Color, to: Color, by: f32) -> Color {
    let channel = |from: u8, to: u8| (f32::from(from) + (f32::from(to) - f32::from(from)) * by).round() as u8;
    Color::rgb(channel(from.r, to.r), channel(from.g, to.g), channel(from.b, to.b))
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
