//! The interface's look: its colors, the terminal's own background and three fills stepped from it toward its text,
//! an accent and colors for success, warning, and error, and the columns its words keep to.
//!
//! What shows is on one of three levels. The page is the terminal's background, left unpainted. A panel is set off
//! from it: the columns beside the page, a popup, the user's own message. What is raised stands out of either: the
//! message box, an input, and, tinted with the accent, the row chosen. [`Theme`] names them `background`, `surface`,
//! `input_bg`, and `highlight_bg`.
//!
//! The colors are drawn from what [`Look`] follows, as Settings' General chooses: the terminal's own, or the theme
//! Omarchy has in force. Either can change while the interface runs, and it follows: the screen sets the new theme
//! and draws everything again. So views read the theme from [`App::theme`] where they draw and keep no copy of it.

use opentui::prelude::*;
use opentui::term::TerminalPalette;
use opentui::widget::DiffColors;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The terminal's sixteen colors, which the interface asks for as it starts and again when the terminal says they
/// changed, and the four of them it takes, as ANSI numbers them.
pub const COLORS: u16 = 16;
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

/// Where the interface takes its colors from, as Settings' General chooses, as T3 Code's General leads with the theme
/// it follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Choice {
    /// The terminal's own colors, which Omarchy sets too, but which a terminal tells of a change to only if it says its
    /// colors changed, as Omarchy's do not.
    #[default]
    Terminal,
    /// The colors of the theme Omarchy has in force, which are followed as Omarchy switches its theme.
    Omarchy,
}

impl Choice {
    /// Every choice, in the order Settings offers them.
    pub const ALL: [Choice; 2] = [Choice::Terminal, Choice::Omarchy];

    /// The word the choice is kept by.
    fn word(self) -> &'static str {
        match self {
            Choice::Terminal => "terminal",
            Choice::Omarchy => "omarchy",
        }
    }

    fn from_word(word: &str) -> Self {
        Choice::ALL.into_iter().find(|choice| choice.word() == word).unwrap_or_default()
    }

    /// What Settings call it.
    pub fn label(self) -> &'static str {
        match self {
            Choice::Terminal => "Terminal",
            Choice::Omarchy => "Omarchy",
        }
    }
}

/// What the interface draws its colors from: the [`Choice`], kept on this machine in `theme` in Lithium's state
/// directory, as one word, and where this machine has Omarchy, the folder it keeps the theme in force in.
pub struct Look {
    choice: Choice,
    kept: Option<PathBuf>,
    /// `~/.local/state/omarchy/current`, where Omarchy keeps the theme in force, as `theme`, which a switch replaces
    /// whole.
    omarchy: Option<PathBuf>,
    /// Whether Omarchy's switches are watched, which they are from the first time Omarchy is chosen.
    watching: bool,
}

/// Omarchy has switched its theme.
pub struct Switched;

impl Look {
    /// The look kept in the state directory `state`, which finds Omarchy under `home`.
    pub fn in_state(state: &Path, home: Option<&Path>) -> Self {
        let kept = state.join("theme");
        let choice = fs::read_to_string(&kept).map(|word| Choice::from_word(word.trim())).unwrap_or_default();
        let omarchy = home.map(|home| home.join(".local/state/omarchy/current"));
        Self { choice, kept: Some(kept), omarchy, watching: false }
    }

    /// The terminal's colors, kept nowhere, where there is no state directory.
    pub fn kept_nowhere() -> Self {
        Self { choice: Choice::Terminal, kept: None, omarchy: None, watching: false }
    }

    pub fn choice(&self) -> Choice {
        self.choice
    }

    /// The choices Settings offer: the terminal's colors, and Omarchy's where this machine has a theme of Omarchy's in
    /// force, or where it is chosen.
    pub fn offered(&self) -> Vec<Choice> {
        let found = self.colors().is_some_and(|colors| colors.is_file());
        Choice::ALL
            .into_iter()
            .filter(|choice| *choice == Choice::Terminal || found || self.choice == *choice)
            .collect()
    }

    /// Takes `choice`, keeps it, and follows what it follows, all of which [`Self::theme`] then draws.
    pub fn choose(&mut self, app: &App, choice: Choice) {
        self.choice = choice;
        if let Some(kept) = &self.kept {
            // Unkept, it is still in force until the interface ends.
            let _ = fs::write(kept, choice.word());
        }
        self.follow(app);
    }

    /// Watches for Omarchy's switches while Omarchy is chosen, telling `app` of each as [`Switched`].
    pub fn follow(&mut self, app: &App) {
        if self.choice != Choice::Omarchy || self.watching {
            return;
        }
        let Some(folder) = &self.omarchy else { return };
        // Unwatched, its theme is followed only as Omarchy is chosen again, or the interface starts.
        self.watching = watch(folder, app.proxy()).is_ok();
    }

    /// The theme in force: Omarchy's, where it is chosen and its colors can be read, and else the terminal's, as the
    /// terminal last said them to `app`.
    pub fn theme(&self, app: &App) -> Theme {
        let omarchy = match self.choice {
            Choice::Omarchy => self.colors().and_then(|colors| omarchy(&colors)),
            Choice::Terminal => None,
        };
        omarchy.unwrap_or_else(|| on(&app.palette().unwrap_or_default(), None, None))
    }

    /// Omarchy's file of the colors of the theme in force.
    fn colors(&self) -> Option<PathBuf> {
        self.omarchy.as_ref().map(|folder| folder.join("theme/colors.toml"))
    }
}

/// Has `proxy` told of each switch of Omarchy's theme, which replaces `theme` in `folder`, until the app is gone.
#[cfg(target_os = "linux")]
fn watch(folder: &Path, proxy: AppProxy) -> io::Result<()> {
    use inotify::{Inotify, WatchMask};
    let mut inotify = Inotify::init()?;
    // A switch moves the new theme into place, as Omarchy does, or makes a link to it, as it once did.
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

/// The theme of Omarchy's colors in the file `colors`, each found as Omarchy's own `omarchy-theme-color` finds it
/// where the file leaves it out, and drawn as the terminal's are, with Omarchy's accent: or none, where the file cannot
/// be read.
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

/// OpenTUI's own colors for a background as light or as dark as the `terminal`'s, or as `mode` says where it says,
/// with its fills stepped from that background toward the terminal's text, so that each is as plain on a terminal of
/// any color as on OpenTUI's, and with `accent`, or else the terminal's own blue, for the accent, and its green,
/// yellow, and red for success, warning, and error, each where it is plain on the background. The base is the
/// terminal's background, left unpainted: a base the interface painted would end where the terminal's cells end, and
/// leave the terminal's padding around it as a frame of another color. For a terminal that says no background,
/// OpenTUI's dark colors, its base unpainted; for one that says no text, OpenTUI's; and for a color it does not say, or
/// says too faint or too close to its background, OpenTUI's.
fn on(terminal: &TerminalPalette, mode: Option<ThemeMode>, accent: Option<Color>) -> Theme {
    let fixed = Theme::for_mode(mode.or(terminal.mode()).unwrap_or(ThemeMode::Dark));
    let base = terminal.background.unwrap_or(fixed.background);
    let text = terminal.foreground.unwrap_or(fixed.foreground);
    let legible = |color: &Color| contrast(*color, base) >= LEGIBLE;
    let own = |slot: usize, otherwise: Color| {
        terminal.colors.get(slot).copied().flatten().filter(legible).unwrap_or(otherwise)
    };
    // Blue, as OpenTUI's own accent is not: that is its mark of success too, and the two must be told apart.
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

/// What is set off from the page as one thing, with a heavy line down its left side, which whoever draws it colors,
/// with its fill: a message of the user's own, what asks, and the message box. In the column [`BAR`], what it holds
/// begins in the column [`LEFT`].
pub fn block(app: &App) -> View {
    View::new(app).column().border(BorderStyle::Heavy).border_sides(Sides::LEFT).padding_x(LEFT - BAR - 1)
}

/// The colors OpenTUI gives an editing widget as it makes one, from the theme in force, given again, so that one made
/// before the theme changed follows it.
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

/// The colors OpenTUI gives a scrollbox's bars as it makes one, from `theme`, given again.
pub fn scrollbars(scroll: &ScrollBox, theme: &Theme) {
    scroll.scrollbar_colors(theme.thumb, theme.track);
}
