//! The theme shared by the apps on this machine. Only Omarchy supplies colors. System supplies a mode for
//! Lithium's own [`Palette`].

use crate::palette::{Given, Mode, Palette, Rgb};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    Fixed(Mode),
    #[default]
    System,
    Omarchy,
}

impl ThemeChoice {
    const ALL: [Self; 4] = [Self::Fixed(Mode::Light), Self::Fixed(Mode::Dark), Self::System, Self::Omarchy];

    fn word(self) -> &'static str {
        match self {
            Self::Fixed(Mode::Light) => "light",
            Self::Fixed(Mode::Dark) => "dark",
            Self::System => "system",
            Self::Omarchy => "omarchy",
        }
    }

    fn from_word(word: &str) -> Self {
        // The former default, stored as "terminal" by both apps, follows System too.
        Self::ALL.into_iter().find(|choice| choice.word() == word).unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fixed(Mode::Light) => "Light mode",
            Self::Fixed(Mode::Dark) => "Dark mode",
            Self::System => "System",
            Self::Omarchy => "Omarchy",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Display {
    Desktop,
    Terminal,
}

/// The choice of colors, where it is kept, and where Omarchy keeps its theme.
pub struct Look {
    display: Display,
    choice: ThemeChoice,
    kept: Option<PathBuf>,
    /// `~/.local/state/omarchy/current`, where Omarchy keeps the theme in force as `theme`, which a switch replaces
    /// whole.
    omarchy: Option<PathBuf>,
    watching: bool,
}

impl Look {
    pub fn new(display: Display, state: Option<&Path>, home: Option<&Path>) -> Self {
        let kept = state.map(|state| state.join("theme"));
        let choice = kept
            .as_ref()
            .and_then(|path| fs::read_to_string(path).ok())
            .map(|word| ThemeChoice::from_word(word.trim()))
            .unwrap_or_default();
        let omarchy = home.map(|home| home.join(".local/state/omarchy/current"));
        Self { display, choice, kept, omarchy, watching: false }
    }

    pub fn choice(&self) -> ThemeChoice {
        self.choice
    }

    /// Omarchy is offered where its theme is found, or where it is the choice already.
    pub fn offered(&self) -> Vec<ThemeChoice> {
        let found = self.colors_file().is_some();
        ThemeChoice::ALL
            .into_iter()
            .filter(|choice| *choice != ThemeChoice::Omarchy || found || self.choice == *choice)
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

    // Omarchy can replace the terminal's colors without a light/dark notification. The desktop has its own signal.
    fn follows_omarchy(&self) -> bool {
        self.choice == ThemeChoice::Omarchy || self.choice == ThemeChoice::System && self.display == Display::Terminal
    }

    /// One watch lasts across choices. Only a choice that follows Omarchy reads the new theme.
    pub fn follow(&mut self, switched: impl FnMut() -> bool + Send + 'static) {
        if self.watching || !self.follows_omarchy() {
            return;
        }
        let Some(folder) = &self.omarchy else { return };
        self.watching = watch(folder, switched).is_ok();
    }

    pub fn palette(&self, appearance: Mode) -> Palette {
        if let ThemeChoice::Fixed(mode) = self.choice {
            return Palette::own(mode);
        }
        if self.follows_omarchy()
            && let Some(file) = self.colors_file()
            && let Some(palette) = omarchy(&file, self.choice)
        {
            return palette;
        }
        Palette::own(appearance)
    }

    fn colors_file(&self) -> Option<PathBuf> {
        self.omarchy.as_ref().map(|folder| folder.join("theme/colors.toml")).filter(|file| file.is_file())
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
fn omarchy(colors: &Path, choice: ThemeChoice) -> Option<Palette> {
    let table: toml::Table = fs::read_to_string(colors).ok()?.parse().ok()?;
    let color = |keys: &[&str]| keys.iter().find_map(|key| table.get(*key)?.as_str().and_then(Rgb::parse));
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
    if choice == ThemeChoice::System {
        return Some(Palette::own(mode));
    }
    Some(Palette::of(&Given {
        mode,
        background,
        foreground: color(&["foreground", "fg", "color7"]),
        accent: color(&["accent"]),
        muted: color(&["muted", "color8", "dark_foreground", "dark_fg"]),
        red: color(&["red", "color1"]),
        green: color(&["green", "color2"]),
        yellow: color(&["yellow", "color3"]),
        blue: color(&["blue", "color4"]),
        magenta: color(&["magenta", "color5", "purple"]),
        cyan: color(&["cyan", "color6"]),
    }))
}
