//! The theme can change while the interface runs, so views read it from [`App::theme`] where they draw and keep no copy
//! of it.

use opentui::prelude::*;
use opentui::term::TerminalPalette;
use opentui::widget::DiffColors;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const COLORS: u16 = 16;
const RED: usize = 1;
const GREEN: usize = 2;
const YELLOW: usize = 3;
const BLUE: usize = 4;

/// WCAG 2's contrast bar for large text and for marks that tell a state, which is what these colors draw.
const LEGIBLE: f32 = 3.0;

const PANEL: f32 = 0.05;
const RAISED: f32 = 0.10;
const TRACK: f32 = 0.14;
const BORDER: f32 = 0.24;

const CHOSEN: f32 = 0.22;
const SELECTED: f32 = 0.38;
const CHANGED: f32 = 0.2;

pub const SCRIM: Color = Color::rgba(0, 0, 0, 115);

pub const LEFT: u16 = 4;
pub const RIGHT: u16 = 2;

pub const BAR: u16 = 1;

/// The page's margins, the block's line, and the space within it.
pub const BLOCK_SIDES: u16 = LEFT + RIGHT + LEFT - BAR - 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Choice {
    /// Omarchy sets these too, but its terminals never say their colors changed, so this choice does not follow its
    /// switches.
    #[default]
    Terminal,
    Omarchy,
}

impl Choice {
    pub const ALL: [Choice; 2] = [Choice::Terminal, Choice::Omarchy];

    /// Stored in the state directory's `theme` file.
    fn word(self) -> &'static str {
        match self {
            Choice::Terminal => "terminal",
            Choice::Omarchy => "omarchy",
        }
    }

    fn from_word(word: &str) -> Self {
        Choice::ALL.into_iter().find(|choice| choice.word() == word).unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            Choice::Terminal => "Terminal",
            Choice::Omarchy => "Omarchy",
        }
    }
}

pub struct Look {
    choice: Choice,
    kept: Option<PathBuf>,
    /// `~/.local/state/omarchy/current`, where Omarchy keeps the theme in force as `theme`, which a switch replaces
    /// whole.
    omarchy: Option<PathBuf>,
    watching: bool,
}

pub struct Switched;

impl Look {
    pub fn in_state(state: &Path, home: Option<&Path>) -> Self {
        let kept = state.join("theme");
        let choice = fs::read_to_string(&kept).map(|word| Choice::from_word(word.trim())).unwrap_or_default();
        let omarchy = home.map(|home| home.join(".local/state/omarchy/current"));
        Self { choice, kept: Some(kept), omarchy, watching: false }
    }

    pub fn kept_nowhere() -> Self {
        Self { choice: Choice::Terminal, kept: None, omarchy: None, watching: false }
    }

    pub fn choice(&self) -> Choice {
        self.choice
    }

    pub fn offered(&self) -> Vec<Choice> {
        let found = self.colors().is_some_and(|colors| colors.is_file());
        Choice::ALL
            .into_iter()
            .filter(|choice| *choice == Choice::Terminal || found || self.choice == *choice)
            .collect()
    }

    pub fn choose(&mut self, app: &App, choice: Choice) {
        self.choice = choice;
        if let Some(kept) = &self.kept {
            // A choice that fails to be written is still in force until the interface ends.
            let _ = fs::write(kept, choice.word());
        }
        self.follow(app);
    }

    pub fn follow(&mut self, app: &App) {
        if self.choice != Choice::Omarchy || self.watching {
            return;
        }
        let Some(folder) = &self.omarchy else { return };
        // Unwatched, Omarchy's theme is followed only when it is chosen again or the interface starts.
        self.watching = watch(folder, app.proxy()).is_ok();
    }

    pub fn theme(&self, app: &App) -> Theme {
        let omarchy = match self.choice {
            Choice::Omarchy => self.colors().and_then(|colors| omarchy(&colors)),
            Choice::Terminal => None,
        };
        omarchy.unwrap_or_else(|| on(&app.palette().unwrap_or_default(), None, None))
    }

    fn colors(&self) -> Option<PathBuf> {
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
fn omarchy(colors: &Path) -> Option<Theme> {
    let table: toml::Table = fs::read_to_string(colors).ok()?.parse().ok()?;
    let color = |keys: &[&str]| keys.iter().find_map(|key| table.get(*key)?.as_str().and_then(Color::parse));
    let palette = TerminalPalette {
        colors: vec![
            None,
            color(&["red", "color1"]),
            color(&["green", "color2"]),
            color(&["yellow", "color3"]),
            color(&["blue", "color4"]),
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
fn on(terminal: &TerminalPalette, mode: Option<ThemeMode>, accent: Option<Color>) -> Theme {
    let fixed = Theme::for_mode(mode.or(terminal.mode()).unwrap_or(ThemeMode::Dark));
    let base = terminal.background.unwrap_or(fixed.background);
    let text = terminal.foreground.unwrap_or(fixed.foreground);
    let legible = |color: &Color| contrast(*color, base) >= LEGIBLE;
    let own = |slot: usize, otherwise: Color| {
        terminal.colors.get(slot).copied().flatten().filter(legible).unwrap_or(otherwise)
    };
    // Not OpenTUI's own accent, which is also its mark of success, and the two must be told apart.
    let accent = accent.filter(legible).unwrap_or_else(|| own(BLUE, fixed.focus));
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
