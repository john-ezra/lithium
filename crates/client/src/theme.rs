//! Which colors the user chose, kept in Lithium's state directory for every app, and the reading of Omarchy's current
//! theme where they chose it. The colors themselves are worked out in [`crate::palette`].

use crate::palette::{Given, Mode, Palette, Rgb};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    /// The colors of where the app runs: a terminal's own, or the desktop's light or dark appearance.
    ///
    /// Omarchy sets a terminal's colors too, but its terminals never say their colors changed, so this choice does not
    /// follow its switches.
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

/// The choice of colors, where it is kept, and where Omarchy keeps its theme.
pub struct Look {
    choice: ThemeChoice,
    kept: Option<PathBuf>,
    /// `~/.local/state/omarchy/current`, where Omarchy keeps the theme in force as `theme`, which a switch replaces
    /// whole.
    omarchy: Option<PathBuf>,
    watching: bool,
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

    /// Omarchy is offered where its theme is found, or where it is the choice already.
    pub fn offered(&self) -> Vec<ThemeChoice> {
        let found = self.colors_file().is_some_and(|colors| colors.is_file());
        ThemeChoice::ALL
            .into_iter()
            .filter(|choice| *choice == ThemeChoice::Terminal || found || self.choice == *choice)
            .collect()
    }

    /// Kept for every app. Call [`Look::follow`] after, so that a newly chosen Omarchy theme is followed as it switches.
    pub fn choose(&mut self, choice: ThemeChoice) {
        self.choice = choice;
        if let Some(kept) = &self.kept {
            // A choice that fails to be written is still in force until the app ends.
            let _ = fs::write(kept, choice.word());
        }
    }

    /// While Omarchy is chosen, `switched` is called on a thread of its own each time Omarchy switches its theme, until
    /// it returns `false`. Unwatched, Omarchy's theme is followed only when it is chosen again or the app starts.
    pub fn follow(&mut self, switched: impl FnMut() -> bool + Send + 'static) {
        if self.choice != ThemeChoice::Omarchy || self.watching {
            return;
        }
        let Some(folder) = &self.omarchy else { return };
        self.watching = watch(folder, switched).is_ok();
    }

    /// The palette chosen, from `here`: what the terminal reports of its colors, or the desktop's appearance alone.
    pub fn palette(&self, here: &Given) -> Palette {
        let omarchy = match self.choice {
            ThemeChoice::Omarchy => self.colors_file().and_then(|colors| omarchy(&colors)),
            ThemeChoice::Terminal => None,
        };
        Palette::of(omarchy.as_ref().unwrap_or(here))
    }

    fn colors_file(&self) -> Option<PathBuf> {
        self.omarchy.as_ref().map(|folder| folder.join("theme/colors.toml"))
    }
}

#[cfg(target_os = "linux")]
fn watch(folder: &Path, mut switched: impl FnMut() -> bool + Send + 'static) -> io::Result<()> {
    use inotify::{Inotify, WatchMask};
    let mut inotify = Inotify::init()?;
    // Omarchy moves the new theme into place; older Omarchy made a link to it.
    inotify.watches().add(folder, WatchMask::MOVED_TO | WatchMask::CREATE)?;
    std::thread::Builder::new().name("omarchy".to_owned()).spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(events) = inotify.read_events_blocking(&mut buffer) {
            let theme = events.into_iter().any(|event| event.name.is_some_and(|name| name == "theme"));
            if theme && !switched() {
                return;
            }
        }
    })?;
    Ok(())
}

/// Omarchy runs on Linux alone.
#[cfg(not(target_os = "linux"))]
fn watch(_: &Path, _: impl FnMut() -> bool + Send + 'static) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Colors the file leaves out are found as Omarchy's own `omarchy-theme-color` finds them.
fn omarchy(colors: &Path) -> Option<Given> {
    let table: toml::Table = fs::read_to_string(colors).ok()?.parse().ok()?;
    let color = |keys: &[&str]| keys.iter().find_map(|key| table.get(*key)?.as_str().and_then(Rgb::parse));
    let ansi = vec![
        None,
        color(&["red", "color1"]),
        color(&["green", "color2"]),
        color(&["yellow", "color3"]),
        color(&["blue", "color4"]),
        color(&["magenta", "color5", "purple"]),
        color(&["cyan", "color6"]),
        None,
        color(&["muted", "color8", "dark_foreground", "dark_fg"]),
    ];
    let foreground = color(&["foreground", "fg", "color7"]);
    let background = color(&["background", "bg", "color0"]);
    let said = ["mode", "theme_type"].iter().find_map(|key| table.get(*key)?.as_str());
    let mode = match said {
        Some("light") => Mode::Light,
        Some("dark") => Mode::Dark,
        _ if colors.with_file_name("light.mode").exists() => Mode::Light,
        // Omarchy's own measure of a light background.
        _ => match background {
            Some(background) if u32::from(background.r) + u32::from(background.g) + u32::from(background.b) > 382 => {
                Mode::Light
            }
            _ => Mode::Dark,
        },
    };
    Some(Given { ansi, foreground, background, mode: Some(mode), accent: color(&["accent"]) })
}
